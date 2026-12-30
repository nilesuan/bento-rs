use std::fmt;

use identity_domain::AppTokenKind;
use kernel::AppError;

use crate::{AppSettings, AppTokens, IdentityPorts, SessionSettings, app_sessions::AppSessions};

/// Input of [`RefreshAppSession`]: OAuth's refresh token grant (OAuth 2.1,
/// section 4.3).
#[derive(Clone)]
pub struct AppRefreshInput {
    /// The app's address.
    pub client_id: String,
    pub refresh_token: String,
    /// What the token is for, if the app says so again (RFC 8707).
    pub resource: Option<String>,
}

/// Written by hand so that the token never reaches the logs.
impl fmt::Debug for AppRefreshInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppRefreshInput")
            .field("client_id", &self.client_id)
            .field("resource", &self.resource)
            .finish_non_exhaustive()
    }
}

/// Exchanges a connected app's refresh token, once, for its next tokens,
/// without asking the person again (ADR 0165).
///
/// One that comes back after its use ends the connection, as a session's
/// own does ([`RefreshSession`](crate::RefreshSession)): someone has a copy
/// of it, and the app has to ask the person again. A session's own token is
/// no app's, nor the other way round.
#[derive(Clone)]
pub struct RefreshAppSession {
    sessions: AppSessions,
}

impl RefreshAppSession {
    pub fn new(ports: &IdentityPorts, sessions: SessionSettings, apps: &AppSettings) -> Self {
        Self {
            sessions: AppSessions::new(ports, sessions, apps, "app_refresh"),
        }
    }

    pub async fn execute(&self, input: &AppRefreshInput) -> Result<AppTokens, AppError> {
        let (token, app) = self
            .sessions
            .find(
                AppTokenKind::Refresh,
                &input.refresh_token,
                &input.client_id,
                input.resource.as_deref(),
            )
            .await?;
        self.sessions.next_tokens(&token, &app).await
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use async_trait::async_trait;
    use identity_contracts::TokenRevocation;
    use identity_domain::{Account, UserAccounts, features::CONNECTED_APPS};
    use kernel::{Actor, ErrorKind, TimeDelta, testing::FakeFeatures};
    use uuid::Uuid;

    use super::*;
    use crate::{
        AppSignInUseCases, ChangePasswordInput, ResetPasswordInput, TokenRevocationService,
        testing::{
            Harness, OTHER_APP, OTHER_RESOURCE, PASSWORD, TracedWarnings, app_settings, code_input,
            refresh_input,
        },
    };

    /// What the app gets for `refresh_token` from `apps`, or the code of the
    /// refusal.
    async fn refresh(apps: &AppSignInUseCases, refresh_token: &str) -> Result<AppTokens, String> {
        let input = refresh_input(refresh_token);
        let next = apps.refresh_app_session.execute(&input).await;
        next.map_err(|err| err.code().to_owned())
    }

    #[tokio::test]
    async fn an_app_goes_on_without_asking_the_person_again() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let first = harness.connected("ada@example.com").await;
        let later = harness.at(TimeDelta::days(29));

        let second = refresh(later.app_sign_in().unwrap(), &first.refresh_token)
            .await
            .unwrap();

        assert_ne!(second.refresh_token, first.refresh_token);
        let opened = later
            .authenticate
            .for_resource(&second.access_token, crate::testing::RESOURCE)
            .await;
        assert_eq!(opened.unwrap().user_id(), Some(ada));
        assert!(
            later
                .authenticate
                .execute(&second.access_token)
                .await
                .is_err(),
            "REST and GraphQL still take it for no token"
        );
        let [app] = &harness.apps_of(ada).await[..] else {
            panic!("one app");
        };
        let used = harness.now() + TimeDelta::days(29);
        assert_eq!(app.last_used_at, Some(used));
        assert_eq!(app.expires_at, used + TimeDelta::days(30));
        assert_eq!(app.connected_at, harness.now());

        // Thirty days without a call, and the person is asked again.
        let gone = harness.at(TimeDelta::days(59));
        assert_eq!(
            refresh(gone.app_sign_in().unwrap(), &second.refresh_token).await,
            Err("identity.invalid_grant".to_owned())
        );
    }

    #[tokio::test]
    async fn a_refresh_token_that_comes_back_ends_the_connection_and_is_logged_once() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let stolen = harness.connected("ada@example.com").await;
        let apps = harness.app_sign_in();
        let next = refresh(apps, &stolen.refresh_token).await.unwrap();
        let traced = TracedWarnings::start();

        for _ in 0..2 {
            assert_eq!(
                harness.refusal_of(&stolen.refresh_token).await,
                "identity.invalid_grant"
            );
        }

        for tokens in [&stolen, &next] {
            assert!(!harness.opens(&tokens.access_token).await);
        }
        assert_eq!(
            harness.refusal_of(&next.refresh_token).await,
            "identity.invalid_grant"
        );
        assert_eq!(harness.apps_of(ada).await, []);
        let events = traced.events();
        let [event] = &events[..] else {
            panic!("one event: {events:?}");
        };
        assert_eq!(
            event.message,
            "a refresh token was used twice, so its session must end: someone may have a copy \
             of it"
        );
        assert_eq!(event.fields["flow"], "app_refresh");
    }

    #[tokio::test]
    async fn an_app_waits_while_the_feature_is_off_for_the_person_and_then_goes_on() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let first = harness.connected("ada@example.com").await;
        let off = harness.with_features(FakeFeatures::off());
        let for_another = FakeFeatures::on_for(Uuid::now_v7(), &[CONNECTED_APPS]);
        let for_another = harness.with_features(for_another);

        for use_cases in [&off, &for_another] {
            assert_eq!(
                refresh(use_cases.app_sign_in().unwrap(), &first.refresh_token).await,
                Err("feature.unavailable".to_owned())
            );
        }

        let for_her = harness.with_features(FakeFeatures::on_for(ada, &[CONNECTED_APPS]));
        let for_her = for_her.app_sign_in().unwrap();
        let second = refresh(for_her, &first.refresh_token).await.unwrap();
        assert_eq!(harness.apps_of(ada).await.len(), 1);

        // Off or on, a token that comes back ends the connection.
        assert_eq!(
            refresh(off.app_sign_in().unwrap(), &first.refresh_token).await,
            Err("identity.invalid_grant".to_owned())
        );
        assert_eq!(
            refresh(for_her, &second.refresh_token).await,
            Err("identity.invalid_grant".to_owned())
        );
        assert_eq!(harness.apps_of(ada).await, []);
    }

    #[tokio::test]
    async fn only_the_app_itself_can_refresh_and_for_what_it_was_let_into() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let tokens = harness.connected("ada@example.com").await;
        let code = harness.connect("ada@example.com").await;
        let right = refresh_input(&tokens.refresh_token);

        for (input, says) in [
            (
                AppRefreshInput {
                    client_id: OTHER_APP.to_owned(),
                    ..right.clone()
                },
                "identity.invalid_grant",
            ),
            (
                AppRefreshInput {
                    client_id: String::new(),
                    ..right.clone()
                },
                "identity.invalid_client",
            ),
            (
                AppRefreshInput {
                    resource: Some(OTHER_RESOURCE.to_owned()),
                    ..right.clone()
                },
                "identity.invalid_target",
            ),
            (refresh_input("made up"), "identity.invalid_grant"),
            (refresh_input(&code), "identity.invalid_grant"),
        ] {
            let refresh = &harness.app_sign_in().refresh_app_session;
            let refused = refresh.execute(&input).await.unwrap_err();
            assert_eq!(refused.code(), says, "{input:?}");
        }

        let again = AppRefreshInput {
            resource: None,
            ..right
        };
        let refresh = &harness.app_sign_in().refresh_app_session;
        assert!(refresh.execute(&again).await.is_ok(), "nothing was used");
        let exchange = &harness.app_sign_in().exchange_app_code;
        assert!(exchange.execute(&code_input(&code)).await.is_ok());
    }

    /// An app's tokens must not become a session of the person's own, which
    /// opens all of the API.
    #[tokio::test]
    async fn an_apps_token_is_none_of_a_session_nor_the_other_way_round() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let app = harness.connected("ada@example.com").await;
        let accounts = &harness.accounts;

        let refreshed = accounts.refresh_session.execute(&app.refresh_token).await;
        assert_eq!(
            refreshed.unwrap_err().code(),
            "identity.invalid_refresh_token"
        );
        let others = &accounts.sign_out_other_sessions;
        let others = others.execute(&app.refresh_token).await;
        assert_eq!(others.unwrap_err().code(), "identity.invalid_refresh_token");
        accounts.sign_out.execute(&app.refresh_token).await.unwrap();
        assert_eq!(
            harness.refusal_of(&ada.refresh_token).await,
            "identity.invalid_grant"
        );

        assert!(harness.works(&ada.access_token).await, "nobody signed out");
        assert!(harness.opens(&app.access_token).await);
        assert!(
            refresh(harness.app_sign_in(), &app.refresh_token)
                .await
                .is_ok()
        );
        assert!(
            accounts
                .refresh_session
                .execute(&ada.refresh_token)
                .await
                .is_ok()
        );
    }

    /// Whatever ends every session of a person, or every other one, ends
    /// their apps with them.
    #[tokio::test]
    async fn an_app_ends_with_the_persons_other_sessions() {
        for how in [
            "a reset password",
            "a changed password",
            "signed out everywhere else",
            "deleted",
        ] {
            let harness = Harness::new();
            let email = "ada@example.com";
            let ada = harness.sign_up(email).await;
            let app = harness.connected(email).await;
            let code = harness.connect(email).await;

            match how {
                "a reset password" => {
                    harness.ask_for_a_reset(email).await;
                    let input = ResetPasswordInput {
                        token: harness.mailer.last_link("reset-password", email).unwrap(),
                        password: "a brand new passphrase".to_owned(),
                    };
                    let reset = &harness.accounts.reset_password;
                    reset.execute(input).await.unwrap();
                }
                "a changed password" => {
                    let input = ChangePasswordInput {
                        current_password: PASSWORD.to_owned(),
                        new_password: "a brand new passphrase".to_owned(),
                    };
                    let change = &harness.accounts.change_password;
                    let user = Actor::user(ada.user_id);
                    let asking = harness.in_session(&ada);
                    change.execute(&user, asking, input).await.unwrap();
                }
                "signed out everywhere else" => {
                    let others = &harness.accounts.sign_out_other_sessions;
                    others.execute(&ada.refresh_token).await.unwrap();
                }
                _ => {
                    let revocation = TokenRevocationService::new(
                        harness.ports().revoked_tokens,
                        Duration::from_secs(30),
                    );
                    revocation.revoke_user(ada.user_id).await.unwrap();
                    harness.users.remove(ada.user_id);
                }
            }

            assert!(!harness.opens(&app.access_token).await, "{how}");
            assert_eq!(
                harness.refusal_of(&app.refresh_token).await,
                "identity.invalid_grant",
                "{how}"
            );
            let exchange = &harness.app_sign_in().exchange_app_code;
            let refused = exchange.execute(&code_input(&code)).await.unwrap_err();
            assert_eq!(refused.code(), "identity.invalid_grant", "{how}");
        }
    }

    /// Accounts of a users module that cannot answer.
    struct Down;

    #[async_trait]
    impl UserAccounts for Down {
        async fn find(&self, _: Uuid) -> Result<Option<Account>, AppError> {
            Err(AppError::internal("the users module cannot answer"))
        }

        async fn is_there(&self, _: Uuid) -> Result<bool, AppError> {
            Err(AppError::internal("the users module cannot answer"))
        }

        async fn find_by_email(&self, _: &str) -> Result<Option<Account>, AppError> {
            unreachable!("nobody signs in")
        }

        async fn register(&self, _: &str, _: &str) -> Result<Account, AppError> {
            unreachable!("nobody signs up")
        }

        async fn register_with_id(&self, _: Uuid, _: &str, _: &str) -> Result<Account, AppError> {
            unreachable!("nobody signs up")
        }
    }

    #[tokio::test]
    async fn a_refresh_that_fails_does_not_use_up_the_token() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let app = harness.connected("ada@example.com").await;
        let ports = IdentityPorts {
            accounts: Arc::new(Down),
            ..harness.ports()
        };

        let err = RefreshAppSession::new(&ports, SessionSettings::default(), &app_settings())
            .execute(&refresh_input(&app.refresh_token))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert!(
            refresh(harness.app_sign_in(), &app.refresh_token)
                .await
                .is_ok(),
            "its token was not used up"
        );
    }

    #[test]
    fn the_refresh_token_is_never_shown() {
        let shown = format!("{:?}", refresh_input("a-token"));

        assert!(shown.contains("claude.ai"), "{shown}");
        assert!(!shown.contains("a-token"), "{shown}");
    }
}
