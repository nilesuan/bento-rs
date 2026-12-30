use std::sync::Arc;

use async_trait::async_trait;
use identity_contracts::SessionsAndLinks;
use identity_domain::{OneTimeTokenRepository, RevokedTokens, jobs::RevocationFlow};
use kernel::{AppError, Clock, Jobs};
use uuid::Uuid;

use crate::{revocations::SessionRevocations, sessions::REVOCATION_TTL};

/// The identity module's [`SessionsAndLinks`] contract, over the stores that a
/// password reset changes, whoever keeps the accounts (ADR 0186).
///
/// The links and the sessions end in one transaction. Then the access tokens
/// that the sessions issued are listed as revoked, as those of every flow that
/// ends sessions are: while the list refuses, a job lists them once it
/// answers, and this fails all the same, since they still work until then
/// (ADR 0093).
pub struct SessionsAndLinksService {
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    revocations: SessionRevocations,
    clock: Arc<dyn Clock>,
}

impl SessionsAndLinksService {
    pub fn new(
        one_time_tokens: Arc<dyn OneTimeTokenRepository>,
        revoked: Arc<dyn RevokedTokens>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            one_time_tokens,
            revocations: SessionRevocations::on(revoked, jobs, clock.clone()),
            clock,
        }
    }
}

#[async_trait]
impl SessionsAndLinks for SessionsAndLinksService {
    async fn end_all(&self, user_id: Uuid) -> Result<(), AppError> {
        let now = self.clock.now();
        let sessions = self
            .one_time_tokens
            .delete_all_and_end_sessions(user_id, now, now - REVOCATION_TTL)
            .await?;
        self.revocations
            .revoke(RevocationFlow::AddressCorrection, user_id, &sessions)
            .await
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::TokenHash;
    use kernel::ErrorKind;

    use super::*;
    use crate::{
        ResetPasswordInput, Session,
        testing::{Harness, PASSWORD, TracedWarnings, UNLISTED, code_input},
    };

    /// Whether the session still gets a new token.
    async fn refreshes(harness: &Harness, session: &Session) -> bool {
        let refresh = &harness.accounts.refresh_session;
        refresh.execute(&session.refresh_token).await.is_ok()
    }

    /// The code of the refusal that whoever brings this link to reset a
    /// password gets.
    async fn refusal_of_a_reset(harness: &Harness, token: &str) -> &'static str {
        let input = ResetPasswordInput {
            token: token.to_owned(),
            password: Uuid::now_v7().to_string(),
        };
        let refused = harness.accounts.reset_password.execute(input).await;
        refused.expect_err("no new password").code()
    }

    #[tokio::test]
    async fn every_session_and_link_of_before_ends_and_the_password_still_signs_in() {
        let harness = Harness::new();
        let first = harness.sign_up("ada@example.com").await;
        let second = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let app = harness.connected("ada@example.com").await;
        let code = harness.connect("ada@example.com").await;
        harness.ask_for_a_reset("ada@example.com").await;
        let bob = harness.sign_up("bob@example.com").await;
        let link = |kind, to| harness.mailer.last_link(kind, to).expect("a link");
        let confirm = link("verify-email", "ada@example.com");
        let reset = link("reset-password", "ada@example.com");
        assert_eq!(harness.apps_of(first.user_id).await.len(), 2);

        let ending = harness.sessions_and_links();
        ending.end_all(first.user_id).await.unwrap();

        for session in [&first, &second] {
            assert!(!harness.works(&session.access_token).await);
            assert!(!refreshes(&harness, session).await);
        }
        assert!(!harness.opens(&app.access_token).await, "an app's session");
        assert_eq!(
            harness.refusal_of(&app.refresh_token).await,
            "identity.invalid_grant"
        );
        let exchange = &harness.app_sign_in().exchange_app_code;
        let refused = exchange.execute(&code_input(&code)).await.unwrap_err();
        assert_eq!(
            refused.code(),
            "identity.invalid_grant",
            "one that was to begin"
        );
        assert!(harness.apps_of(first.user_id).await.is_empty());
        let refused = harness.accounts.verify_email.execute(&confirm).await;
        assert_eq!(refused.unwrap_err().code(), "identity.invalid_link");
        assert_eq!(
            refusal_of_a_reset(&harness, &reset).await,
            "identity.invalid_link"
        );

        let again = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        assert!(harness.works(&again.access_token).await);
        assert!(refreshes(&harness, &again).await);
        assert!(harness.works(&bob.access_token).await, "nobody else's end");
        assert!(refreshes(&harness, &bob).await);
        let confirm = link("verify-email", "bob@example.com");
        harness
            .accounts
            .verify_email
            .execute(&confirm)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn while_the_list_refuses_a_job_lists_the_sessions_and_the_rest_has_ended() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        harness.ask_for_a_reset("ada@example.com").await;
        let reset = harness
            .mailer
            .last_link("reset-password", "ada@example.com");
        let traced = TracedWarnings::start();

        let refusing = harness.sessions_and_links_on(harness.refusing_writes());
        let failed = refusing.end_all(ada.user_id).await.unwrap_err();

        assert_eq!(failed.kind(), ErrorKind::Internal);
        assert_eq!(
            refusal_of_a_reset(&harness, &reset.expect("a link")).await,
            "identity.invalid_link"
        );
        let token = TokenHash::of(&ada.refresh_token);
        let token = harness.ports().refresh_tokens.find(&token).await.unwrap();
        assert!(token.expect("her token").revoked_at().is_some());
        let queued = harness.revocations_to_list();
        let [job] = &queued[..] else {
            panic!("one job: {queued:?}");
        };
        assert_eq!(job.flow, "address_correction");
        assert_eq!(job.principal, ada.user_id);
        assert_eq!(job.sessions, [harness.session_of(&ada.access_token)]);
        let logged = traced.saying(UNLISTED);
        assert_eq!(logged.len(), 1, "{:?}", traced.events());
        assert_eq!(logged[0].fields["flow"], "address_correction");
        assert!(harness.works(&ada.access_token).await, "until it is listed");
        harness.run_listing_jobs().await;
        assert!(!harness.works(&ada.access_token).await);
    }

    /// As when the operator whose command failed runs it again.
    #[tokio::test]
    async fn doing_it_again_lists_the_sessions_that_ended_before() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let refusing = harness.sessions_and_links_on(harness.refusing_writes());
        refusing.end_all(ada.user_id).await.unwrap_err();
        assert!(harness.works(&ada.access_token).await);

        let ending = harness.sessions_and_links();
        ending.end_all(ada.user_id).await.unwrap();

        assert!(!harness.works(&ada.access_token).await);
    }
}
