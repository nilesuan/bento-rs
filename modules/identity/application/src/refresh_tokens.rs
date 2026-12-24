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
}

impl PresentedTokens {
    pub(crate) fn new(ports: &IdentityPorts) -> Self {
        Self {
            refresh_tokens: ports.refresh_tokens.clone(),
            revocations: SessionRevocations::new(ports),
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
            RefreshTokenState::Used => self.end_reused(&token, now).await?,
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
    /// answers.
    pub(crate) async fn end_reused(
        &self,
        token: &RefreshToken,
        now: Timestamp,
    ) -> Result<(), AppError> {
        self.refresh_tokens
            .revoke_session(token.session_id(), now)
            .await?;
        self.revocations
            .revoke(
                RevocationFlow::RefreshTokenReuse,
                token.user_id(),
                &[token.session_id()],
            )
            .await
    }
}
