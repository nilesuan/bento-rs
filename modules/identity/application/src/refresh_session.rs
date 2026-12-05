use std::sync::Arc;

use chrono::{DateTime, Utc};
use identity_domain::{
    CredentialRepository, IdentityError, RefreshTokenRepository, RefreshTokenState, RevokedTokens,
    SessionId, TokenHash,
};
use kernel::{AppError, Clock};

use crate::{IdentityPorts, Session, SessionSettings, sessions::SessionIssuer};

/// Exchanges a refresh token for a new access token and a new refresh
/// token.
///
/// Each refresh token works once. If a used one comes back, someone has a
/// copy of it: the whole session is revoked, the thief's tokens and the
/// user's alike, access tokens included, and the user has to sign in
/// again.
#[derive(Clone)]
pub struct RefreshSession {
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    credentials: Arc<dyn CredentialRepository>,
    revoked: Arc<dyn RevokedTokens>,
    clock: Arc<dyn Clock>,
    settings: SessionSettings,
    sessions: SessionIssuer,
}

impl RefreshSession {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            refresh_tokens: ports.refresh_tokens.clone(),
            credentials: ports.credentials.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
            settings,
            sessions: SessionIssuer::new(ports, settings),
        }
    }

    /// Ends a session whose refresh token came back. Its access tokens
    /// first: if that fails, nothing has changed, and the token is still
    /// seen as used the next time it comes back.
    async fn end(&self, session: SessionId, now: DateTime<Utc>) -> Result<(), AppError> {
        self.revoked
            .revoke_sessions(&[session], self.settings.revocation_ttl())
            .await?;
        self.refresh_tokens.revoke_session(session, now).await
    }

    pub async fn execute(&self, refresh_token: &str) -> Result<Session, AppError> {
        let hash = TokenHash::of(refresh_token);
        let now = self.clock.now();
        let Some(token) = self.refresh_tokens.find(&hash).await? else {
            return Err(IdentityError::InvalidRefreshToken.into());
        };

        match token.state(now) {
            RefreshTokenState::Active => {}
            RefreshTokenState::Used => {
                self.end(token.session_id(), now).await?;
                return Err(IdentityError::InvalidRefreshToken.into());
            }
            RefreshTokenState::Expired | RefreshTokenState::Revoked => {
                return Err(IdentityError::InvalidRefreshToken.into());
            }
        }
        // Two requests with the same token: only one may win. The loser is
        // treated as a reuse.
        if !self.refresh_tokens.mark_used(&hash, now).await? {
            self.end(token.session_id(), now).await?;
            return Err(IdentityError::InvalidRefreshToken.into());
        }

        let email_verified = self
            .credentials
            .find(token.user_id())
            .await?
            .is_some_and(|credential| credential.is_email_verified());
        self.sessions
            .issue(token.user_id(), token.session_id(), email_verified)
            .await
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use crate::testing::Harness;

    #[tokio::test]
    async fn rotates_the_refresh_token() {
        let harness = Harness::new();
        let first = harness.sign_up("ada@example.com").await;

        let second = harness
            .accounts
            .refresh_session
            .execute(&first.refresh_token)
            .await
            .unwrap();
        let third = harness
            .accounts
            .refresh_session
            .execute(&second.refresh_token)
            .await
            .unwrap();

        assert_eq!(third.user_id, first.user_id);
        assert_ne!(second.refresh_token, first.refresh_token);
        assert_ne!(third.refresh_token, second.refresh_token);
    }

    #[tokio::test]
    async fn reusing_a_refresh_token_revokes_the_session() {
        let harness = Harness::new();
        let stolen = harness.sign_up("ada@example.com").await.refresh_token;
        let refresh = &harness.accounts.refresh_session;
        let legitimate = refresh.execute(&stolen).await.unwrap();

        let reuse = refresh.execute(&stolen).await.unwrap_err();
        let after = refresh
            .execute(&legitimate.refresh_token)
            .await
            .unwrap_err();

        assert_eq!(reuse.code(), "identity.invalid_refresh_token");
        assert_eq!(after.code(), "identity.invalid_refresh_token");
        assert!(
            !harness.works(&legitimate.access_token).await,
            "its access tokens stop too"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_redemption_leaves_no_active_successor() {
        let harness = Harness::new();
        let token = harness.sign_up("ada@example.com").await.refresh_token;
        let gate = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let redeem = || {
            let (refresh, token, gate) = (
                harness.accounts.refresh_session.clone(),
                token.clone(),
                gate.clone(),
            );
            tokio::spawn(async move {
                gate.wait().await;
                refresh.execute(&token).await
            })
        };
        let (a, b) = tokio::join!(redeem(), redeem());
        let results = [a.unwrap(), b.unwrap()];
        assert!(results.iter().any(Result::is_err));
        for session in results.into_iter().flatten() {
            assert!(
                harness
                    .accounts
                    .refresh_session
                    .execute(&session.refresh_token)
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn an_expired_or_unknown_refresh_token_is_refused() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let later = harness.accounts_at(TimeDelta::days(31));

        let expired = later
            .refresh_session
            .execute(&session.refresh_token)
            .await
            .unwrap_err();
        let unknown = harness
            .accounts
            .refresh_session
            .execute("made up")
            .await
            .unwrap_err();

        assert_eq!(expired.code(), "identity.invalid_refresh_token");
        assert_eq!(unknown.code(), "identity.invalid_refresh_token");
    }
}
