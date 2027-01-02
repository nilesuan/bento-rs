use std::{num::NonZeroUsize, sync::Arc, thread};

use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{self, PasswordHasher as _, PasswordVerifier as _, phc},
};
use async_trait::async_trait;
use identity_domain::{
    KnownWords, NewPassword, Password, PasswordHash, PasswordHasher, SecretToken,
};
use kernel::AppError;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The most hashes and checks that run at once in an instance, fewer on
/// fewer cores. Each takes 19 MiB with the recommended settings, so four
/// take 76 MiB. An instance with more cores and memory may raise it. Judging
/// whether a new password is easy to guess takes turns with them.
pub const MAX_HASHES_AT_ONCE: usize = 4;

/// [`PasswordHasher`] with Argon2id. Each hash costs tens of milliseconds
/// of CPU and 19 MiB of memory on purpose, so it runs on tokio's blocking
/// thread pool instead of holding up other requests, and only
/// [`MAX_HASHES_AT_ONCE`] run at once: the others wait their turn. The pool
/// runs up to 512 threads, so without that bound a burst of sign-ins could
/// take gigabytes.
///
/// Verifying reads the settings stored in the hash itself, so hashes made
/// with older settings keep working after the settings change. Signing in
/// then replaces them, one user at a time
/// ([`needs_rehash`](PasswordHasher::needs_rehash)).
#[derive(Clone)]
pub struct Argon2PasswordHasher {
    params: Params,
    /// The hash of a random password, made with these settings: for
    /// [`verify_decoy`](PasswordHasher::verify_decoy), and for
    /// [`needs_rehash`](PasswordHasher::needs_rehash) to compare with.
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

    /// Runs `work` on the blocking pool once a permit is free.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(Argon2<'static>) -> Result<T, AppError> + Send + 'static,
    ) -> Result<T, AppError> {
        let permit = Arc::clone(&self.permits)
            .acquire_owned()
            .await
            .map_err(AppError::internal)?;
        self.run_with(permit, work).await
    }

    /// Runs `work` on the blocking pool. `permit` goes with it, so that a
    /// hash still counts until it ends, even after its request has.
    async fn run_with<T: Send + 'static>(
        &self,
        permit: OwnedSemaphorePermit,
        work: impl FnOnce(Argon2<'static>) -> Result<T, AppError> + Send + 'static,
    ) -> Result<T, AppError> {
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

/// The work of a hash, for [`Argon2PasswordHasher::run`].
fn hashing(
    password: &Password,
) -> impl FnOnce(Argon2<'static>) -> Result<PasswordHash, AppError> + Send + 'static {
    let password = password.expose().to_owned();
    move |argon2| {
        argon2
            .hash_password(password.as_bytes())
            .map(|hash| PasswordHash::from_phc(hash.to_string()))
            .map_err(AppError::internal)
    }
}

/// What `hash` says it was made with: the algorithm, its version and every
/// parameter, the length of the output included. `None` for a string that
/// is no Argon2 hash.
fn settings_of(hash: &str) -> Option<impl PartialEq> {
    let hash = phc::PasswordHash::new(hash).ok()?;
    let params = Params::try_from(&hash).ok()?;
    Some((hash.algorithm, hash.version, params))
}

#[async_trait]
impl PasswordHasher for Argon2PasswordHasher {
    async fn judge(&self, new: NewPassword, known: KnownWords) -> Result<Password, AppError> {
        self.run(move |_| Ok(new.judge(&known)?)).await
    }

    async fn hash(&self, password: &Password) -> Result<PasswordHash, AppError> {
        self.run(hashing(password)).await
    }

    async fn verify(&self, password: &str, hash: &PasswordHash) -> Result<bool, AppError> {
        self.check(password, hash.as_str()).await
    }

    fn needs_rehash(&self, hash: &PasswordHash) -> bool {
        settings_of(hash.as_str()) != settings_of(&self.decoy)
    }

    async fn try_hash(&self, password: &Password) -> Result<Option<PasswordHash>, AppError> {
        // None is free while others wait either: each goes to the first of
        // them as it is given back.
        let Ok(permit) = Arc::clone(&self.permits).try_acquire_owned() else {
            return Ok(None);
        };
        self.run_with(permit, hashing(password)).await.map(Some)
    }

    async fn verify_decoy(&self, password: &str) -> Result<(), AppError> {
        self.check(password, &self.decoy).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use uuid::Uuid;

    use super::*;

    /// Another one each time. It is of no constant: CodeQL takes one that
    /// is hashed for a secret in the code.
    fn a_password() -> Password {
        Password::already_set(&Uuid::now_v7().to_string())
    }

    #[tokio::test]
    async fn a_hash_waits_while_every_permit_is_taken() {
        let hasher = Argon2PasswordHasher::insecure_fast();
        let password = a_password();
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

    /// Judging one can take some milliseconds, which would hold up every
    /// other request of the thread.
    #[tokio::test]
    async fn a_new_password_is_judged_in_turn_with_the_hashes() {
        let hasher = Argon2PasswordHasher::insecure_fast();
        let judge = |typed: &str| {
            let new = NewPassword::parse(typed).unwrap();
            hasher.judge(new, KnownWords::default().with(["bento"]))
        };
        let strong = Uuid::now_v7().to_string();
        let taken = Arc::clone(&hasher.permits)
            .acquire_many_owned(u32::try_from(hasher.permits.available_permits()).unwrap())
            .await
            .unwrap();

        let judged = judge(&strong);
        tokio::pin!(judged);
        let waited = tokio::time::timeout(Duration::from_millis(200), &mut judged).await;
        drop(taken);

        assert!(waited.is_err(), "none is judged without a permit");
        assert!(judged.await.unwrap() == Password::already_set(&strong));
        let refused = judge(&"bento".repeat(3)).await.unwrap_err();
        assert_eq!(refused.code(), "identity.weak_password");
    }

    #[tokio::test]
    async fn a_hash_that_must_not_wait_is_made_only_with_a_permit_free_at_once() {
        let hasher = Argon2PasswordHasher::insecure_fast();
        let password = a_password();
        let all = hasher.permits.available_permits();
        let taken = Arc::clone(&hasher.permits)
            .acquire_many_owned(u32::try_from(all).unwrap())
            .await
            .unwrap();

        let refused = tokio::time::timeout(Duration::from_secs(5), hasher.try_hash(&password));
        assert_eq!(refused.await.expect("it waits for none").unwrap(), None);
        drop(taken);

        let hash = hasher.try_hash(&password).await.unwrap().unwrap();
        assert!(hasher.verify(password.expose(), &hash).await.unwrap());
        assert!(!hasher.needs_rehash(&hash));
        assert_eq!(
            hasher.permits.available_permits(),
            all,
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
        let password = a_password();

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
        let password = a_password();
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

    #[tokio::test]
    async fn a_hash_needs_another_once_the_settings_change_up_or_down() {
        let password = a_password();
        let recommended = Argon2PasswordHasher::recommended();
        let fast = Argon2PasswordHasher::insecure_fast();
        let recommended_hash = recommended.hash(&password).await.unwrap();
        let fast_hash = fast.hash(&password).await.unwrap();

        assert!(!recommended.needs_rehash(&recommended_hash));
        assert!(recommended.needs_rehash(&fast_hash), "up");
        assert!(!fast.needs_rehash(&fast_hash));
        assert!(fast.needs_rehash(&recommended_hash), "down");
        assert!(
            !Argon2PasswordHasher::recommended().needs_rehash(&recommended_hash),
            "another instance with the same settings"
        );
    }

    #[test]
    fn a_hash_needs_another_when_any_one_setting_differs() {
        let hashed = |algorithm, version, params: Result<Params, argon2::Error>| {
            let argon2 = Argon2::new(algorithm, version, params.unwrap());
            PasswordHash::from_phc(argon2.hash_password(b"any password").unwrap().to_string())
        };
        let (argon2id, v13) = (Algorithm::Argon2id, Version::V0x13);
        let hasher = Argon2PasswordHasher::with_params(Params::new(16, 1, 1, None).unwrap());
        assert!(!hasher.needs_rehash(&hashed(argon2id, v13, Params::new(16, 1, 1, None))));
        assert!(
            !hasher.needs_rehash(&hashed(argon2id, v13, Params::new(16, 1, 1, Some(32)))),
            "the length that `None` stands for"
        );

        for (setting, hash) in [
            ("memory", hashed(argon2id, v13, Params::new(24, 1, 1, None))),
            ("passes", hashed(argon2id, v13, Params::new(16, 2, 1, None))),
            ("lanes", hashed(argon2id, v13, Params::new(16, 1, 2, None))),
            (
                "output length",
                hashed(argon2id, v13, Params::new(16, 1, 1, Some(24))),
            ),
            (
                "algorithm",
                hashed(Algorithm::Argon2i, v13, Params::new(16, 1, 1, None)),
            ),
            (
                "version",
                hashed(argon2id, Version::V0x10, Params::new(16, 1, 1, None)),
            ),
            (
                "another algorithm's",
                PasswordHash::from_phc("$scrypt$ln=17,r=8,p=1$c2FsdHNhbHQ$aGFzaGhhc2g"),
            ),
            ("no hash at all", PasswordHash::from_phc("argon2id")),
        ] {
            assert!(hasher.needs_rehash(&hash), "{setting}");
        }
    }
}
