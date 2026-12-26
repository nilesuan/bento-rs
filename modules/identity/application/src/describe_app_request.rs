use std::{fmt, sync::Arc};

use identity_domain::{AttemptFlow, features::CONNECTED_APPS};
use kernel::{Actor, AppError, FeatureFlags};

use crate::{
    AppRequest, AppSettings, AppSignInSettings, AttemptLimits, IdentityPorts,
    app_request::AppRequests,
    attempts::{Attempts, Target},
};

/// Which app asks a person for their account, for what, and where it sends
/// them back to: what they need to know before they say yes.
#[derive(Clone, PartialEq, Eq)]
pub struct AppRequestView {
    /// Whom the app is known as: the host of its address, `claude.ai`, and
    /// the port if it has one. The one thing here that is proved.
    pub host: String,
    /// What the app calls itself, if people can read it. Nothing proves it.
    pub name: Option<String>,
    /// The part of the API that it asks for, by its address.
    pub resource: String,
    /// The host that the browser goes back to, with its port if it has one.
    pub returns_to: String,
    /// Whether that is the person's own computer, where any program may be
    /// the one that listens.
    pub returns_to_this_computer: bool,
    /// Where the browser goes if they say no: back to the app, which then
    /// knows it.
    pub decline_url: String,
}

/// Written by hand so that the app's `state`, which `decline_url` holds,
/// never reaches the logs.
impl fmt::Debug for AppRequestView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppRequestView")
            .field("host", &self.host)
            .field("resource", &self.resource)
            .field("returns_to", &self.returns_to)
            .finish_non_exhaustive()
    }
}

/// Says which app is asking a person for their account, before they sign
/// in, for the page that they answer on. It reads the app's document, from
/// wherever the request says that it is, so its attempts are counted, per
/// address, and those past the limit get `identity.too_many_attempts`.
///
/// Fails with what is wrong with the request, for the person to tell the
/// app's maker: an app on a host that the server does not let in
/// (`identity.app_not_allowed`), a document that cannot be read or used
/// (`identity.unreadable_app`), a part of the API that there is not
/// (`identity.invalid_target`), and anything else
/// (`identity.invalid_app_request`). While the feature is on for nobody,
/// nothing is read or counted.
#[derive(Clone)]
pub struct DescribeAppRequest {
    features: Arc<dyn FeatureFlags>,
    attempts: Attempts,
    requests: AppRequests,
}

impl DescribeAppRequest {
    pub fn new(
        ports: &IdentityPorts,
        limits: &AttemptLimits,
        apps: &AppSettings,
        settings: &AppSignInSettings,
    ) -> Self {
        Self {
            features: ports.features.clone(),
            attempts: Attempts::new(ports.attempts.clone(), ports.clock.clone(), limits),
            requests: AppRequests::new(ports, apps, settings),
        }
    }

    /// `actor` is whoever is calling, signed in or not: only its address
    /// counts.
    // authorization: what an app asks with, before the person signs in:
    // identity's flow that proves who the caller is, which no policy
    // governs (ADR 0033).
    pub async fn execute(
        &self,
        actor: &Actor,
        request: &AppRequest,
    ) -> Result<AppRequestView, AppError> {
        self.features.require_for_anyone(CONNECTED_APPS).await?;
        self.attempts
            .count(AttemptFlow::ConnectApp, actor, Target::None)
            .await?;
        let checked = self.requests.check(request).await?;
        let asked = &checked.connection;
        Ok(AppRequestView {
            host: asked.address.host().to_owned(),
            name: asked.name.as_ref().map(ToString::to_string),
            resource: asked.resource.clone(),
            returns_to: asked.return_address.host().to_owned(),
            returns_to_this_computer: asked.return_address.is_on_this_computer(),
            decline_url: checked.answered("error", "access_denied"),
        })
    }
}

#[cfg(test)]
mod tests {
    use kernel::{ErrorKind, testing::FakeFeatures};
    use uuid::Uuid;

    use super::*;
    use crate::{
        FlowLimits,
        testing::{
            ADDRESS, APP, Harness, OTHER_ADDRESS, RESOURCE, app_request, app_settings, document_of,
            limit,
        },
    };

    #[tokio::test]
    async fn says_who_asks_for_what_and_where_it_sends_the_person() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let describe = &harness.app_sign_in().describe_app_request;

        let view = describe
            .execute(&Actor::anonymous(), &app_request())
            .await
            .unwrap();

        assert_eq!(
            view,
            AppRequestView {
                host: "claude.ai".to_owned(),
                name: Some("Claude".to_owned()),
                resource: RESOURCE.to_owned(),
                returns_to: "claude.ai".to_owned(),
                returns_to_this_computer: false,
                decline_url: "https://claude.ai/callback?error=access_denied&state=a%20state\
                              &iss=https%3A%2F%2Fapi.example.com"
                    .to_owned(),
            }
        );
        let shown = format!("{view:?}");
        assert!(shown.contains("claude.ai"), "{shown}");
        assert!(!shown.contains("a%20state"), "{shown}");
        assert_eq!(harness.apps_of(ada).await, [], "asking gives nothing");
    }

    #[tokio::test]
    async fn says_when_the_person_goes_back_to_a_program_on_their_own_computer() {
        let harness = Harness::new();
        let mut document = document_of(APP, &["http://127.0.0.1/callback"]);
        document.client_name = None;
        harness.documents.publish(APP, document);
        let request = AppRequest {
            redirect_uri: Some("http://127.0.0.1:53682/callback".to_owned()),
            ..app_request()
        };

        let view = harness
            .app_sign_in()
            .describe_app_request
            .execute(&Actor::anonymous(), &request)
            .await
            .unwrap();

        assert!(view.returns_to_this_computer);
        assert_eq!(view.returns_to, "127.0.0.1:53682");
        assert_eq!((view.host.as_str(), view.name), ("claude.ai", None));
    }

    #[tokio::test]
    async fn past_its_limit_an_address_has_no_more_documents_read() {
        let harness = Harness::new();
        let limits = AttemptLimits {
            connect_app: FlowLimits {
                per_address: limit(2),
                per_account: None,
            },
            ..harness.limits()
        };
        let limited = harness.limited(&limits);
        let describe = &limited.app_sign_in().unwrap().describe_app_request;
        let from = |ip| Actor::anonymous().with_source_ip(ip);
        // Reading it says that there is no such document: nothing else does.
        let unpublished = AppRequest {
            client_id: Some("https://claude.ai/another".to_owned()),
            ..app_request()
        };

        for _ in 0..2 {
            let refused = describe.execute(&from(ADDRESS), &unpublished).await;
            assert_eq!(refused.unwrap_err().code(), "identity.unreadable_app");
        }
        let refused = describe.execute(&from(ADDRESS), &unpublished).await;

        assert_eq!(refused.unwrap_err().code(), "identity.too_many_attempts");
        let elsewhere = describe.execute(&from(OTHER_ADDRESS), &app_request()).await;
        assert!(elsewhere.is_ok(), "another address is counted apart");
    }

    #[tokio::test]
    async fn while_the_feature_is_on_for_nobody_it_says_nothing_and_counts_nothing() {
        let harness = Harness::new();
        let caller = Actor::anonymous().with_source_ip(ADDRESS);
        // With `features`, and one attempt from each address.
        let says = async |features| {
            let ports = IdentityPorts {
                features: Arc::new(features),
                ..harness.ports()
            };
            let limits = AttemptLimits {
                connect_app: FlowLimits {
                    per_address: limit(1),
                    per_account: None,
                },
                ..harness.limits()
            };
            let apps = app_settings();
            let sign_in = apps.sign_in.as_ref().unwrap();
            let describe = DescribeAppRequest::new(&ports, &limits, &apps, sign_in);
            let view = describe.execute(&caller, &app_request()).await;
            view.map(|view| view.host)
                .map_err(|err| (err.kind(), err.code().to_owned()))
        };

        for _ in 0..2 {
            assert_eq!(
                says(FakeFeatures::off()).await,
                Err((ErrorKind::NotFound, "feature.unavailable".to_owned()))
            );
        }

        // On for one person, it answers whoever is asking, and counts them:
        // who they are, they say on the page.
        let for_one = || FakeFeatures::on_for(Uuid::now_v7(), &[CONNECTED_APPS]);
        assert_eq!(says(for_one()).await, Ok("claude.ai".to_owned()));
        assert_eq!(
            says(for_one()).await,
            Err((
                ErrorKind::TooManyRequests,
                "identity.too_many_attempts".to_owned()
            ))
        );
    }

    #[tokio::test]
    async fn reads_no_document_while_attempts_cannot_be_counted() {
        let harness = Harness::new();

        let err = harness
            .with_attempts_unreachable()
            .app_sign_in()
            .unwrap()
            .describe_app_request
            .execute(&Actor::anonymous().with_source_ip(ADDRESS), &app_request())
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
    }
}
