use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{self, PasswordHasher as _, PasswordVerifier as _},
};
use async_trait::async_trait;
use identity_domain::{Password, PasswordHash, PasswordHasher, SecretToken};
use kernel::AppError;

/// [`PasswordHasher`] with Argon2id. Each hash costs tens of milliseconds
/// of CPU on purpose, so it runs on tokio's blocking thread pool instead of
/// holding up other requests.
///
/// Verifying reads the settings stored in the hash itself, so hashes made
/// with older settings keep working after the settings change.
#[derive(Clone)]
pub struct Argon2PasswordHasher {
    params: Params,
    /// The hash of a random password, for
    /// [`verify_decoy`](PasswordHasher::verify_decoy).
    decoy: String,
}

impl Argon2PasswordHasher {
    /// The settings OWASP recommends for Argon2id: 19 MiB of memory, two
    /// passes, one lane.
    pub fn recommended() -> Self {
        Self::with_params(Params::DEFAULT)
    }

    /// The cheapest settings Argon2 allows, so tests run fast. The hashes
    /// are worthless: never use this in production.
    pub fn insecure_fast() -> Self {
        Self::with_params(Params::new(8, 1, 1, None).expect("valid Argon2 parameters"))
    }

    fn with_params(params: Params) -> Self {
        let decoy = argon2(&params)
            .hash_password(SecretToken::generate().expose().as_bytes())
            .expect("hashing with valid parameters succeeds")
            .to_string();
        Self { params, decoy }
    }

    async fn check(&self, password: &str, hash: &str) -> Result<bool, AppError> {
        let params = self.params.clone();
        let password = password.to_owned();
        let hash = hash.to_owned();
        tokio::task::spawn_blocking(move || {
            match argon2(&params).verify_password(password.as_bytes(), hash.as_str()) {
                Ok(()) => Ok(true),
                Err(password_hash::Error::PasswordInvalid) => Ok(false),
                Err(err) => Err(AppError::internal(err)),
            }
        })
        .await
        .map_err(AppError::internal)?
    }
}

fn argon2(params: &Params) -> Argon2<'static> {
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params.clone())
}

#[async_trait]
impl PasswordHasher for Argon2PasswordHasher {
    async fn hash(&self, password: &Password) -> Result<PasswordHash, AppError> {
        let params = self.params.clone();
        let password = password.expose().to_owned();
        tokio::task::spawn_blocking(move || {
            argon2(&params)
                .hash_password(password.as_bytes())
                .map(|hash| PasswordHash::from_phc(hash.to_string()))
                .map_err(AppError::internal)
        })
        .await
        .map_err(AppError::internal)?
    }

    async fn verify(&self, password: &str, hash: &PasswordHash) -> Result<bool, AppError> {
        self.check(password, hash.as_str()).await
    }

    async fn verify_decoy(&self, password: &str) -> Result<(), AppError> {
        self.check(password, &self.decoy).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hashes_verify_the_right_password_only() {
        let hasher = Argon2PasswordHasher::insecure_fast();
        let password = Password::parse("correct horse battery staple").unwrap();

        let hash = hasher.hash(&password).await.unwrap();

        assert!(hash.as_str().starts_with("$argon2id$"));
        assert!(hasher.verify(password.expose(), &hash).await.unwrap());
        assert!(
            !hasher
                .verify("wrong horse battery staple", &hash)
                .await
                .unwrap()
        );
        assert_ne!(hasher.hash(&password).await.unwrap(), hash, "salted");
        hasher.verify_decoy(password.expose()).await.unwrap();
    }

    #[tokio::test]
    async fn hashes_made_with_other_settings_still_verify() {
        let password = Password::parse("correct horse battery staple").unwrap();
        let hash = Argon2PasswordHasher::insecure_fast()
            .hash(&password)
            .await
            .unwrap();

        let verified = Argon2PasswordHasher::recommended()
            .verify(password.expose(), &hash)
            .await
            .unwrap();

        assert!(verified);
    }
}
