use std::sync::Arc;

use identity_domain::{
    ConnectedAppRepository, IdentityError, SessionId,
    authorization::{self, DISCONNECT_APP, LIST_CONNECTED_APPS, on_connected_app},
    jobs::RevocationFlow,
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};
use uuid::Uuid;

use crate::{IdentityPorts, revocations::SessionRevocations};

/// Disconnects an app from the account of the person who let it in: its
/// next call is refused, and it gets no new token (ADR 0165). Disconnecting
/// it again changes nothing.
///
/// Needs `identity:DisconnectApp` on
/// `urn:bento::identity:connected-app/<id>`, with whose it is as
/// `identity:OwnerId`: `IdentityConnectedApps` lets everyone disconnect
/// their own. Someone who may list it but not disconnect it is told so
/// (403); to anyone else it does not exist (404).
///
/// Records who disconnected it, and when (ADR 0041). If the list of revoked
/// tokens cannot list its access token, a job lists it once it answers
/// (ADR 0093), and disconnecting it again lists it at once.
#[derive(Clone)]
pub struct DisconnectApp {
    authorizer: Arc<dyn Authorizer>,
    apps: Arc<dyn ConnectedAppRepository>,
    revocations: SessionRevocations,
    clock: Arc<dyn Clock>,
}

impl DisconnectApp {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            apps: ports.connected_apps.clone(),
            revocations: SessionRevocations::new(ports),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<(), AppError> {
        let id = SessionId::from_uuid(id);
        let app = self.apps.find(id).await?;
        let request = match &app {
            Some(app) => on_connected_app(DISCONNECT_APP, app),
            None => DISCONNECT_APP.on(authorization::connected_app(id)),
        };
        let read = app
            .as_ref()
            .map(|app| on_connected_app(LIST_CONNECTED_APPS, app));
        self.authorizer
            .authorize_or_hide_unless_readable(
                actor,
                &request,
                read.as_ref(),
                IdentityError::UnknownConnectedApp.into(),
            )
            .await?;
        let app = app.ok_or(IdentityError::UnknownConnectedApp)?;

        let change = Change::new(
            actor,
            DISCONNECT_APP,
            authorization::connected_app(id),
            self.clock.now(),
        )
        .principal(app.user_id());
        if !self.apps.end(id, &change).await? {
            // By an earlier call, or whatever else ended the session, which
            // listed its access tokens or queued a job that lists them: this
            // tries the list again, and queues none.
            return self.revocations.list_again(&[id]).await;
        }
        // Saved with its record: logged now, since a retry after the step
        // below fails finds it ended, and records nothing.
        change.trace();
        self.revocations
            .revoke(RevocationFlow::DisconnectApp, app.user_id(), &[id])
            .await
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::{authorization::OWNER_ID, jobs::RevocationToList};
    use kernel::{
        Author, ErrorKind, PageRequest,
        testing::{FakeAuthorizer, FakeFeatures, TracedChanges},
    };

    use super::*;
    use crate::{
        sessions::REVOCATION_TTL,
        testing::{Harness, TracedWarnings, UNLISTED},
    };

    fn disconnect(harness: &Harness) -> &DisconnectApp {
        &harness.use_cases.connected_apps().unwrap().disconnect_app
    }

    #[tokio::test]
    async fn a_disconnected_app_is_refused_at_once_and_gets_no_new_token() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let app = harness.connected("ada@example.com").await;
        let other = harness.connected("ada@example.com").await;
        let id = harness.session_of(&app.access_token);
        let caller = Actor::user(ada.user_id);
        let traced = TracedChanges::start();

        for time in ["once", "again"] {
            disconnect(&harness).execute(&caller, id).await.unwrap();
            assert_eq!(traced.actions(), ["identity:DisconnectApp"], "{time}");
        }

        assert!(!harness.opens(&app.access_token).await);
        assert_eq!(
            harness.refusal_of(&app.refresh_token).await,
            "identity.invalid_grant"
        );
        assert!(harness.opens(&other.access_token).await, "one app alone");
        assert!(harness.works(&ada.access_token).await);
        let left: Vec<_> = harness.apps_of(ada.user_id).await;
        assert_eq!(
            left.iter().map(|app| app.id).collect::<Vec<_>>(),
            [harness.session_of(&other.access_token)]
        );
        let changes = harness.changes().await;
        let records: Vec<_> = changes
            .iter()
            .filter(|change| change.action == "identity:DisconnectApp")
            .collect();
        let [record] = &records[..] else {
            panic!("one record, though it was asked twice: {changes:?}");
        };
        assert_eq!(record.by, Author::User(ada.user_id));
        assert_eq!(record.principal, Some(ada.user_id));
        assert_eq!(
            record.resource,
            format!("urn:bento::identity:connected-app/{id}")
        );
    }

    #[tokio::test]
    async fn an_app_is_disconnected_before_it_has_exchanged_its_code_too() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let code = harness.connect("ada@example.com").await;
        let id = harness.apps_of(ada).await[0].id;

        disconnect(&harness)
            .execute(&Actor::user(ada), id)
            .await
            .unwrap();

        let exchange = &harness.app_sign_in().exchange_app_code;
        let refused = exchange.execute(&crate::testing::code_input(&code)).await;
        assert_eq!(refused.unwrap_err().code(), "identity.invalid_grant");
    }

    #[tokio::test]
    async fn an_app_is_listed_and_disconnected_while_the_feature_is_off_too() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let app = harness.connected("ada@example.com").await;
        let off = harness.with_features(FakeFeatures::off());
        let apps = off.connected_apps().unwrap();
        let ada = Actor::user(ada);

        let list = &apps.list_connected_apps;
        let page = list.execute(&ada, None, PageRequest::default()).await;
        let page = page.unwrap();
        let [listed] = page.items() else {
            panic!("one app: {page:?}");
        };
        apps.disconnect_app.execute(&ada, listed.id).await.unwrap();

        // It does not come back once the feature is on again.
        assert!(!harness.opens(&app.access_token).await);
        assert_eq!(
            harness.refusal_of(&app.refresh_token).await,
            "identity.invalid_grant"
        );
    }

    #[tokio::test]
    async fn someone_elses_app_does_not_exist_but_to_whom_may_see_it() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let bob = harness.sign_up("bob@example.com").await.user_id;
        let app = harness.connected("ada@example.com").await;
        let id = harness.session_of(&app.access_token);
        // Everyone their own, and support sees everyone's.
        let support = Uuid::now_v7();
        let authorizer = Arc::new(FakeAuthorizer::allowing(move |actor, request| {
            let caller = actor.user_id().unwrap_or_default();
            request.values(OWNER_ID) == Some(&[caller.to_string()][..])
                || (caller == support && request.action() == LIST_CONNECTED_APPS)
        }));
        let use_cases = harness.asking(authorizer.clone());
        let disconnect = &use_cases.connected_apps().unwrap().disconnect_app;
        let refused = async |actor: &Actor, id| {
            let refused = disconnect.execute(actor, id).await.unwrap_err();
            (refused.kind(), refused.code().to_owned())
        };

        let not_there = (
            ErrorKind::NotFound,
            "identity.unknown_connected_app".to_owned(),
        );
        assert_eq!(refused(&Actor::user(bob), id).await, not_there);
        assert_eq!(
            refused(&Actor::user(bob), Uuid::now_v7()).await,
            not_there,
            "as one that is not there"
        );
        assert_eq!(
            refused(&Actor::user(support), id).await,
            (ErrorKind::Forbidden, "authorization.denied".to_owned())
        );
        assert_eq!(
            refused(&Actor::anonymous(), id).await.0,
            ErrorKind::Unauthorized
        );
        // Nor is a session of hers an app.
        let session = harness.sign_in("ada@example.com", crate::testing::PASSWORD);
        let session = harness.session_of(&session.await.unwrap().access_token);
        assert_eq!(refused(&Actor::user(ada), session).await, not_there);

        assert!(harness.opens(&app.access_token).await, "nothing ended");
        disconnect.execute(&Actor::user(ada), id).await.unwrap();
        assert!(!harness.opens(&app.access_token).await);
        let last = authorizer.asked().pop().unwrap();
        assert_eq!(last.action(), DISCONNECT_APP);
        assert_eq!(
            last.resource(),
            format!("urn:bento::identity:connected-app/{id}")
        );
    }

    #[tokio::test]
    async fn while_the_list_refuses_a_job_stops_the_app_once_it_answers() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let app = harness.connected("ada@example.com").await;
        let id = harness.session_of(&app.access_token);
        let refusing = harness.with_revocations_refused();
        let disconnect = &refusing.connected_apps().unwrap().disconnect_app;
        let traced = TracedWarnings::start();

        // One job, however often it is asked.
        for time in ["once", "again"] {
            let err = disconnect.execute(&Actor::user(ada), id).await.unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Internal);
            assert_eq!(
                harness.revocations_to_list(),
                [RevocationToList {
                    flow: "disconnect_app".to_owned(),
                    principal: ada,
                    sessions: vec![id],
                    until: harness.now() + REVOCATION_TTL,
                }],
                "{time}"
            );
        }

        assert!(harness.opens(&app.access_token).await, "not listed yet");
        assert_eq!(harness.apps_of(ada).await, []);
        let logged = traced.saying(UNLISTED);
        assert_eq!(logged.len(), 1);
        assert_eq!(logged[0].fields["flow"], "disconnect_app");
        harness.run_listing_jobs().await;
        assert!(!harness.opens(&app.access_token).await);
    }
}
