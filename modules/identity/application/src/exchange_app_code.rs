use std::fmt;

use identity_domain::{AppTokenKind, IdentityError};
use kernel::AppError;

use crate::{
    AppSettings, AppTokens, IdentityPorts, SessionSettings, app_sessions::AppSessions,
    refresh_tokens::APP_CODE,
};

/// Input of [`ExchangeAppCode`]: OAuth's authorization code grant (OAuth
/// 2.1, section 4.1.3).
#[derive(Clone)]
pub struct AppCodeInput {
    /// The app's address.
    pub client_id: String,
    pub code: String,
    /// The secret that the app's `code_challenge` was made from (RFC 7636).
    pub code_verifier: String,
    /// Where the code went, if the app says so again, as OAuth 2.0 had it.
    pub redirect_uri: Option<String>,
    /// What the token is for, if the app says so again (RFC 8707).
    pub resource: Option<String>,
}

/// Written by hand so that the code and the verifier never reach the logs.
impl fmt::Debug for AppCodeInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppCodeInput")
            .field("client_id", &self.client_id)
            .field("resource", &self.resource)
            .finish_non_exhaustive()
    }
}

/// Exchanges the code that an app got, once, within a minute, for its first
/// tokens (ADR 0165).
///
/// The app shows the secret that it kept (PKCE), so whoever caught the code
/// on its way through the browser has no use for it: without the secret,
/// they neither get tokens for it nor use it up. A code that comes back with
/// all of its proof ends the connection: someone has a copy of both.
///
/// Attempts are not counted: a code cannot be guessed (ADR 0038).
#[derive(Clone)]
pub struct ExchangeAppCode {
    sessions: AppSessions,
}

impl ExchangeAppCode {
    pub fn new(ports: &IdentityPorts, sessions: SessionSettings, apps: &AppSettings) -> Self {
        Self {
            sessions: AppSessions::new(ports, sessions, apps, APP_CODE),
        }
    }

    pub async fn execute(&self, input: &AppCodeInput) -> Result<AppTokens, AppError> {
        let (code, app) = self
            .sessions
            .find(
                AppTokenKind::Code,
                &input.code,
                &input.client_id,
                input.resource.as_deref(),
            )
            .await?;
        let went_there = input
            .redirect_uri
            .as_ref()
            .is_none_or(|sent| sent == app.return_address());
        if !went_there || !app.challenge().is_met_by(&input.code_verifier) {
            return Err(IdentityError::InvalidGrant.into());
        }
        self.sessions.next_tokens(&code, &app).await
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use async_trait::async_trait;
    use identity_domain::{
        Account, AllowedApps, Resources, UserAccounts, features::CONNECTED_APPS,
        jobs::RevocationToList,
    };
    use kernel::{ErrorKind, TimeDelta, testing::FakeFeatures};
    use uuid::Uuid;

    use super::*;
    use crate::{
        AppSignInSettings, MAX_ACCESS_TOKEN_TTL,
        sessions::REVOCATION_TTL,
        testing::{
            APP_RETURN, DeletedWhileUnderWay, Harness, ISSUER, OTHER_APP, OTHER_RESOURCE, RESOURCE,
            TracedWarnings, UNLISTED, VERIFIER, app_settings, code_input,
        },
    };

    /// What `log_used_twice` says of an app's code.
    const USED_TWICE: &str = "an app's code was used twice, so its session must end: someone may \
                              have a copy of it";

    /// The code of the refusal that `input` gets.
    async fn refused(harness: &Harness, input: &AppCodeInput) -> String {
        let exchange = &harness.app_sign_in().exchange_app_code;
        let refused = exchange.execute(input).await;
        refused.expect_err("no tokens").code().to_owned()
    }

    #[tokio::test]
    async fn a_code_gets_the_app_tokens_for_what_the_person_let_it_into_alone() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let code = harness.connect("ada@example.com").await;

        let tokens = harness
            .app_sign_in()
            .exchange_app_code
            .execute(&code_input(&code))
            .await
            .unwrap();

        assert_eq!(tokens.expires_in_secs, 15 * 60);
        let authenticate = &harness.use_cases.authenticate;
        let actor = authenticate
            .for_resource(&tokens.access_token, RESOURCE)
            .await
            .unwrap();
        assert_eq!(actor.user_id(), Some(ada), "it calls as the person");
        let elsewhere = authenticate
            .for_resource(&tokens.access_token, OTHER_RESOURCE)
            .await;
        assert_eq!(elsewhere.unwrap_err().code(), "identity.invalid_token");
        assert!(
            !harness.works(&tokens.access_token).await,
            "REST and GraphQL take it for no token"
        );
        let shown = format!("{tokens:?}");
        for token in [&tokens.access_token, &tokens.refresh_token] {
            assert!(!shown.contains(token.as_str()), "{shown}");
        }
        let [app] = &harness.apps_of(ada).await[..] else {
            panic!("one app");
        };
        assert_eq!(app.last_used_at, Some(harness.now()));
        assert_eq!(app.expires_at, harness.now() + TimeDelta::days(30));
    }

    #[tokio::test]
    async fn a_code_works_for_a_minute() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let exchange = async |code: &str, later| {
            let use_cases = harness.at(TimeDelta::seconds(later));
            let exchange = &use_cases.app_sign_in().unwrap().exchange_app_code;
            let tokens = exchange.execute(&code_input(code)).await;
            tokens.map(drop).map_err(|err| err.code().to_owned())
        };

        let in_time = harness.connect("ada@example.com").await;
        assert_eq!(exchange(&in_time, 59).await, Ok(()));
        let late = harness.connect("ada@example.com").await;
        assert_eq!(
            exchange(&late, 60).await,
            Err("identity.invalid_grant".to_owned())
        );
    }

    /// Whoever has a copy of the code alone, as it passed through the
    /// browser, gets nothing for it, and cannot spoil it for the app.
    #[tokio::test]
    async fn only_the_app_that_asked_can_use_its_code_or_use_it_up() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let code = harness.connect("ada@example.com").await;
        let right = code_input(&code);

        for (input, says) in [
            (
                AppCodeInput {
                    client_id: OTHER_APP.to_owned(),
                    ..right.clone()
                },
                "identity.invalid_grant",
            ),
            (
                AppCodeInput {
                    client_id: "not an address".to_owned(),
                    ..right.clone()
                },
                "identity.invalid_client",
            ),
            (
                AppCodeInput {
                    code_verifier: VERIFIER.replace('d', "e"),
                    ..right.clone()
                },
                "identity.invalid_grant",
            ),
            (
                AppCodeInput {
                    code_verifier: String::new(),
                    ..right.clone()
                },
                "identity.invalid_grant",
            ),
            (
                AppCodeInput {
                    redirect_uri: Some("https://claude.ai/elsewhere".to_owned()),
                    ..right.clone()
                },
                "identity.invalid_grant",
            ),
            (
                AppCodeInput {
                    resource: Some(OTHER_RESOURCE.to_owned()),
                    ..right.clone()
                },
                "identity.invalid_target",
            ),
            (
                AppCodeInput {
                    resource: Some("https://api.example.com/graphql".to_owned()),
                    ..right.clone()
                },
                "identity.invalid_target",
            ),
            (code_input("not a code"), "identity.invalid_grant"),
        ] {
            assert_eq!(refused(&harness, &input).await, says, "{input:?}");
        }

        // Nor does the app have to say again what it said before.
        let again = AppCodeInput {
            redirect_uri: Some(APP_RETURN.to_owned()),
            resource: None,
            ..right
        };
        let exchange = &harness.app_sign_in().exchange_app_code;
        let tokens = exchange.execute(&again).await.unwrap();
        assert!(harness.opens(&tokens.access_token).await);
    }

    #[tokio::test]
    async fn while_the_feature_is_off_for_the_person_a_code_gets_nothing_and_still_works() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let code = harness.connect("ada@example.com").await;
        let exchange = async |features, code_verifier: &str| {
            let input = AppCodeInput {
                code_verifier: code_verifier.to_owned(),
                ..code_input(&code)
            };
            let use_cases = harness.with_features(features);
            let exchange = &use_cases.app_sign_in().unwrap().exchange_app_code;
            let tokens = exchange.execute(&input).await;
            tokens.map(drop).map_err(|err| err.code().to_owned())
        };

        for features in [FakeFeatures::off, || {
            FakeFeatures::on_for(Uuid::now_v7(), &[CONNECTED_APPS])
        }] {
            assert_eq!(
                exchange(features(), VERIFIER).await,
                Err("feature.unavailable".to_owned())
            );
            assert_eq!(
                exchange(features(), "not the app's secret").await,
                Err("identity.invalid_grant".to_owned()),
                "only the app itself is told"
            );
        }

        let for_her = FakeFeatures::on_for(ada, &[CONNECTED_APPS]);
        assert_eq!(exchange(for_her, VERIFIER).await, Ok(()));
    }

    #[tokio::test]
    async fn a_code_that_comes_back_ends_the_connection_and_is_logged_once() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let code = harness.connect("ada@example.com").await;
        let exchange = &harness.app_sign_in().exchange_app_code;
        let tokens = exchange.execute(&code_input(&code)).await.unwrap();
        // Without the app's own secret, a copy of the code ends nothing.
        let copy = AppCodeInput {
            code_verifier: VERIFIER.replace('d', "e"),
            ..code_input(&code)
        };
        assert_eq!(refused(&harness, &copy).await, "identity.invalid_grant");
        assert!(harness.opens(&tokens.access_token).await);
        let traced = TracedWarnings::start();

        for _ in 0..2 {
            let back = refused(&harness, &code_input(&code)).await;
            assert_eq!(back, "identity.invalid_grant");
        }

        assert!(!harness.opens(&tokens.access_token).await);
        assert_eq!(
            harness.refusal_of(&tokens.refresh_token).await,
            "identity.invalid_grant"
        );
        assert_eq!(harness.apps_of(ada).await, []);
        let events = traced.events();
        let [event] = &events[..] else {
            panic!("one event: {events:?}");
        };
        assert_eq!(event.message, USED_TWICE);
        let fields: Vec<_> = event
            .fields
            .iter()
            .map(|(name, value)| (&**name, &**value))
            .collect();
        assert_eq!(
            fields,
            [("flow", "app_code"), ("reason", "it had been used before")]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn of_two_requests_with_the_same_code_at_once_neither_keeps_its_tokens() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let code = harness.connect("ada@example.com").await;
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        let exchange = || {
            let exchange = harness.app_sign_in().exchange_app_code.clone();
            let (input, gate) = (code_input(&code), gate.clone());
            tokio::spawn(async move {
                gate.wait().await;
                exchange.execute(&input).await
            })
        };

        let (one, other) = tokio::join!(exchange(), exchange());

        let results = [one.unwrap(), other.unwrap()];
        assert!(results.iter().any(Result::is_err));
        for tokens in results.into_iter().flatten() {
            assert!(!harness.opens(&tokens.access_token).await);
            assert_eq!(
                harness.refusal_of(&tokens.refresh_token).await,
                "identity.invalid_grant"
            );
        }
    }

    #[tokio::test]
    async fn a_code_that_comes_back_while_the_list_refuses_queues_a_job_that_stops_the_app() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let code = harness.connect("ada@example.com").await;
        let exchange = &harness.app_sign_in().exchange_app_code;
        let tokens = exchange.execute(&code_input(&code)).await.unwrap();
        let refusing = harness.with_revocations_refused();
        let traced = TracedWarnings::start();

        let err = refusing
            .app_sign_in()
            .unwrap()
            .exchange_app_code
            .execute(&code_input(&code))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(traced.saying(UNLISTED).len(), 1);
        assert!(harness.opens(&tokens.access_token).await, "not listed yet");
        assert_eq!(
            harness.revocations_to_list(),
            [RevocationToList {
                flow: "refresh_token_reuse".to_owned(),
                principal: ada,
                sessions: vec![harness.session_of(&tokens.access_token)],
                until: harness.now() + REVOCATION_TTL,
            }]
        );
        harness.run_listing_jobs().await;
        assert!(!harness.opens(&tokens.access_token).await);
    }

    #[tokio::test]
    async fn once_the_settings_name_it_no_more_an_app_gets_nothing_for_its_code() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let code = harness.connect("ada@example.com").await;
        let exchange = async |apps: &AppSettings| {
            let exchange = ExchangeAppCode::new(&harness.ports(), SessionSettings::default(), apps);
            let tokens = exchange.execute(&code_input(&code)).await;
            tokens.map(drop).map_err(|err| err.code().to_owned())
        };

        let without_its_host = AppSettings {
            sign_in: Some(AppSignInSettings {
                issuer: ISSUER.to_owned(),
                allowed: AllowedApps::parse(&["chatgpt.com"]).unwrap(),
            }),
            ..app_settings()
        };
        let off = AppSettings {
            sign_in: None,
            ..app_settings()
        };
        let without_the_resource = AppSettings {
            resources: Resources::new(vec![OTHER_RESOURCE.to_owned()]),
            ..app_settings()
        };
        for (apps, says) in [
            (without_its_host, "identity.app_not_allowed"),
            (off, "identity.app_not_allowed"),
            (without_the_resource, "identity.invalid_grant"),
        ] {
            assert_eq!(exchange(&apps).await, Err(says.to_owned()));
        }
        assert_eq!(exchange(&app_settings()).await, Ok(()), "nothing was used");
    }

    #[tokio::test]
    async fn the_code_of_a_deleted_user_gets_nothing() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let code = harness.connect("ada@example.com").await;
        harness.users.remove(ada);

        let refused = refused(&harness, &code_input(&code)).await;

        assert_eq!(refused, "identity.invalid_grant");
    }

    /// Accounts whose user is deleted as soon as the exchange has found
    /// them, which then takes long.
    struct FoundThenDeleted(Arc<dyn UserAccounts>, Arc<DeletedWhileUnderWay>);

    #[async_trait]
    impl UserAccounts for FoundThenDeleted {
        async fn find(&self, id: Uuid) -> Result<Option<Account>, AppError> {
            let found = self.0.find(id).await?;
            self.1.delete(id).await?;
            Ok(found)
        }

        async fn is_there(&self, id: Uuid) -> Result<bool, AppError> {
            self.0.is_there(id).await
        }

        async fn find_by_email(&self, email: &str) -> Result<Option<Account>, AppError> {
            self.0.find_by_email(email).await
        }

        async fn register(&self, email: &str, name: &str) -> Result<Account, AppError> {
            self.0.register(email, name).await
        }

        async fn register_with_id(
            &self,
            id: Uuid,
            email: &str,
            name: &str,
        ) -> Result<Account, AppError> {
            self.0.register_with_id(id, email, name).await
        }
    }

    #[tokio::test]
    async fn tokens_got_as_the_user_is_deleted_expire_before_their_entry_however_long_it_takes() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let code = harness.connect("ada@example.com").await;
        let deletion = Arc::new(DeletedWhileUnderWay::new(
            &harness,
            Duration::from_secs(30),
            TimeDelta::minutes(10),
        ));
        let ports = harness.ports();
        let exchange = ExchangeAppCode::new(
            &IdentityPorts {
                accounts: Arc::new(FoundThenDeleted(ports.accounts.clone(), deletion.clone())),
                clock: deletion.clock.clone(),
                ..ports.clone()
            },
            SessionSettings {
                access_token_ttl: MAX_ACCESS_TOKEN_TTL,
                ..SessionSettings::default()
            },
            &app_settings(),
        );

        let late = exchange.execute(&code_input(&code)).await.unwrap();

        assert!(!harness.opens(&late.access_token).await, "refused at once");
        let claims = ports.access_tokens.read(&late.access_token).unwrap();
        let listed_until = deletion.listed_until(&harness);
        assert!(
            listed_until >= claims.expires_at + TimeDelta::minutes(1),
            "listed until {listed_until}, the token expires at {}",
            claims.expires_at
        );
    }

    #[tokio::test]
    async fn neither_the_code_nor_the_apps_secret_is_ever_shown() {
        let shown = format!("{:?}", code_input("a-code"));

        assert!(shown.contains("claude.ai"), "{shown}");
        for secret in ["a-code", VERIFIER] {
            assert!(!shown.contains(secret), "{shown}");
        }
    }

    #[tokio::test]
    async fn a_refresh_token_is_no_code() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let tokens = harness.connected("ada@example.com").await;

        for token in [&tokens.refresh_token, &ada.refresh_token] {
            assert_eq!(
                refused(&harness, &code_input(token)).await,
                "identity.invalid_grant"
            );
        }

        assert!(harness.opens(&tokens.access_token).await, "nothing ended");
        assert!(harness.works(&ada.access_token).await);
        assert_eq!(harness.apps_of(ada.user_id).await.len(), 1);
    }
}
