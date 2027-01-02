use std::sync::Arc;

use identity_domain::{
    ConnectedApp, ConnectedAppRepository,
    authorization::{ALL_CONNECTED_APPS, LIST_CONNECTED_APPS, on_apps_of},
};
use kernel::{AccessRequest, Actor, AppError, Authorizer, Clock, Page, PageRequest, Timestamp};
use uuid::Uuid;

use crate::IdentityPorts;

/// An app that is connected to a user's account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedAppView {
    pub id: Uuid,
    /// Whose account it is.
    pub user_id: Uuid,
    /// Whom the app is known as: the host of its address, and the port if
    /// it has one.
    pub host: String,
    /// What it called itself as it was let in. Nothing proves it.
    pub name: Option<String>,
    /// The part of the API that it may call, by its address.
    pub resource: String,
    /// The host that the browser went back to with its code, with its port if
    /// it has one.
    pub returns_to: String,
    pub connected_at: Timestamp,
    /// When it last got a token. `None` if it never has.
    pub last_used_at: Option<Timestamp>,
    /// When it ends, unless it gets another token before.
    pub expires_at: Timestamp,
}

impl From<&ConnectedApp> for ConnectedAppView {
    fn from(app: &ConnectedApp) -> Self {
        Self {
            id: app.id().as_uuid(),
            user_id: app.user_id(),
            host: app.host().to_owned(),
            name: app.name().map(str::to_owned),
            resource: app.resource().to_owned(),
            returns_to: app.returns_to().to_owned(),
            connected_at: app.connected_at(),
            last_used_at: app.last_used_at(),
            expires_at: app.expires_at(),
        }
    }
}

/// Lists the apps that are connected to a user's account, a page at a time,
/// the latest first: the signed-in user's own when no user is given. Not
/// those that were disconnected, or that ended with a sign-out everywhere
/// else, a new password, a corrected address or too long without use.
///
/// Needs `identity:ListConnectedApps` on
/// `urn:bento::identity:connected-app/*`, with the user as
/// `identity:OwnerId`, which `IdentityConnectedApps` lets everyone do for
/// their own. Once it has the page, it asks the same about each app on it,
/// with the app's facts, and refuses the page if one is refused (ADR 0071).
#[derive(Clone)]
pub struct ListConnectedApps {
    authorizer: Arc<dyn Authorizer>,
    apps: Arc<dyn ConnectedAppRepository>,
    clock: Arc<dyn Clock>,
}

impl ListConnectedApps {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            apps: ports.connected_apps.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        user_id: Option<Uuid>,
        page: PageRequest,
    ) -> Result<Page<ConnectedAppView>, AppError> {
        let owner_id = user_id.or(actor.user_id());
        let request = match owner_id {
            Some(id) => on_apps_of(id, LIST_CONNECTED_APPS),
            None => LIST_CONNECTED_APPS.on(ALL_CONNECTED_APPS),
        };
        let permissions = self.authorizer.authorize_first(actor, &request).await?;
        let owner_id = match owner_id {
            Some(id) => id,
            None => actor.require_user()?,
        };
        let apps = self.apps.list(owner_id, self.clock.now(), page).await?;
        // Whose it is, is an app's only fact, so the asks are the same as the
        // first, and are made for each app all the same, as a list whose
        // items have more facts makes them. No action reads one app.
        let each: Vec<AccessRequest> = apps
            .items()
            .iter()
            .map(|app| on_apps_of(app.user_id(), LIST_CONNECTED_APPS))
            .collect();
        permissions.authorize_each(&each).await?;
        Ok(apps.map(|app| ConnectedAppView::from(&app)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use kernel::{
        ErrorKind, TimeDelta,
        testing::{FakeAuthorizer, unreadable_page},
    };

    use super::*;
    use crate::testing::{Harness, app_request};

    /// Lists on the harness's stores, asking `authorizer`.
    fn list_asking(harness: &Harness, authorizer: Arc<FakeAuthorizer>) -> ListConnectedApps {
        ListConnectedApps::new(&IdentityPorts {
            authorizer,
            ..harness.ports()
        })
    }

    /// Allows what `IdentityConnectedApps` does: everyone their own.
    fn own_only() -> Arc<FakeAuthorizer> {
        Arc::new(FakeAuthorizer::allowing(|actor, request| {
            let owner = request.values(identity_domain::authorization::OWNER_ID);
            let caller = actor.user_id().map(|id| id.to_string());
            caller.is_some_and(|id| owner == Some(&[id][..]))
        }))
    }

    #[tokio::test]
    async fn lists_the_callers_own_the_latest_first() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        harness.sign_up("bob@example.com").await;
        harness.connected("ada@example.com").await;
        harness.connected("bob@example.com").await;
        let later = harness.at(TimeDelta::seconds(30));
        let input = crate::ConnectAppInput {
            request: app_request(),
            email: "ada@example.com".to_owned(),
            password: crate::testing::PASSWORD.to_owned(),
        };
        let connect = &later.app_sign_in().unwrap().connect_app;
        connect.execute(&Actor::anonymous(), &input).await.unwrap();
        let list = list_asking(&harness, own_only());
        let page = |after| PageRequest::new(Some("1"), after, None).unwrap();

        let first = list
            .execute(&Actor::user(ada), None, page(None))
            .await
            .unwrap();
        let cursor = first.next_cursor().map(ToString::to_string);
        let second = list
            .execute(&Actor::user(ada), Some(ada), page(cursor.as_deref()))
            .await
            .unwrap();

        let ages = [&first, &second].map(|page| {
            let [app] = page.items() else {
                panic!("one app: {page:?}");
            };
            assert_eq!(app.user_id, ada);
            app.connected_at - harness.now()
        });
        assert_eq!(ages, [TimeDelta::seconds(30), TimeDelta::zero()]);
        assert!(!second.has_next());
    }

    #[tokio::test]
    async fn asks_about_the_list_and_then_about_each_app_on_the_page() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        harness.connected("ada@example.com").await;
        harness.connected("ada@example.com").await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let list = list_asking(&harness, authorizer.clone());

        let admin = harness.admin();
        let page = list
            .execute(&admin, Some(ada), PageRequest::default())
            .await;

        assert_eq!(page.unwrap().items().len(), 2);
        let asked = on_apps_of(ada, LIST_CONNECTED_APPS);
        assert_eq!(asked.resource(), ALL_CONNECTED_APPS);
        assert_eq!(authorizer.asked(), [asked.clone(), asked.clone(), asked]);
        assert_eq!(authorizer.reads(), 1, "of the caller's policies");
    }

    #[tokio::test]
    async fn an_app_that_the_caller_may_not_see_refuses_the_page_that_holds_it() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        harness.connected("ada@example.com").await;
        harness.connected("ada@example.com").await;
        // Each app is asked about as the list is, so only their order tells
        // the second app's from the others.
        let asked = AtomicUsize::new(0);
        let rule = move |_: &Actor, _: &AccessRequest| asked.fetch_add(1, Ordering::SeqCst) < 2;
        let list = list_asking(&harness, Arc::new(FakeAuthorizer::allowing(rule)));

        let page = list
            .execute(&Actor::user(ada), None, PageRequest::default())
            .await;

        assert_eq!(page.unwrap_err().code(), "authorization.denied");
    }

    #[tokio::test]
    async fn someone_elses_are_shown_only_to_whom_policies_let_see_them() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let bob = harness.sign_up("bob@example.com").await.user_id;
        harness.connected("ada@example.com").await;
        let list = list_asking(&harness, own_only());
        let refused = async |actor: &Actor, user_id| {
            // Before it reads a page.
            let refused = list.execute(actor, user_id, unreadable_page()).await;
            let refused = refused.unwrap_err();
            (refused.kind(), refused.code().to_owned())
        };

        let denied = (ErrorKind::Forbidden, "authorization.denied".to_owned());
        assert_eq!(refused(&Actor::user(bob), Some(ada)).await, denied);
        let robot = Actor::service_account(Uuid::now_v7());
        assert_eq!(refused(&robot, Some(ada)).await, denied);
        assert_eq!(
            refused(&Actor::anonymous(), None).await,
            (
                ErrorKind::Unauthorized,
                "authentication.required".to_owned()
            )
        );

        // One that may do anything has no account of a person's own to list
        // the apps of: it names one.
        let list = &harness
            .use_cases
            .connected_apps()
            .unwrap()
            .list_connected_apps;
        let own = list.execute(&robot, None, PageRequest::default()).await;
        assert_eq!(own.unwrap_err().code(), "authorization.denied");
        let hers = list
            .execute(&robot, Some(ada), PageRequest::default())
            .await;
        assert_eq!(hers.unwrap().items().len(), 1);
    }

    #[tokio::test]
    async fn an_app_is_listed_for_as_long_as_it_may_get_tokens() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        // This one never exchanges its code.
        harness.connect("ada@example.com").await;
        let listed = async |later| {
            let use_cases = harness.at(later);
            let list = &use_cases.connected_apps().unwrap().list_connected_apps;
            let page = list
                .execute(&Actor::user(ada), None, PageRequest::default())
                .await;
            page.unwrap().items().len()
        };

        assert_eq!(listed(TimeDelta::seconds(59)).await, 1);
        assert_eq!(listed(TimeDelta::seconds(60)).await, 0);

        harness.connected("ada@example.com").await;
        assert_eq!(listed(TimeDelta::days(30) - TimeDelta::seconds(1)).await, 1);
        assert_eq!(listed(TimeDelta::days(30)).await, 0);
    }
}
