use identity_domain::{OneTimeToken, OneTimeTokenRepository, SecretToken, TokenPurpose};
use kernel::{AppError, Clock};
use uuid::Uuid;

/// Stores a new one-time token for an email link and returns its secret,
/// which only the email will carry.
pub(crate) async fn issue_link_token(
    tokens: &dyn OneTimeTokenRepository,
    clock: &dyn Clock,
    user_id: Uuid,
    purpose: TokenPurpose,
) -> Result<SecretToken, AppError> {
    let secret = SecretToken::generate();
    tokens
        .insert(&OneTimeToken::issue(
            secret.hash(),
            user_id,
            purpose,
            clock.now(),
        ))
        .await?;
    Ok(secret)
}
