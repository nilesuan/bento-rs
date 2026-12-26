use std::sync::Arc;

use identity_domain::{
    IdentityError, RefreshToken, RefreshTokenRepository, RefreshTokenState, TokenHash,
    jobs::RevocationFlow,
};
use kernel::{AppError, Timestamp};

use crate::{IdentityPorts, revocations::SessionRevocations, sessions::REVOCATION_TTL};

/// How a token that comes back after its first use is known to be used
/// twice, for the log.
pub(crate) const USED_BEFORE: &str = "it had been used before";

/// As [`USED_BEFORE`], of a token that two requests brought at once.
pub(crate) const USED_AT_ONCE: &str = "another request used it at the same moment";

/// The flow in which an app exchanges its code
/// ([`ExchangeAppCode`](crate::ExchangeAppCode)), for the log: a code is
/// kept as the first refresh token of the app's session, and is none to
/// whoever reads the log.
pub(crate) const APP_CODE: &str = "app_code";

/// Logs that a used refresh token came back to `flow`, or the code of an
/// app, and the `reason` it is known to be used. `ended` is what
/// [`revoke_session`](RefreshTokenRepository::revoke_session) answered for
/// its session.
///
/// It logs that once for each session, however many requests bring its used
/// tokens back, at once or later: whoever has one must not decide how much
/// is logged (ADR 0133). So only the call that ended the session logs, and
/// none does for a session that something else ended first, as a sign-out
/// may while its token is refreshed. While the store fails, each call logs:
/// the session may have ended though the answer was lost, and no later call
/// would tell.
///
/// A caller dropped before this, as a request is when its client
/// disconnects, it times out or its instance stops, logs nothing, and once
/// the session has ended, no later call does.
pub(crate) fn log_used_twice(
    flow: &'static str,
    reason: &'static str,
    ended: &Result<bool, AppError>,
) {
    if matches!(ended, Ok(false)) {
        return;
    }
    // The flow and the reason only: never the token, its session or its
    // user.
    if flow == APP_CODE {
        tracing::warn!(
            flow,
            reason,
            "an app's code was used twice, so its session must end: someone may have a copy of it"
        );
    } else {
        tracing::warn!(
            flow,
            reason,
            "a refresh token was used twice, so its session must end: someone may have a copy \
             of it"
        );
    }
}

/// The refresh tokens that clients present, for the flows that only a token
/// that works may start: refreshing its session
/// ([`RefreshSession`](crate::RefreshSession)), signing out of every other
/// ([`SignOutOtherSessions`](crate::SignOutOtherSessions)), and giving an app
/// its next tokens ([`AppSessions`](crate::app_sessions::AppSessions)).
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
        if self.works(&token, now).await? {
            Ok(token)
        } else {
            Err(IdentityError::InvalidRefreshToken.into())
        }
    }

    /// Whether `token`, which a client presented, works at `now`. If it is a
    /// used one that came back, its session has ended by then.
    pub(crate) async fn works(
        &self,
        token: &RefreshToken,
        now: Timestamp,
    ) -> Result<bool, AppError> {
        match token.state(now) {
            RefreshTokenState::Active => return Ok(true),
            RefreshTokenState::Used => {
                self.end_reused(token, now, USED_BEFORE).await?;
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
        Ok(false)
    }

    /// Ends the session of a used token that came back: its refresh tokens,
    /// then its access tokens, or a job that lists them once the list
    /// answers. `reason` says how it is known to be used, for the log
    /// ([`log_used_twice`]).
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
        log_used_twice(self.flow, reason, &ended);
        // Whether or not this call ended it: one that did so at the same
        // moment may be dropped before it lists the access tokens, or queues
        // a job that does.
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
    use identity_domain::{OtherSessions, RevokedTokens, SessionId};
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
            message: "a refresh token was used twice, so its session must end: someone may \
                      have a copy of it"
                .to_owned(),
            fields: [("flow", flow), ("reason", reason)]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .into(),
        }
    }

    /// Presents `token` to `flow`.
    async fn present(accounts: &AccountUseCases, flow: &str, token: &str) -> Result<(), AppError> {
        match flow {
            "refresh" => accounts.refresh_session.execute(token).await.map(drop),
            "sign_out" => accounts.sign_out.execute(token).await,
            "sign_out_others" => accounts.sign_out_other_sessions.execute(token).await,
            other => panic!("no flow takes a refresh token as {other}"),
        }
    }

    /// Presents `token` to `flow`, and returns the code of the refusal.
    async fn refused(accounts: &AccountUseCases, flow: &str, token: &str) -> &'static str {
        let refused = present(accounts, flow, token).await;
        refused.expect_err("a token that does not work").code()
    }

    #[tokio::test]
    async fn a_token_used_twice_is_logged_once_with_the_flow_and_the_reason_alone() {
        for flow in ["refresh", "sign_out", "sign_out_others"] {
            let harness = Harness::new();
            let traced = TracedWarnings::start();
            let stolen = harness.sign_up("ada@example.com").await;
            let refresh = &harness.accounts.refresh_session;
            let legitimate = refresh.execute(&stolen.refresh_token).await.unwrap();
            assert_eq!(traced.events(), [], "each token was used once");

            for session in [&stolen, &stolen, &legitimate] {
                let presented = present(&harness.accounts, flow, &session.refresh_token).await;
                let refused = presented.err().map(|err| err.code());
                // Signing out succeeds with any token, and again.
                let expected = (flow != "sign_out").then_some("identity.invalid_refresh_token");
                assert_eq!(refused, expected, "{flow}");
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

    /// The harness's account flows, on a store that is `meanwhile`, and with
    /// `revoked` for the list of revoked tokens.
    fn interrupted(
        harness: &Harness,
        meanwhile: Meanwhile,
        revoked: Arc<dyn RevokedTokens>,
    ) -> AccountUseCases {
        let ports = harness.ports();
        let ports = IdentityPorts {
            refresh_tokens: Arc::new(Interrupted {
                inner: ports.refresh_tokens.clone(),
                meanwhile,
            }),
            revoked_tokens: revoked,
            ..ports
        };
        AccountUseCases::new(&ports, SessionSettings::default(), &harness.limits())
    }

    #[tokio::test]
    async fn of_two_requests_that_use_a_token_at_once_the_log_says_so() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let traced = TracedWarnings::start();

        let accounts = interrupted(&harness, Meanwhile::Uses, harness.ports().revoked_tokens);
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

        let accounts = interrupted(&harness, Meanwhile::Ends, harness.ports().revoked_tokens);
        let code = refused(&accounts, "refresh", &ada.refresh_token).await;

        assert_eq!(code, "identity.invalid_refresh_token");
        assert_eq!(traced.events(), []);
    }

    #[tokio::test]
    async fn a_call_queues_a_job_though_another_ended_the_session_at_the_same_moment() {
        for flow in ["refresh", "sign_out"] {
            let harness = Harness::new();
            let ada = harness.sign_up("ada@example.com").await;

            // The other is dropped once it has ended the session, so it
            // neither lists the access tokens nor queues a job that does.
            let list = harness.refusing_writes();
            let accounts = interrupted(&harness, Meanwhile::Ends, list);
            let failed = present(&accounts, flow, &ada.refresh_token).await;
            assert_eq!(failed.unwrap_err().kind(), ErrorKind::Internal, "{flow}");
            assert!(harness.works(&ada.access_token).await, "not listed yet");

            harness.run_listing_jobs().await;

            assert!(!harness.works(&ada.access_token).await, "{flow}");
        }
    }

    #[tokio::test]
    async fn a_token_used_twice_is_logged_even_when_the_store_loses_its_answer() {
        for flow in ["refresh", "sign_out"] {
            let harness = Harness::new();
            let ada = harness.sign_up("ada@example.com").await;
            let refresh = &harness.accounts.refresh_session;
            refresh.execute(&ada.refresh_token).await.unwrap();
            let traced = TracedWarnings::start();

            let accounts = interrupted(
                &harness,
                Meanwhile::LosesTheAnswer,
                harness.ports().revoked_tokens,
            );
            let lost = present(&accounts, flow, &ada.refresh_token).await;
            assert_eq!(lost.unwrap_err().kind(), ErrorKind::Internal, "{flow}");
            // As the client that got the 500 tries again.
            let again = present(&accounts, flow, &ada.refresh_token).await;
            assert!(again.is_err(), "{flow}");

            assert_eq!(traced.events(), [logged(flow, USED_BEFORE)]);
        }
    }
}
