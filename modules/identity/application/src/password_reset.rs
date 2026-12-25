use std::{fmt, sync::Arc};

use identity_domain::{
    AttemptFlow, IdentityError, IdentityMailer, OneTimeTokenRepository, Password, PasswordHasher,
    TokenHash, TokenPurpose, UserAccounts, jobs::RevocationFlow,
};
use kernel::{Actor, AppError, Clock};

use crate::{
    AttemptLimits, IdentityPorts,
    attempts::{Attempts, Target},
    links::issue_link_token,
    revocations::SessionRevocations,
    sessions::REVOCATION_TTL,
};

/// Emails a link to reset the password to `email`, if a user has that
/// address. Succeeds either way, so that nobody can find out which
/// addresses have accounts.
///
/// Attempts are counted first, from the caller's address and at the email,
/// known or not, and those past the limits get `identity.too_many_attempts`
/// and send nothing: nobody can have the service fill an inbox.
#[derive(Clone)]
pub struct RequestPasswordReset {
    accounts: Arc<dyn UserAccounts>,
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    mailer: Arc<dyn IdentityMailer>,
    clock: Arc<dyn Clock>,
    attempts: Attempts,
}

impl RequestPasswordReset {
    pub fn new(ports: &IdentityPorts, limits: &AttemptLimits) -> Self {
        Self {
            accounts: ports.accounts.clone(),
            one_time_tokens: ports.one_time_tokens.clone(),
            mailer: ports.mailer.clone(),
            clock: ports.clock.clone(),
            attempts: Attempts::new(ports.attempts.clone(), ports.clock.clone(), limits),
        }
    }

    /// `actor` is whoever is calling, signed in or not: only its address
    /// counts.
    // authorization: asking for a password reset, identity's flow that proves
    // who the caller is by a link to their address, which no policy governs
    // (ADR 0033).
    pub async fn execute(&self, actor: &Actor, email: &str) -> Result<(), AppError> {
        self.attempts
            .count(AttemptFlow::PasswordReset, actor, Target::Email(email))
            .await?;
        let Some(account) = self.accounts.find_by_email(email).await? else {
            return Ok(());
        };
        let token = issue_link_token(
            &*self.one_time_tokens,
            &*self.clock,
            account.id,
            TokenPurpose::ResetPassword,
        )
        .await?;
        self.mailer.send_password_reset(&account, &token).await
    }
}

/// Input of [`ResetPassword`].
#[derive(Clone)]
pub struct ResetPasswordInput {
    /// The token from the reset link.
    pub token: String,
    pub password: String,
}

/// Written by hand so that the token and password never reach the logs.
impl fmt::Debug for ResetPasswordInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResetPasswordInput")
            .field("token", &"<redacted>")
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Sets a new password with the token from a reset link, then signs the
/// user out everywhere, access tokens included, and deletes their other
/// reset links. The link proves that the user reads their email, so it
/// confirms the address too.
///
/// A user who has no password yet, because sign-up failed half way, gets
/// one: this is how such accounts are repaired.
///
/// A link works once. It is spent in the store before the new password is
/// hashed, so of the requests that bring one link at once only the first
/// hashes it, at 19 MiB and tens of milliseconds; the rest are refused.
/// Because the link is spent before the hash, and in the store that every
/// instance shares, a request that stops partway cannot free the link for
/// another: one link starts at most one hash anywhere. A reset that fails
/// after the link is spent needs a fresh link.
///
/// The password is written only while the link is still kept, in the
/// transaction that ends the sessions and returns them to be listed.
/// Otherwise the reset writes nothing, and answers `identity.invalid_link`,
/// as one that brings a spent link does: where another reset of the user,
/// with another of their links, completed while it hashed, since the
/// first to complete deletes the others' links and sets the password; and
/// where the user's erasure deleted their links while it hashed, so that
/// the erasure leaves no password behind (ADR 0042). A reset that only the
/// account's deletion overlaps, with no pass of the erasure, saves its
/// password, which the erasure's pass then deletes.
#[derive(Clone)]
pub struct ResetPassword {
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    revocations: SessionRevocations,
    passwords: Arc<dyn PasswordHasher>,
    clock: Arc<dyn Clock>,
}

impl ResetPassword {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            one_time_tokens: ports.one_time_tokens.clone(),
            revocations: SessionRevocations::new(ports),
            passwords: ports.passwords.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(&self, input: ResetPasswordInput) -> Result<(), AppError> {
        let password = Password::parse(&input.password)?;
        let hash = TokenHash::of(&input.token);
        let now = self.clock.now();
        // Spend the link in the store first, before the expensive hash, so
        // that a client who drops the request once the hash starts cannot
        // free the link to start another: one link runs at most one hash,
        // across every instance.
        let user_id = self
            .one_time_tokens
            .claim_for_reset(&hash, now)
            .await?
            .ok_or(IdentityError::InvalidLink)?;
        let password_hash = self.passwords.hash(&password).await?;
        // The password, the links and the refresh tokens change in one
        // transaction, and only while the link is still kept: another reset
        // of the user that completed during the hash, or an erasure that
        // deleted their links, leaves nothing to write. It returns the
        // sessions that issued an access token that may still work, under
        // any setting, revoked before or not, so no other transaction comes
        // between the change and their listing. If listing them fails, a
        // job lists them once the list answers (ADR 0093), and the next
        // reset lists them again.
        let sessions = self
            .one_time_tokens
            .complete_reset(&hash, user_id, password_hash, now, now - REVOCATION_TTL)
            .await?
            .ok_or(IdentityError::InvalidLink)?;
        self.revocations
            .revoke(RevocationFlow::PasswordReset, user_id, &sessions)
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{LazyLock, Mutex};

    use async_trait::async_trait;
    use identity_domain::{
        OtherSessions, PasswordHash, RefreshToken, RefreshTokenRepository, SessionId,
        jobs::RevocationToList,
    };
    use kernel::{ErrorKind, TimeDelta, Timestamp};
    use uuid::Uuid;

    use super::*;
    use crate::{
        FlowLimits, MAX_ACCESS_TOKEN_TTL, RefreshSession, Session, SessionSettings, SignInInput,
        testing::{
            ADDRESS, Harness, MovingClock, NotedRevocations, PASSWORD, TracedWarnings, UNLISTED,
            limit,
        },
    };

    /// The password that the resets set: drawn once, as a test first reads
    /// it, the same for every test after, and 36 characters long, within
    /// the 12 to 128 that a password takes.
    static NEW_PASSWORD: LazyLock<String> = LazyLock::new(|| Uuid::now_v7().to_string());

    /// A hasher whose work always fails, to show what a reset does when the
    /// password cannot be hashed.
    struct FailingHasher;

    #[async_trait]
    impl PasswordHasher for FailingHasher {
        async fn hash(&self, _: &Password) -> Result<PasswordHash, AppError> {
            Err(AppError::internal("hashing failed"))
        }

        async fn verify(&self, _: &str, _: &PasswordHash) -> Result<bool, AppError> {
            unreachable!("a reset only hashes")
        }

        fn needs_rehash(&self, _: &PasswordHash) -> bool {
            unreachable!("a reset only hashes")
        }

        async fn try_hash(&self, _: &Password) -> Result<Option<PasswordHash>, AppError> {
            unreachable!("a reset waits for its hash")
        }

        async fn verify_decoy(&self, _: &str) -> Result<(), AppError> {
            unreachable!("a reset only hashes")
        }
    }

    /// A hash that takes two minutes on the reset's clock, as a reset may
    /// on an instance whose requests may run that long. Meanwhile the
    /// session of `refresh_token` refreshes, on the same clock, as a client
    /// may while the reset runs. The test reads the times and the job, not
    /// the hash, so it hashes nothing; a reset only hashes, so it checks no
    /// password.
    struct RefreshedWhileHashing {
        clock: Arc<MovingClock>,
        refresh: RefreshSession,
        refresh_token: String,
        refreshed: Mutex<Option<Session>>,
    }

    #[async_trait]
    impl PasswordHasher for RefreshedWhileHashing {
        async fn hash(&self, _: &Password) -> Result<PasswordHash, AppError> {
            self.clock.advance(TimeDelta::minutes(2));
            let refreshed = self.refresh.execute(&self.refresh_token).await?;
            *self.refreshed.lock().unwrap() = Some(refreshed);
            Ok(PasswordHash::from_phc("$argon2id$new"))
        }

        async fn verify(&self, _: &str, _: &PasswordHash) -> Result<bool, AppError> {
            unreachable!("a reset only hashes")
        }

        fn needs_rehash(&self, _: &PasswordHash) -> bool {
            unreachable!("a reset only hashes")
        }

        async fn try_hash(&self, _: &Password) -> Result<Option<PasswordHash>, AppError> {
            unreachable!("a reset waits for its hash")
        }

        async fn verify_decoy(&self, _: &str) -> Result<(), AppError> {
            unreachable!("a reset only hashes")
        }
    }

    /// A hash during which another reset of the same user, with another of
    /// their links, runs from start to end, as one that a request brings to
    /// another instance at the same time may.
    struct ResetAgainWhileHashing {
        inner: Arc<dyn PasswordHasher>,
        reset: ResetPassword,
        input: ResetPasswordInput,
    }

    #[async_trait]
    impl PasswordHasher for ResetAgainWhileHashing {
        async fn hash(&self, password: &Password) -> Result<PasswordHash, AppError> {
            self.reset.execute(self.input.clone()).await?;
            self.inner.hash(password).await
        }

        async fn verify(&self, _: &str, _: &PasswordHash) -> Result<bool, AppError> {
            unreachable!("a reset only hashes")
        }

        fn needs_rehash(&self, _: &PasswordHash) -> bool {
            unreachable!("a reset only hashes")
        }

        async fn try_hash(&self, _: &Password) -> Result<Option<PasswordHash>, AppError> {
            unreachable!("a reset waits for its hash")
        }

        async fn verify_decoy(&self, _: &str) -> Result<(), AppError> {
            unreachable!("a reset only hashes")
        }
    }

    /// A store of refresh tokens that answers no call, as one whose pool
    /// times out, or whose database fails over, just after a reset changed
    /// the password.
    struct RefreshTokensDown;

    fn down() -> AppError {
        AppError::internal("pool timed out while waiting for an open connection")
    }

    #[async_trait]
    impl RefreshTokenRepository for RefreshTokensDown {
        async fn insert(&self, _: &RefreshToken) -> Result<(), AppError> {
            Err(down())
        }

        async fn find(&self, _: &TokenHash) -> Result<Option<RefreshToken>, AppError> {
            Err(down())
        }

        async fn mark_used(&self, _: &TokenHash, _: Timestamp) -> Result<bool, AppError> {
            Err(down())
        }

        async fn revoke_session(&self, _: SessionId, _: Timestamp) -> Result<bool, AppError> {
            Err(down())
        }

        async fn revoke_others(
            &self,
            _: Uuid,
            _: SessionId,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<Option<OtherSessions>, AppError> {
            Err(down())
        }

        async fn delete_all(&self, _: Uuid) -> Result<(), AppError> {
            Err(down())
        }

        async fn delete_expired(&self, _: Timestamp, _: u32) -> Result<u64, AppError> {
            Err(down())
        }
    }

    fn input(token: &str, password: &str) -> ResetPasswordInput {
        ResetPasswordInput {
            token: token.to_owned(),
            password: password.to_owned(),
        }
    }

    /// Asks for a reset link for `email`, and returns its token.
    async fn reset_link(harness: &Harness, email: &str) -> String {
        harness
            .accounts
            .request_password_reset
            .execute(&Actor::anonymous(), email)
            .await
            .unwrap();
        harness
            .mailer
            .last_link("reset-password", email)
            .expect("a reset link")
    }

    #[tokio::test]
    async fn past_its_limit_an_inbox_gets_no_more_links() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let limits = AttemptLimits {
            password_reset: FlowLimits {
                per_account: limit(2),
                per_address: limit(3),
            },
            ..harness.limits()
        };
        let accounts = harness.accounts_limited(&limits);
        let ask = |actor: Actor, email: &'static str| {
            let reset = accounts.request_password_reset.clone();
            async move { reset.execute(&actor, email).await }
        };

        for _ in 0..2 {
            ask(Actor::anonymous(), "ada@example.com").await.unwrap();
        }
        let refused = ask(Actor::anonymous(), " Ada@Example.com")
            .await
            .unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::TooManyRequests);
        assert_eq!(refused.code(), "identity.too_many_attempts");
        assert_eq!(harness.mailer.count("reset-password"), 2);
        for _ in 0..2 {
            ask(Actor::anonymous(), "nobody@example.com").await.unwrap();
        }
        assert_eq!(
            ask(Actor::anonymous(), "nobody@example.com")
                .await
                .unwrap_err()
                .code(),
            refused.code(),
            "an address without an account is refused alike"
        );

        let from = || Actor::anonymous().with_source_ip(ADDRESS);
        for email in ["bob@example.com", "eve@example.com", "max@example.com"] {
            ask(from(), email).await.unwrap();
        }
        assert_eq!(
            ask(from(), "kim@example.com").await.unwrap_err().code(),
            "identity.too_many_attempts",
            "nor can one address ask for links to many inboxes"
        );
    }

    #[tokio::test]
    async fn no_link_is_sent_while_attempts_cannot_be_counted() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;

        let err = harness
            .with_attempts_unreachable()
            .accounts()
            .unwrap()
            .request_password_reset
            .execute(&Actor::anonymous(), "ada@example.com")
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(harness.mailer.count("reset-password"), 0);
    }

    #[tokio::test]
    async fn resets_the_password_and_signs_out_everywhere() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        harness
            .accounts
            .request_password_reset
            .execute(&Actor::anonymous(), "ada@example.com")
            .await
            .unwrap();
        let token = harness
            .mailer
            .last_link("reset-password", "ada@example.com")
            .unwrap();

        harness
            .accounts
            .reset_password
            .execute(input(&token, &NEW_PASSWORD))
            .await
            .unwrap();

        assert!(harness.sign_in("ada@example.com", PASSWORD).await.is_err());
        assert!(
            !harness.works(&session.access_token).await,
            "the old session's access tokens stop"
        );
        let signed_in = harness
            .sign_in("ada@example.com", &NEW_PASSWORD)
            .await
            .unwrap();
        assert!(signed_in.email_verified, "the link proved the address");
        assert!(harness.works(&signed_in.access_token).await);
        let old_session = harness
            .accounts
            .refresh_session
            .execute(&session.refresh_token)
            .await
            .unwrap_err();
        assert_eq!(old_session.code(), "identity.invalid_refresh_token");
        let reused = harness
            .accounts
            .reset_password
            .execute(input(&token, &NEW_PASSWORD))
            .await
            .unwrap_err();
        assert_eq!(reused.code(), "identity.invalid_link");
    }

    #[tokio::test]
    async fn a_reset_lists_the_sessions_that_the_transaction_which_wrote_the_password_returns() {
        let harness = Harness::new();
        let first = harness.sign_up("ada@example.com").await;
        let second = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let token = reset_link(&harness, "ada@example.com").await;
        // From the change on, no other transaction answers: a reset that
        // asked for the sessions in one would fail there, with the password
        // changed and every access token still working.
        let reset = ResetPassword::new(&IdentityPorts {
            refresh_tokens: Arc::new(RefreshTokensDown),
            ..harness.ports()
        });

        reset.execute(input(&token, &NEW_PASSWORD)).await.unwrap();

        assert!(!harness.works(&first.access_token).await, "listed");
        assert!(!harness.works(&second.access_token).await, "listed");
        assert_eq!(harness.revocations_to_list(), [], "at once, with no job");
        assert!(
            harness
                .sign_in("ada@example.com", &NEW_PASSWORD)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn a_reset_lists_every_session_that_issued_a_token_in_the_last_61_minutes() {
        let harness = Harness::new();
        let now = harness.sign_up("ada@example.com").await;
        let sign_in_ago = |ago: TimeDelta| {
            let accounts = harness.accounts_at(-ago);
            async move {
                accounts
                    .sign_in
                    .execute(
                        &Actor::anonymous(),
                        SignInInput {
                            email: "ada@example.com".to_owned(),
                            password: PASSWORD.to_owned(),
                        },
                    )
                    .await
                    .unwrap()
            }
        };
        // An access token lives an hour at most: one issued 61 minutes ago
        // may still work on an instance whose clock is a minute behind.
        let last = sign_in_ago(REVOCATION_TTL).await;
        let before = sign_in_ago(REVOCATION_TTL + TimeDelta::seconds(1)).await;
        let token = reset_link(&harness, "ada@example.com").await;
        let listed = Arc::new(NotedRevocations::new(harness.ports().revoked_tokens));
        let reset = ResetPassword::new(&IdentityPorts {
            revoked_tokens: listed.clone(),
            ..harness.ports()
        });

        reset.execute(input(&token, &NEW_PASSWORD)).await.unwrap();

        let mut sessions: Vec<Uuid> = listed
            .sessions()
            .into_iter()
            .flat_map(|(sessions, _)| sessions)
            .map(|session| session.as_uuid())
            .collect();
        sessions.sort();
        let mut expected = vec![
            harness.session_of(&now.access_token),
            harness.session_of(&last.access_token),
        ];
        expected.sort();
        assert_eq!(
            sessions, expected,
            "the sessions of the last 61 minutes, and not the one a second earlier"
        );
        let old_session = harness
            .accounts
            .refresh_session
            .execute(&before.refresh_token)
            .await
            .unwrap_err();
        assert_eq!(
            old_session.code(),
            "identity.invalid_refresh_token",
            "every session ends, listed or not"
        );
    }

    #[tokio::test]
    async fn a_reset_while_the_list_refuses_queues_a_job_that_lists_every_session_once_it_answers()
    {
        let harness = Harness::new();
        let first = harness.sign_up("ada@example.com").await;
        let second = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        harness
            .accounts
            .request_password_reset
            .execute(&Actor::anonymous(), "ada@example.com")
            .await
            .unwrap();
        let token = harness
            .mailer
            .last_link("reset-password", "ada@example.com")
            .unwrap();
        let refusing = harness.with_revocations_refused();
        let traced = TracedWarnings::start();

        let refused = refusing
            .accounts()
            .unwrap()
            .reset_password
            .execute(input(&token, &NEW_PASSWORD))
            .await
            .unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::Internal, "a 500, as before");
        assert!(harness.works(&first.access_token).await, "not listed yet");
        assert!(harness.works(&second.access_token).await, "not listed yet");
        let queued = harness.revocations_to_list();
        let [
            RevocationToList {
                flow,
                principal,
                sessions,
                until,
            },
        ] = &queued[..]
        else {
            panic!("one job: {queued:?}");
        };
        assert_eq!(flow, "password_reset");
        assert_eq!(*principal, first.user_id);
        let mut sessions = sessions.clone();
        sessions.sort();
        let mut ended = vec![
            harness.session_of(&first.access_token),
            harness.session_of(&second.access_token),
        ];
        ended.sort();
        assert_eq!(sessions, ended, "every session of hers");
        assert_eq!(*until, harness.now() + REVOCATION_TTL);
        let logged = traced.saying(UNLISTED);
        let [event] = &logged[..] else {
            panic!("one event: {:?}", traced.events());
        };
        assert_eq!(event.fields["flow"], "password_reset");
        for secret in [
            token.as_str(),
            NEW_PASSWORD.as_str(),
            &first.access_token,
            "ada@example.com",
        ] {
            assert!(!event.text().contains(secret), "{event:?}");
        }

        harness.run_listing_jobs().await;

        assert!(!harness.works(&first.access_token).await);
        assert!(!harness.works(&second.access_token).await);
        assert!(
            harness
                .sign_in("ada@example.com", &NEW_PASSWORD)
                .await
                .is_ok(),
            "her new password stands"
        );
    }

    #[tokio::test]
    async fn a_reset_that_runs_long_queues_a_job_that_outlives_a_token_refreshed_meanwhile() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        harness
            .accounts
            .request_password_reset
            .execute(&Actor::anonymous(), "ada@example.com")
            .await
            .unwrap();
        let link = harness
            .mailer
            .last_link("reset-password", "ada@example.com")
            .unwrap();
        // The reset's clock, which its hash moves on, while her session
        // refreshes, with access tokens that live an hour.
        let ports = harness.ports();
        let clock = Arc::new(MovingClock::at(harness.now()));
        let hashing = Arc::new(RefreshedWhileHashing {
            clock: clock.clone(),
            refresh: RefreshSession::new(
                &IdentityPorts {
                    clock: clock.clone(),
                    ..ports.clone()
                },
                SessionSettings {
                    access_token_ttl: MAX_ACCESS_TOKEN_TTL,
                    ..SessionSettings::default()
                },
            ),
            refresh_token: ada.refresh_token.clone(),
            refreshed: Mutex::default(),
        });
        let reset = ResetPassword::new(&IdentityPorts {
            passwords: hashing.clone(),
            revoked_tokens: harness.refusing_writes(),
            clock: clock.clone(),
            ..ports.clone()
        });

        let refused = reset
            .execute(input(&link, &NEW_PASSWORD))
            .await
            .unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::Internal);
        let refreshed = hashing
            .refreshed
            .lock()
            .unwrap()
            .take()
            .expect("refreshed while the reset ran");
        let queued = harness.revocations_to_list();
        let [job] = &queued[..] else {
            panic!("one job: {queued:?}");
        };
        assert_eq!(job.sessions, [harness.session_of(&refreshed.access_token)]);
        let refused_at = harness.now() + TimeDelta::minutes(2);
        assert_eq!(
            job.until,
            refused_at + REVOCATION_TTL,
            "a revocation's time from when the list refused it, not from when the reset began"
        );
        let expires = ports
            .access_tokens
            .read(&refreshed.access_token)
            .expect("a token the server signed")
            .expires_at;
        assert!(
            job.until >= expires + TimeDelta::minutes(1),
            "the job lists the session until the token refreshed meanwhile has expired, with a \
             minute for clocks: until {}, the token expires at {expires}",
            job.until
        );
    }

    #[tokio::test]
    async fn requests_that_bring_one_link_at_once_hash_one_password() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        harness
            .accounts
            .request_password_reset
            .execute(&Actor::anonymous(), "ada@example.com")
            .await
            .unwrap();
        let token = harness
            .mailer
            .last_link("reset-password", "ada@example.com")
            .unwrap();
        let reset = &harness.accounts.reset_password;
        let hashed = harness.password_work();

        // Both bring the same link: the first to claim it spends it and
        // hashes, the other finds it spent and is refused before hashing.
        let (first, second) = tokio::join!(
            reset.execute(input(&token, &NEW_PASSWORD)),
            reset.execute(input(&token, &NEW_PASSWORD)),
        );

        first.unwrap();
        assert_eq!(second.unwrap_err().code(), "identity.invalid_link");
        assert_eq!(harness.password_work() - hashed, 1, "one hash, not two");
        assert!(
            harness
                .sign_in("ada@example.com", &NEW_PASSWORD)
                .await
                .is_ok()
        );
        let after = reset
            .execute(input(&token, &NEW_PASSWORD))
            .await
            .unwrap_err();
        assert_eq!(after.code(), "identity.invalid_link", "used up");
    }

    #[tokio::test]
    async fn of_two_resets_in_flight_the_later_to_complete_is_refused_and_sets_nothing() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let first = reset_link(&harness, "ada@example.com").await;
        let second = reset_link(&harness, "ada@example.com").await;
        // Built from the run's random links: no hard-coded password.
        let (first_password, second_password) = (
            format!("new password for {first}"),
            format!("new password for {second}"),
        );
        let ports = harness.ports();
        let reset = ResetPassword::new(&IdentityPorts {
            passwords: Arc::new(ResetAgainWhileHashing {
                inner: ports.passwords.clone(),
                reset: harness.accounts.reset_password.clone(),
                input: input(&second, &second_password),
            }),
            ..ports.clone()
        });

        // The first link is claimed, then, while its password is hashed, a
        // reset with the second runs to its end.
        let refused = reset
            .execute(input(&first, &first_password))
            .await
            .unwrap_err();

        assert_eq!(
            refused.code(),
            "identity.invalid_link",
            "the other reset completed first"
        );
        assert!(
            harness
                .sign_in("ada@example.com", &second_password)
                .await
                .is_ok(),
            "the password of the reset that completed first stands"
        );
        assert!(
            harness
                .sign_in("ada@example.com", &first_password)
                .await
                .is_err()
        );
        assert!(
            !harness.works(&ada.access_token).await,
            "the reset that completed ended her sessions"
        );
    }

    #[tokio::test]
    async fn a_reset_whose_hash_fails_still_spends_the_link() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        harness
            .accounts
            .request_password_reset
            .execute(&Actor::anonymous(), "ada@example.com")
            .await
            .unwrap();
        let token = harness
            .mailer
            .last_link("reset-password", "ada@example.com")
            .unwrap();
        // A valid password built from the run's random token, so the test
        // adds no hard-coded credential.
        let password = format!("new password for {token}");

        // A reset whose hash fails returns the error, having already spent
        // the link.
        let mut ports = harness.ports();
        ports.passwords = Arc::new(FailingHasher);
        let err = ResetPassword::new(&ports)
            .execute(input(&token, &password))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal);

        // The real use case shares the same store, so it cannot reuse the
        // spent link: a request that stops after the claim cannot free a
        // link to start a second hash. A reset that failed needs a fresh
        // link.
        let after = harness
            .accounts
            .reset_password
            .execute(input(&token, &password))
            .await
            .unwrap_err();
        assert_eq!(after.code(), "identity.invalid_link");
    }

    #[tokio::test]
    async fn unknown_emails_get_no_link_and_no_error() {
        let harness = Harness::new();

        harness
            .accounts
            .request_password_reset
            .execute(&Actor::anonymous(), "nobody@example.com")
            .await
            .unwrap();

        assert_eq!(harness.mailer.count("reset-password"), 0);
    }

    #[tokio::test]
    async fn links_expire_and_only_work_for_their_purpose() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let verify = harness
            .mailer
            .last_link("verify-email", "ada@example.com")
            .unwrap();
        harness
            .accounts
            .request_password_reset
            .execute(&Actor::anonymous(), "ada@example.com")
            .await
            .unwrap();
        let reset = harness
            .mailer
            .last_link("reset-password", "ada@example.com")
            .unwrap();

        let wrong_purpose = harness
            .accounts
            .reset_password
            .execute(input(&verify, &NEW_PASSWORD))
            .await
            .unwrap_err();
        let expired = harness
            .accounts_at(TimeDelta::hours(1))
            .reset_password
            .execute(input(&reset, &NEW_PASSWORD))
            .await
            .unwrap_err();
        let weak = harness
            .accounts
            .reset_password
            .execute(input(&reset, "short"))
            .await
            .unwrap_err();

        assert_eq!(wrong_purpose.code(), "identity.invalid_link");
        assert_eq!(expired.code(), "identity.invalid_link");
        assert_eq!(weak.code(), "identity.weak_password");
    }
}
