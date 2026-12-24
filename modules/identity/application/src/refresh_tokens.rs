use std::sync::Arc;

use identity_domain::{
    IdentityError, RefreshToken, RefreshTokenRepository, RefreshTokenState, TokenHash,
    jobs::RevocationFlow,
};
use kernel::{AppError, Timestamp};

use crate::{IdentityPorts, revocations::SessionRevocations, sessions::REVOCATION_TTL};

/// The refresh tokens that clients present, for the flows that only a token
/// that works may start: refreshing its session
/// ([`RefreshSession`](crate::RefreshSession)), and signing out of every
/// other ([`SignOutOtherSessions`](crate::SignOutOtherSessions)).
#[derive(Clone)]
pub(crate) struct PresentedTokens {
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    revocations: SessionRevocations,
    /// The flow they are presented to, for the log.
    flow: &'static str,
}

impl PresentedTokens {
    pub(crate) fn new(ports: &IdentityPorts, flow: &'static str) -> Self {
        Self {
            refresh_tokens: ports.refresh_tokens.clone(),
            revocations: SessionRevocations::new(ports),
            flow,
        }
    }

    /// The token, if it works at `now`, or
    /// `identity.invalid_refresh_token`: once its session has ended, if it
    /// is a used one that came back.
    pub(crate) async fn active(
        &self,
        refresh_token: &str,
        now: Timestamp,
    ) -> Result<RefreshToken, AppError> {
        let hash = TokenHash::of(refresh_token);
        let Some(token) = self.refresh_tokens.find(&hash).await? else {
            return Err(IdentityError::InvalidRefreshToken.into());
        };
        match token.state(now) {
            RefreshTokenState::Active => return Ok(token),
            RefreshTokenState::Used => {
                self.end_reused(&token, now, "it had been used before")
                    .await?;
            }
            // Revoked lately: its access tokens may still work, and listing
            // them may have failed. Listing them again costs one command.
            // Whatever ended the session queued a job if it could not list
            // them, so this queues none.
            RefreshTokenState::Revoked
                if token
                    .revoked_at()
                    .is_some_and(|at| now - at < REVOCATION_TTL) =>
            {
                self.revocations.list_again(&[token.session_id()]).await?;
            }
            RefreshTokenState::Expired | RefreshTokenState::Revoked => {}
        }
        Err(IdentityError::InvalidRefreshToken.into())
    }

    /// Ends the session of a used token that came back: its refresh tokens,
    /// then its access tokens, or a job that lists them once the list
    /// answers. `reason` says how it was found to be used, for the log.
    ///
    /// It logs that once for each session, however many requests bring its
    /// used tokens back, at once or later: whoever has one must not decide
    /// how much is logged (ADR 0133). Nor does it log a token whose session
    /// something else ended first, as a sign-out may while it is refreshed.
    /// It does when the store fails: the session may have ended all the
    /// same, and no later call would tell.
    pub(crate) async fn end_reused(
        &self,
        token: &RefreshToken,
        now: Timestamp,
        reason: &'static str,
    ) -> Result<(), AppError> {
        let ended = self
            .refresh_tokens
            .revoke_session(token.session_id(), now)
            .await;
        if !matches!(ended, Ok(false)) {
            // The flow and the reason only: never the token, its session or
            // its user.
            tracing::warn!(
                flow = self.flow,
                reason,
                "a refresh token was used twice, so its session ends: someone may have a copy \
                 of it"
            );
        }
        ended?;
        self.revocations
            .revoke(
                RevocationFlow::RefreshTokenReuse,
                token.user_id(),
                &[token.session_id()],
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use identity_domain::{OtherSessions, SessionId};
    use kernel::ErrorKind;
    use uuid::Uuid;

    use super::*;
    use crate::{
        AccountUseCases, SessionSettings,
        testing::{Harness, Logged, TracedWarnings},
    };

    /// What the log says of a token that was used twice, for `flow` and
    /// `reason`, and all that it says.
    fn logged(flow: &str, reason: &str) -> Logged {
        Logged {
            level: tracing::Level::WARN,
            message: "a refresh token was used twice, so its session ends: someone may have a \
                      copy of it"
                .to_owned(),
            fields: [("flow", flow), ("reason", reason)]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .into(),
        }
    }

    /// Presents `token` to `flow`, and returns the code of the refusal.
    async fn refused(accounts: &AccountUseCases, flow: &str, token: &str) -> &'static str {
        let refused = if flow == "refresh" {
            accounts.refresh_session.execute(token).await.map(drop)
        } else {
            accounts.sign_out_other_sessions.execute(token).await
        };
        refused.expect_err("a token that does not work").code()
    }

    #[tokio::test]
    async fn a_token_used_twice_is_logged_once_with_the_flow_and_the_reason_alone() {
        for flow in ["refresh", "sign_out_others"] {
            let harness = Harness::new();
            let traced = TracedWarnings::start();
            let stolen = harness.sign_up("ada@example.com").await;
            let refresh = &harness.accounts.refresh_session;
            let legitimate = refresh.execute(&stolen.refresh_token).await.unwrap();
            assert_eq!(traced.events(), [], "each token was used once");

            for session in [&stolen, &stolen, &legitimate] {
                let code = refused(&harness.accounts, flow, &session.refresh_token).await;
                assert_eq!(code, "identity.invalid_refresh_token");
            }

            let events = traced.events();
            assert_eq!(events, [logged(flow, "it had been used before")]);
            let session = harness.session_of(&stolen.access_token);
            for secret in [
                stolen.refresh_token,
                legitimate.refresh_token,
                stolen.user_id.to_string(),
                session.to_string(),
                "ada@example.com".to_owned(),
            ] {
                assert!(!events[0].text().contains(&secret), "{events:?}");
            }
        }
    }

    /// What another request does with a token's session as soon as a flow
    /// has found the token, or the store does to the flow.
    #[derive(Clone, Copy)]
    enum Meanwhile {
        /// Refreshes it.
        Uses,
        /// Signs out of it.
        Ends,
        /// Nothing, but the answer is lost once the flow has ended it.
        LosesTheAnswer,
    }

    struct Interrupted {
        inner: Arc<dyn RefreshTokenRepository>,
        meanwhile: Meanwhile,
    }

    #[async_trait]
    impl RefreshTokenRepository for Interrupted {
        async fn insert(&self, token: &RefreshToken) -> Result<(), AppError> {
            self.inner.insert(token).await
        }

        async fn find(&self, hash: &TokenHash) -> Result<Option<RefreshToken>, AppError> {
            let found = self.inner.find(hash).await?;
            if let Some(token) = &found {
                let at = token.issued_at();
                match self.meanwhile {
                    Meanwhile::Uses => assert!(self.inner.mark_used(hash, at).await?),
                    Meanwhile::Ends => {
                        assert!(self.inner.revoke_session(token.session_id(), at).await?);
                    }
                    Meanwhile::LosesTheAnswer => {}
                }
            }
            Ok(found)
        }

        async fn mark_used(&self, hash: &TokenHash, at: Timestamp) -> Result<bool, AppError> {
            self.inner.mark_used(hash, at).await
        }

        async fn revoke_session(
            &self,
            session_id: SessionId,
            at: Timestamp,
        ) -> Result<bool, AppError> {
            let ended = self.inner.revoke_session(session_id, at).await?;
            match self.meanwhile {
                Meanwhile::LosesTheAnswer => Err(AppError::internal("the answer was lost")),
                Meanwhile::Uses | Meanwhile::Ends => Ok(ended),
            }
        }

        async fn revoke_others(
            &self,
            user_id: Uuid,
            keep: SessionId,
            at: Timestamp,
            issued_since: Timestamp,
        ) -> Result<Option<OtherSessions>, AppError> {
            let others = self.inner.revoke_others(user_id, keep, at, issued_since);
            others.await
        }

        async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError> {
            self.inner.delete_all(user_id).await
        }

        async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
            self.inner.delete_expired(before, limit).await
        }
    }

    /// The harness's account flows, on a store that is `meanwhile`.
    fn interrupted(harness: &Harness, meanwhile: Meanwhile) -> AccountUseCases {
        let ports = harness.ports();
        let ports = IdentityPorts {
            refresh_tokens: Arc::new(Interrupted {
                inner: ports.refresh_tokens.clone(),
                meanwhile,
            }),
            ..ports
        };
        AccountUseCases::new(&ports, SessionSettings::default(), &harness.limits())
    }

    #[tokio::test]
    async fn of_two_requests_that_use_a_token_at_once_the_log_says_so() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let traced = TracedWarnings::start();

        let accounts = interrupted(&harness, Meanwhile::Uses);
        let code = refused(&accounts, "refresh", &ada.refresh_token).await;

        assert_eq!(code, "identity.invalid_refresh_token");
        assert_eq!(
            traced.events(),
            [logged(
                "refresh",
                "another request used it at the same moment"
            )]
        );
    }

    #[tokio::test]
    async fn a_token_whose_session_ends_as_it_is_refreshed_was_not_used_twice() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let traced = TracedWarnings::start();

        let accounts = interrupted(&harness, Meanwhile::Ends);
        let code = refused(&accounts, "refresh", &ada.refresh_token).await;

        assert_eq!(code, "identity.invalid_refresh_token");
        assert_eq!(traced.events(), []);
    }

    #[tokio::test]
    async fn a_token_used_twice_is_logged_even_when_the_store_loses_its_answer() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let refresh = &harness.accounts.refresh_session;
        refresh.execute(&ada.refresh_token).await.unwrap();
        let traced = TracedWarnings::start();

        let accounts = interrupted(&harness, Meanwhile::LosesTheAnswer);
        let lost = accounts.refresh_session.execute(&ada.refresh_token).await;
        assert_eq!(lost.unwrap_err().kind(), ErrorKind::Internal);
        // As the client that got the 500 tries again.
        refused(&accounts, "refresh", &ada.refresh_token).await;

        assert_eq!(
            traced.events(),
            [logged("refresh", "it had been used before")]
        );
    }
}
