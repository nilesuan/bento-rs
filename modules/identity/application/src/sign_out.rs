use std::sync::Arc;

use identity_domain::{RefreshTokenRepository, TokenHash};
use kernel::{AppError, Clock};

use crate::IdentityPorts;

/// Ends the session a refresh token belongs to. Unknown tokens are
/// ignored, so signing out twice is fine.
///
/// Access tokens already issued keep working until they expire (15 minutes
/// by default): requests check their signature, not storage.
#[derive(Clone)]
pub struct SignOut {
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    clock: Arc<dyn Clock>,
}

impl SignOut {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            refresh_tokens: ports.refresh_tokens.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(&self, refresh_token: &str) -> Result<(), AppError> {
        if let Some(token) = self
            .refresh_tokens
            .find(&TokenHash::of(refresh_token))
            .await?
        {
            self.refresh_tokens
                .revoke_session(token.session_id(), self.clock.now())
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn signing_out_ends_the_session_and_can_be_repeated() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let refreshed = harness
            .use_cases
            .refresh_session
            .execute(&session.refresh_token)
            .await
            .unwrap();

        // Any token of the session ends all of it.
        harness
            .use_cases
            .sign_out
            .execute(&session.refresh_token)
            .await
            .unwrap();
        harness.use_cases.sign_out.execute("made up").await.unwrap();

        let err = harness
            .use_cases
            .refresh_session
            .execute(&refreshed.refresh_token)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "identity.invalid_refresh_token");
    }
}
