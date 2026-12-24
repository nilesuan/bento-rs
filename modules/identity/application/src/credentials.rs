use identity_domain::{Credential, CredentialRepository, PasswordHash, PasswordHasher};
use kernel::AppError;
use uuid::Uuid;

/// The user's credential as it is stored now, if `password`, which matched
/// `checked` before the caller issued a session, still opens it. `None`
/// once a password reset has set another password, or the user has been
/// erased: a reset revokes the sessions that it finds, which may not include
/// the caller's, so the caller must end it.
///
/// Another hash may be of the same password, where another sign-in has
/// replaced `checked` by one made with other settings
/// ([`PasswordHasher::needs_rehash`]). That ends no session, so the password
/// decides, not the hash. It costs one more check, in that race only.
pub(crate) async fn find_if_still_opened_by(
    password: &str,
    checked: &PasswordHash,
    user_id: Uuid,
    credentials: &dyn CredentialRepository,
    passwords: &dyn PasswordHasher,
) -> Result<Option<Credential>, AppError> {
    let Some(stored) = credentials.find(user_id).await? else {
        return Ok(None);
    };
    let opens = stored.password_hash() == checked
        || passwords.verify(password, stored.password_hash()).await?;
    Ok(opens.then_some(stored))
}
