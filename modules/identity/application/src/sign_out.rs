use std::sync::Arc;

use identity_domain::{RefreshTokenRepository, RevokedTokens, TokenHash};
use kernel::{AppError, Clock};

use crate::{IdentityPorts, SessionSettings};

/// Ends the session a refresh token belongs to: its refresh tokens, and
/// its access tokens, which stop working at once (ADR 0026). Unknown tokens
/// are ignored, so signing out twice is fine.
#[derive(Clone)]
pub struct SignOut {
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    revoked: Arc<dyn RevokedTokens>,
    clock: Arc<dyn Clock>,
    settings: SessionSettings,
}

impl SignOut {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            refresh_tokens: ports.refresh_tokens.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
            settings,
        }
    }

    pub async fn execute(&self, refresh_token: &str) -> Result<(), AppError> {
        if let Some(token) = self
            .refresh_tokens
            .find(&TokenHash::of(refresh_token))
            .await?
        {
            // The access tokens first: if that fails, nothing has changed,
            // and signing out again does it all.
            self.revoked
                .revoke_sessions(&[token.session_id()], self.settings.revocation_ttl())
                .await?;
            self.refresh_tokens
                .revoke_session(token.session_id(), self.clock.now())
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::{Harness, PASSWORD};

    #[tokio::test]
    async fn signing_out_ends_the_session_and_can_be_repeated() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let refreshed = harness
            .accounts
            .refresh_session
            .execute(&session.refresh_token)
            .await
            .unwrap();
        let elsewhere = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();

        // Any token of the session ends all of it.
        harness
            .accounts
            .sign_out
            .execute(&session.refresh_token)
            .await
            .unwrap();
        harness.accounts.sign_out.execute("made up").await.unwrap();

        let err = harness
            .accounts
            .refresh_session
            .execute(&refreshed.refresh_token)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "identity.invalid_refresh_token");
        // Its access tokens stop at once, not when they expire.
        assert!(!harness.works(&session.access_token).await);
        assert!(!harness.works(&refreshed.access_token).await);
        assert!(
            harness.works(&elsewhere.access_token).await,
            "another session goes on"
        );
    }

    #[tokio::test]
    async fn signing_out_while_the_list_cannot_answer_changes_nothing() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;

        let failed = harness
            .with_revocations_unreachable()
            .accounts()
            .unwrap()
            .sign_out
            .execute(&session.refresh_token)
            .await;

        assert!(failed.is_err(), "the client is told to try again");
        harness
            .accounts
            .refresh_session
            .execute(&session.refresh_token)
            .await
            .expect("the session was left as it was");
    }
}
