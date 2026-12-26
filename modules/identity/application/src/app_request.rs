use std::{fmt, sync::Arc};

use identity_domain::{
    AppAddress, AppDocuments, CodeChallenge, Connection, IdentityError, Resources, ReturnAddress,
};
use kernel::AppError;

use crate::{AppSettings, AppSignInSettings, IdentityPorts};

/// What an app asks with, as it opened the page in the person's browser:
/// the query of an OAuth authorization request (OAuth 2.1, section 4.1.1),
/// with the app's `resource` (RFC 8707), unchecked. Anyone can write one.
///
/// A parameter with an empty value was left out, as OAuth has it.
#[derive(Clone, Default)]
pub struct AppRequest {
    /// `code`, the only answer that there is.
    pub response_type: Option<String>,
    /// The address of the document that describes the app.
    pub client_id: Option<String>,
    /// Where the person goes back to with the answer.
    pub redirect_uri: Option<String>,
    /// The SHA-256 of a secret that the app keeps (RFC 7636).
    pub code_challenge: Option<String>,
    /// `S256`, the only method taken.
    pub code_challenge_method: Option<String>,
    /// The one part of the API that the app asks for.
    pub resource: Option<String>,
    /// Goes back with the answer as it is: the app knows its own request
    /// by it.
    pub state: Option<String>,
    /// Refused if there is one: a token here has no scopes.
    pub scope: Option<String>,
}

/// Written by hand so that `state`, by which the app knows the person's
/// browser again, never reaches the logs.
impl fmt::Debug for AppRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppRequest")
            .field("client_id", &self.client_id)
            .field("resource", &self.resource)
            .finish_non_exhaustive()
    }
}

/// An app's request, once it is checked.
pub(crate) struct CheckedRequest {
    pub(crate) connection: Connection,
    state: Option<String>,
    issuer: String,
}

impl CheckedRequest {
    /// Where the person's browser goes with the answer, `name` and `value`:
    /// back to the app, with the `state` that it sent, if it sent one, and
    /// this server's name, `iss`, by which an app that asks several servers
    /// knows whose answer it is (RFC 9207).
    pub(crate) fn answered(&self, name: &str, value: &str) -> String {
        let state = self.state.as_deref().map(|state| ("state", state));
        let parameters: Vec<_> = [(name, value)]
            .into_iter()
            .chain(state)
            .chain([("iss", self.issuer.as_str())])
            .collect();
        self.connection.return_address.with(&parameters)
    }
}

/// Checks what apps ask with: shared by the two use cases that the page
/// calls, [`DescribeAppRequest`](crate::DescribeAppRequest) before the
/// person answers, and [`ConnectApp`](crate::ConnectApp) once more as they
/// say yes, since the page may have asked long before, or not at all.
#[derive(Clone)]
pub(crate) struct AppRequests {
    documents: Arc<dyn AppDocuments>,
    resources: Resources,
    settings: AppSignInSettings,
}

impl AppRequests {
    pub(crate) fn new(
        ports: &IdentityPorts,
        apps: &AppSettings,
        settings: &AppSignInSettings,
    ) -> Self {
        Self {
            documents: ports.app_documents.clone(),
            resources: apps.resources.clone(),
            settings: settings.clone(),
        }
    }

    /// The longest `state` that goes back to an app, in bytes. OAuth sets no
    /// limit, but the browser's address must hold it.
    const MAX_STATE: usize = 4096;

    /// The request, if this server lets the app ask, and if the app says of
    /// itself, in its document, what it asks with. The document comes last,
    /// so that nothing is read for a request that is refused without it.
    ///
    /// Whatever is wrong, the person stays on the page, which says what it
    /// is, and is not sent back to the app: until the document has said so,
    /// nothing shows that the address in the request is the app's.
    pub(crate) async fn check(&self, request: &AppRequest) -> Result<CheckedRequest, AppError> {
        let mut checked = self.read(request)?;
        let asked = &mut checked.connection;
        let document = self.documents.read(&asked.address).await?;
        if !asked.return_address.is_one_of(document.return_addresses()) {
            return Err(IdentityError::InvalidAppRequest(
                "`redirect_uri` is not one of those that the app's document lists",
            )
            .into());
        }
        asked.name = document.name().cloned();
        Ok(checked)
    }

    /// What the request asks for, as far as it can be told without the
    /// app's document.
    fn read(&self, request: &AppRequest) -> Result<CheckedRequest, IdentityError> {
        let response_type = request.response_type.as_deref();
        if required(response_type, "`response_type` is missing")? != "code" {
            return Err(IdentityError::InvalidAppRequest(
                "`response_type` must be `code`",
            ));
        }
        let client_id = required(request.client_id.as_deref(), "`client_id` is missing")?;
        let address = AppAddress::parse(client_id)?;
        if !self.settings.allowed.allow(&address) {
            return Err(IdentityError::AppNotAllowed);
        }
        let redirect_uri = required(request.redirect_uri.as_deref(), "`redirect_uri` is missing")?;
        let return_address = ReturnAddress::parse(redirect_uri)?;
        let challenge = required(
            request.code_challenge.as_deref(),
            "`code_challenge` is missing: the app must use PKCE",
        )?;
        // Left out, it would mean `plain`, which sends the secret itself.
        let method = given(request.code_challenge_method.as_deref());
        if method != Some("S256") {
            return Err(IdentityError::InvalidAppRequest(
                "`code_challenge_method` must be `S256`",
            ));
        }
        let challenge = CodeChallenge::parse(challenge)?;
        if given(request.scope.as_deref()).is_some() {
            return Err(IdentityError::InvalidAppRequest(
                "`scope` must be left out: a token here has no scopes, and policies decide what \
                 a person may do",
            ));
        }
        let resource = required(
            request.resource.as_deref(),
            "`resource` is missing: the app must say which part of this server it asks for",
        )?;
        let resource = self.resources.named(resource)?.to_owned();
        let state = given(request.state.as_deref());
        if state.is_some_and(|state| state.len() > Self::MAX_STATE) {
            return Err(IdentityError::InvalidAppRequest("`state` is too long"));
        }
        Ok(CheckedRequest {
            connection: Connection {
                address,
                name: None,
                resource,
                return_address,
                challenge,
            },
            state: state.map(str::to_owned),
            issuer: self.settings.issuer.clone(),
        })
    }
}

/// The value of a parameter, unless it was left out: with no value, too
/// (OAuth 2.1, section 3.1).
fn given(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// As [`given`], of a parameter that the request must have.
fn required<'a>(value: Option<&'a str>, missing: &'static str) -> Result<&'a str, IdentityError> {
    given(value).ok_or(IdentityError::InvalidAppRequest(missing))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use identity_domain::AppDocument;

    use super::*;
    use crate::testing::{
        APP, APP_RETURN, Harness, OTHER_APP, RESOURCE, app_request, app_settings, document_of,
    };

    /// The check of requests on the harness's documents.
    fn requests(harness: &Harness) -> AppRequests {
        requests_on(&harness.ports())
    }

    fn requests_on(ports: &IdentityPorts) -> AppRequests {
        let apps = app_settings();
        AppRequests::new(ports, &apps, apps.sign_in.as_ref().unwrap())
    }

    #[tokio::test]
    async fn a_request_is_taken_as_the_apps_document_has_it() {
        let harness = Harness::new();

        let checked = requests(&harness).check(&app_request()).await.unwrap();

        let asked = &checked.connection;
        assert_eq!(asked.address.as_str(), APP);
        assert_eq!(asked.name.as_ref().unwrap().as_str(), "Claude");
        assert_eq!(asked.resource, RESOURCE);
        assert_eq!(asked.return_address.as_str(), APP_RETURN);
        assert!(asked.challenge.is_met_by(crate::testing::VERIFIER));
        assert_eq!(
            checked.answered("code", "a+code"),
            "https://claude.ai/callback?code=a%2Bcode&state=a%20state\
             &iss=https%3A%2F%2Fapi.example.com"
        );
    }

    #[tokio::test]
    async fn an_empty_parameter_was_left_out() {
        let harness = Harness::new();
        let empty = Some(String::new());
        let request = AppRequest {
            state: empty.clone(),
            scope: empty.clone(),
            ..app_request()
        };

        let checked = requests(&harness).check(&request).await.unwrap();

        assert_eq!(
            checked.answered("code", "a"),
            "https://claude.ai/callback?code=a&iss=https%3A%2F%2Fapi.example.com"
        );
        let without = AppRequest {
            code_challenge: empty,
            ..app_request()
        };
        let Err(refused) = requests(&harness).check(&without).await else {
            panic!("a request without PKCE is taken");
        };
        assert!(refused.message().contains("`code_challenge` is missing"));
    }

    /// Documents that count how often one is read.
    struct Counted(Arc<dyn AppDocuments>, AtomicUsize);

    #[async_trait]
    impl AppDocuments for Counted {
        async fn read(&self, address: &AppAddress) -> Result<AppDocument, AppError> {
            self.1.fetch_add(1, Ordering::SeqCst);
            self.0.read(address).await
        }
    }

    #[tokio::test]
    async fn whatever_is_wrong_with_a_request_is_said_before_any_document_is_read() {
        let harness = Harness::new();
        let ports = harness.ports();
        let documents = Arc::new(Counted(ports.app_documents.clone(), AtomicUsize::new(0)));
        let requests = requests_on(&IdentityPorts {
            app_documents: documents.clone(),
            ..ports
        });
        let set = |value: &str| Some(value.to_owned());
        let request = app_request;
        let invalid = "identity.invalid_app_request";

        for (request, code, says) in [
            (
                AppRequest {
                    response_type: None,
                    ..request()
                },
                invalid,
                "`response_type` is missing",
            ),
            (
                AppRequest {
                    response_type: set("token"),
                    ..request()
                },
                invalid,
                "`response_type` must be `code`",
            ),
            (
                AppRequest {
                    client_id: None,
                    ..request()
                },
                invalid,
                "`client_id` is missing",
            ),
            (
                AppRequest {
                    client_id: set("an-id-that-was-registered"),
                    ..request()
                },
                invalid,
                "`client_id` must be",
            ),
            (
                AppRequest {
                    client_id: set("https://evil.example/client"),
                    ..request()
                },
                "identity.app_not_allowed",
                "has not named their host",
            ),
            (
                AppRequest {
                    redirect_uri: None,
                    ..request()
                },
                invalid,
                "`redirect_uri` is missing",
            ),
            (
                AppRequest {
                    redirect_uri: set("http://claude.ai/callback"),
                    ..request()
                },
                invalid,
                "`redirect_uri` must be",
            ),
            (
                AppRequest {
                    code_challenge: None,
                    ..request()
                },
                invalid,
                "`code_challenge` is missing",
            ),
            (
                AppRequest {
                    code_challenge: set("short"),
                    ..request()
                },
                invalid,
                "`code_challenge` must be",
            ),
            (
                AppRequest {
                    code_challenge_method: None,
                    ..request()
                },
                invalid,
                "`code_challenge_method` must be `S256`",
            ),
            (
                AppRequest {
                    code_challenge_method: set("plain"),
                    ..request()
                },
                invalid,
                "`code_challenge_method` must be `S256`",
            ),
            (
                AppRequest {
                    scope: set("read"),
                    ..request()
                },
                invalid,
                "`scope` must be left out",
            ),
            (
                AppRequest {
                    resource: None,
                    ..request()
                },
                invalid,
                "`resource` is missing",
            ),
            (
                AppRequest {
                    resource: set("https://api.example.com/graphql"),
                    ..request()
                },
                "identity.invalid_target",
                "`resource` names nothing",
            ),
            (
                AppRequest {
                    state: Some("a".repeat(4097)),
                    ..request()
                },
                invalid,
                "`state` is too long",
            ),
        ] {
            let Err(refused) = requests.check(&request).await else {
                panic!("taken, not refused: {says}");
            };
            assert_eq!(refused.code(), code, "{says}");
            assert!(refused.message().contains(says), "{refused:?}");
        }
        assert_eq!(documents.1.load(Ordering::SeqCst), 0);

        let longest = AppRequest {
            state: Some("a".repeat(4096)),
            ..request()
        };
        assert!(requests.check(&longest).await.is_ok());
        assert_eq!(documents.1.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_document_says_where_people_may_be_sent_back_to() {
        let harness = Harness::new();
        let program = document_of(
            OTHER_APP,
            &["https://chatgpt.com/callback", "http://localhost/callback"],
        );
        harness.documents.publish(OTHER_APP, program);
        let sent_to = |redirect_uri: &str| AppRequest {
            client_id: Some(OTHER_APP.to_owned()),
            redirect_uri: Some(redirect_uri.to_owned()),
            ..app_request()
        };

        for listed in [
            "https://chatgpt.com/callback",
            "http://localhost/callback",
            "http://localhost:53682/callback",
        ] {
            let checked = requests(&harness).check(&sent_to(listed)).await.unwrap();
            assert_eq!(checked.connection.return_address.as_str(), listed);
        }
        for other in [
            APP_RETURN,
            "https://chatgpt.com/callback/more",
            "http://127.0.0.1:53682/callback",
        ] {
            let Err(refused) = requests(&harness).check(&sent_to(other)).await else {
                panic!("the browser would go to {other}");
            };
            assert_eq!(refused.code(), "identity.invalid_app_request");
            assert!(refused.message().contains("document lists"), "{refused:?}");
        }
    }

    #[tokio::test]
    async fn an_app_whose_document_cannot_be_read_gets_nothing() {
        let harness = Harness::new();
        let unpublished = AppRequest {
            client_id: Some("https://claude.ai/another".to_owned()),
            ..app_request()
        };

        let Err(refused) = requests(&harness).check(&unpublished).await else {
            panic!("an app that says nothing of itself is taken");
        };

        assert_eq!(refused.code(), "identity.unreadable_app");
    }

    #[tokio::test]
    async fn the_resource_is_known_with_its_host_in_capitals_too() {
        let harness = Harness::new();
        let request = AppRequest {
            resource: Some("HTTPS://API.example.com/mcp".to_owned()),
            ..app_request()
        };

        let checked = requests(&harness).check(&request).await.unwrap();

        assert_eq!(checked.connection.resource, RESOURCE);
    }

    #[test]
    fn a_request_never_shows_its_state() {
        let shown = format!("{:?}", app_request());

        assert!(shown.contains(APP), "{shown}");
        assert!(!shown.contains("a state"), "{shown}");
    }
}
