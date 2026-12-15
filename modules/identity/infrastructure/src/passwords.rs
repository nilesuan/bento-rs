use std::{num::NonZeroUsize, sync::Arc, thread};

use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{self, PasswordHasher as _, PasswordVerifier as _},
};
use async_trait::async_trait;
use identity_domain::{Password, PasswordHash, PasswordHasher, SecretToken};
use kernel::AppError;
use tokio::sync::Semaphore;

/// The most hashes and checks that run at once in an instance, fewer on
/// fewer cores. Each takes 19 MiB with the recommended settings, so four
/// take 76 MiB. An instance with more cores and memory may raise it.
pub const MAX_HASHES_AT_ONCE: usize = 4;

/// [`PasswordHasher`] with Argon2id. Each hash costs tens of milliseconds
/// of CPU and 19 MiB of memory on purpose, so it runs on tokio's blocking
/// thread pool instead of holding up other requests, and only
/// [`MAX_HASHES_AT_ONCE`] run at once: the others wait their turn. The pool
/// runs up to 512 threads, so without that bound a burst of sign-ins could
/// take gigabytes.
///
/// Verifying reads the settings stored in the hash itself, so hashes made
/// with older settings keep working after the settings change.
#[derive(Clone)]
pub struct Argon2PasswordHasher {
    params: Params,
    /// The hash of a random password, for
    /// [`verify_decoy`](PasswordHasher::verify_decoy).
    decoy: String,
    /// A permit for each hash that may run at once, shared by every clone.
    permits: Arc<Semaphore>,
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
        let cores = thread::available_parallelism().map_or(1, NonZeroUsize::get);
        Self {
            params,
            decoy,
            permits: Arc::new(Semaphore::new(cores.min(MAX_HASHES_AT_ONCE))),
        }
    }

    /// Runs `work` on the blocking pool once a permit is free. The permit
    /// goes with it, so that a hash still counts until it ends, even after
    /// its request has.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(Argon2<'static>) -> Result<T, AppError> + Send + 'static,
    ) -> Result<T, AppError> {
        let permit = Arc::clone(&self.permits)
            .acquire_owned()
            .await
            .map_err(AppError::internal)?;
        let params = self.params.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work(argon2(&params))
        })
        .await
        .map_err(AppError::internal)?
    }

    async fn check(&self, password: &str, hash: &str) -> Result<bool, AppError> {
        let password = password.to_owned();
        let hash = hash.to_owned();
        self.run(
            move |argon2| match argon2.verify_password(password.as_bytes(), hash.as_str()) {
                Ok(()) => Ok(true),
                Err(password_hash::Error::PasswordInvalid) => Ok(false),
                Err(err) => Err(AppError::internal(err)),
            },
        )
        .await
    }
}

fn argon2(params: &Params) -> Argon2<'static> {
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params.clone())
}

#[async_trait]
impl PasswordHasher for Argon2PasswordHasher {
    async fn hash(&self, password: &Password) -> Result<PasswordHash, AppError> {
        let password = password.expose().to_owned();
        self.run(move |argon2| {
            argon2
                .hash_password(password.as_bytes())
                .map(|hash| PasswordHash::from_phc(hash.to_string()))
                .map_err(AppError::internal)
        })
        .await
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
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn a_hash_waits_while_every_permit_is_taken() {
        let hasher = Argon2PasswordHasher::insecure_fast();
        let password = Password::parse("correct horse battery staple").unwrap();
        let all = u32::try_from(hasher.permits.available_permits()).unwrap();
        let taken = Arc::clone(&hasher.permits)
            .acquire_many_owned(all)
            .await
            .unwrap();

        let hash = hasher.hash(&password);
        tokio::pin!(hash);
        let waited = tokio::time::timeout(Duration::from_millis(200), &mut hash).await;
        drop(taken);

        assert!(waited.is_err(), "no hash starts without a permit");
        assert!(hash.await.is_ok());
        assert_eq!(
            hasher.permits.available_permits(),
            usize::try_from(all).unwrap(),
            "the permit comes back"
        );
    }

    #[test]
    fn at_most_four_hashes_run_at_once() {
        let permits = Argon2PasswordHasher::insecure_fast()
            .permits
            .available_permits();

        assert!((1..=MAX_HASHES_AT_ONCE).contains(&permits), "{permits}");
    }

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
