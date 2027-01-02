use std::fmt;

use identity_domain::{AttemptFlow, SessionId};
use kernel::{Actor, AppError};

use crate::{
    AttemptLimits, IdentityPorts, Session, SessionSettings,
    attempts::{Attempts, Target},
    credentials::PasswordSignIn,
    sessions::SessionIssuer,
};

/// Input of [`SignIn`].
#[derive(Clone)]
pub struct SignInInput {
    pub email: String,
    pub password: String,
}

/// Written by hand so that the password never reaches the logs.
impl fmt::Debug for SignInInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignInInput")
            .field("email", &self.email)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Checks an email and password and starts a new session.
///
/// Every failure is the same `identity.invalid_credentials`, and an unknown
/// email takes as long to reject as a wrong password, so that nobody can
/// find out which emails have accounts. Only the log is told the reason,
/// and never whose sign-in it was.
///
/// Attempts are counted first, from the caller's address and at the email,
/// known or not, and those past the limits get `identity.too_many_attempts`
/// before any password is checked.
///
/// It looks again once the session is stored. Where the password has been
/// replaced by then, an operator has corrected the address (ADR 0186), or the
/// user was deleted, the session ends, and the sign-in fails in the same way.
///
/// A password whose hash was made with other settings than the hasher's of
/// now is hashed again once it has signed the user in, which is the only
/// time it is at hand. So a change of the settings reaches each user as they
/// sign in, and ends no session. It keeps nobody waiting for a turn: a
/// sign-in that finds none free leaves the hash to a later one. Until then a
/// wrong password for that user takes as long as the older settings do, not
/// as long as an unknown email.
#[derive(Clone)]
pub struct SignIn {
    attempts: Attempts,
    passwords: PasswordSignIn,
    sessions: SessionIssuer,
}

impl SignIn {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings, limits: &AttemptLimits) -> Self {
        Self {
            attempts: Attempts::new(ports.attempts.clone(), ports.clock.clone(), limits),
            passwords: PasswordSignIn::new(ports, AttemptFlow::SignIn),
            sessions: SessionIssuer::new(ports, settings),
        }
    }

    /// What counts the attempts to sign in, for the other use case that
    /// counts as one ([`ConnectApp`](crate::ConnectApp)). The two share when
    /// a refusal was last logged, as clones do.
    pub(crate) fn attempts(&self) -> Attempts {
        self.attempts.clone()
    }

    /// `actor` is whoever is calling, signed in or not: only its address
    /// counts.
    // authorization: signing in, identity's flow that proves who the caller
    // is by a password, which no policy governs (ADR 0033).
    pub async fn execute(&self, actor: &Actor, input: SignInInput) -> Result<Session, AppError> {
        self.attempts
            .count(AttemptFlow::SignIn, actor, Target::Email(&input.email))
            .await?;
        // Before the account is found: the session is issued as of then,
        // however long checking the password takes (ADR 0074).
        let now = self.sessions.issue_time().await;
        let (account, credential) = self.passwords.check(&input.email, &input.password).await?;

        let session_id = SessionId::new();
        let session = self
            .sessions
            .issue(
                credential.user_id(),
                session_id,
                credential.is_email_verified(),
                now,
            )
            .await?;
        // A reset or a change of the password that commits while the one
        // above is being checked revokes the sessions it finds, which may not
        // include this one: it is signed in with the password that went. So
        // does an operator's correction of the address.
        let stored = self
            .passwords
            .if_still_opens(&input.password, &account, &credential)
            .await?;
        let Some(stored) = stored else {
            self.sessions.revoke(session_id).await?;
            return Err(self.passwords.replaced());
        };
        self.passwords
            .rehash_if_needed(&input.password, &stored)
            .await;
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use identity_domain::{
        Credential, CredentialRepository, Password, PasswordHash, PasswordHasher,
    };
    use kernel::{Actor, AppError, ErrorKind, TimeDelta, Timestamp};
    use uuid::Uuid;

    use crate::{
        AttemptLimits, FlowLimits, IdentityPorts, MAX_ACCESS_TOKEN_TTL, ResetPasswordInput,
        SessionSettings, SignIn, SignInInput,
        quiet::LOG_EVERY,
        testing::{
            ADDRESS, DeletedWhileUnderWay, FoundThenDeleted, HASH_WITH_OTHER_SETTINGS, Harness,
            InterruptedPasswords, IssuedRefreshTokens, Logged, MovingClock, OTHER_ADDRESS,
            PASSWORD, TracedWarnings, limit,
        },
    };

    /// What the log says of a refused sign-in.
    const REFUSED: &str =
        "a sign-in was refused; refusals for this reason in the next 5s are not logged";

    fn input(email: &str, password: &str) -> SignInInput {
        SignInInput {
            email: email.to_owned(),
            password: password.to_owned(),
        }
    }

    /// The same sign-in as the harness's, on its stores, with `passwords` as
    /// its hasher.
    fn sign_in_with(harness: &Harness, passwords: Arc<dyn PasswordHasher>) -> SignIn {
        SignIn::new(
            &IdentityPorts {
                passwords,
                ..harness.ports()
            },
            SessionSettings::default(),
            &harness.limits(),
        )
    }

    /// Asks for a reset link for Ada, and returns the reset that follows it,
    /// to a password of its own, still to run, with that password.
    async fn reset(harness: &Harness) -> (impl Future<Output = ()> + Send + use<>, String) {
        let email = "ada@example.com";
        harness.ask_for_a_reset(email).await;
        let token = harness.mailer.last_link("reset-password", email).unwrap();
        let password = Uuid::now_v7().to_string();
        let input = ResetPasswordInput {
            token,
            password: password.clone(),
        };
        let reset = harness.accounts.reset_password.clone();
        (async move { reset.execute(input).await.unwrap() }, password)
    }

    /// The reason of each refusal logged so far, and nothing else was.
    fn reasons(traced: &TracedWarnings) -> Vec<String> {
        let events = traced.events();
        assert_eq!(events, traced.saying(REFUSED));
        let reason = |event: &Logged| event.fields["reason"].clone();
        events.iter().map(reason).collect()
    }

    #[tokio::test]
    async fn a_refusal_is_logged_with_its_reason_and_nothing_of_whose_it_was() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let from = Actor::anonymous().with_source_ip(ADDRESS);
        let sign_in = &harness.accounts.sign_in;
        let guess = Uuid::now_v7().to_string();
        let traced = TracedWarnings::start();

        for email in ["ada@example.com", "nobody@example.com"] {
            let refused = sign_in.execute(&from, input(email, &guess)).await;
            assert_eq!(refused.unwrap_err().code(), "identity.invalid_credentials");
        }
        let session = harness.sign_in("ada@example.com", PASSWORD).await;
        assert!(session.is_ok());

        let events = traced.events();
        let logged = |reason: &str| Logged {
            level: tracing::Level::WARN,
            message: REFUSED.to_owned(),
            fields: [("flow", "sign_in"), ("reason", reason)]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .into(),
        };
        assert_eq!(
            events,
            [
                logged("wrong password"),
                logged("no account signs in with this email")
            ]
        );
        let (ada, address) = (ada.to_string(), ADDRESS.to_string());
        for secret in ["example.com", &guess, PASSWORD, &ada, &address] {
            assert!(events.iter().all(|event| !event.text().contains(secret)));
        }
    }

    #[tokio::test]
    async fn a_flood_of_refusals_is_logged_once_in_a_while_for_each_reason() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let clock = Arc::new(MovingClock::at(harness.now()));
        let ports = IdentityPorts {
            clock: clock.clone(),
            ..harness.ports()
        };
        let sign_in = SignIn::new(&ports, SessionSettings::default(), &harness.limits());
        let guess = Uuid::now_v7().to_string();
        // As many clones as transports have one.
        let refuse = async |email| {
            let refused = sign_in
                .clone()
                .execute(&Actor::anonymous(), input(email, &guess))
                .await;
            assert_eq!(refused.unwrap_err().code(), "identity.invalid_credentials");
        };
        let (wrong, unknown) = ("wrong password", "no account signs in with this email");
        let traced = TracedWarnings::start();

        for _ in 0..3 {
            refuse("ada@example.com").await;
        }
        assert_eq!(reasons(&traced), [wrong]);
        for email in ["bob@example.com", "eve@example.com"] {
            refuse(email).await;
        }
        assert_eq!(reasons(&traced), [wrong, unknown], "each reason apart");
        clock.advance(LOG_EVERY);
        for _ in 0..3 {
            refuse("ada@example.com").await;
        }
        assert_eq!(reasons(&traced), [wrong, unknown, wrong]);
    }

    #[tokio::test]
    async fn past_its_limit_an_account_is_refused_before_any_password_is_checked() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let limits = AttemptLimits {
            sign_in: FlowLimits {
                per_account: limit(2),
                per_address: None,
            },
            ..harness.limits()
        };
        let accounts = harness.accounts_limited(&limits);
        let from = |ip| Actor::anonymous().with_source_ip(ip);
        let sign_in = |actor: Actor, email: &'static str, password: &'static str| {
            let sign_in = accounts.sign_in.clone();
            async move { sign_in.execute(&actor, input(email, password)).await }
        };

        for ip in [ADDRESS, OTHER_ADDRESS] {
            let wrong = sign_in(from(ip), "ada@example.com", "a wrong guess").await;
            assert_eq!(wrong.unwrap_err().code(), "identity.invalid_credentials");
        }
        let checked = harness.password_work();
        let refused = sign_in(from(ADDRESS), "ADA@example.com", PASSWORD)
            .await
            .unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::TooManyRequests);
        assert_eq!(refused.code(), "identity.too_many_attempts");
        assert!(refused.retry_after().is_some());
        assert_eq!(harness.password_work(), checked, "no password checked");
        assert!(
            sign_in(Actor::anonymous(), "bob@example.com", PASSWORD)
                .await
                .is_err_and(|err| err.code() == "identity.invalid_credentials"),
            "another account is counted apart"
        );
        for _ in 0..2 {
            let _ = sign_in(Actor::anonymous(), "nobody@example.com", PASSWORD).await;
        }
        let unknown = sign_in(Actor::anonymous(), "nobody@example.com", PASSWORD).await;
        assert_eq!(
            unknown.unwrap_err().code(),
            refused.code(),
            "an email without an account is refused the same way"
        );
    }

    #[tokio::test]
    async fn past_its_limit_an_address_is_refused_whatever_account_it_tries() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let limits = AttemptLimits {
            sign_in: FlowLimits {
                per_address: limit(2),
                per_account: None,
            },
            ..harness.limits()
        };
        let accounts = harness.accounts_limited(&limits);
        let from = Actor::anonymous().with_source_ip(ADDRESS);

        for email in ["bob@example.com", "eve@example.com"] {
            let wrong = accounts
                .sign_in
                .execute(&from, input(email, PASSWORD))
                .await;
            assert_eq!(wrong.unwrap_err().code(), "identity.invalid_credentials");
        }
        let refused = accounts
            .sign_in
            .execute(&from, input("ada@example.com", PASSWORD))
            .await;

        assert_eq!(refused.unwrap_err().code(), "identity.too_many_attempts");
        let elsewhere = Actor::anonymous().with_source_ip(OTHER_ADDRESS);
        assert!(
            accounts
                .sign_in
                .execute(&elsewhere, input("ada@example.com", PASSWORD))
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn signing_in_fails_while_attempts_cannot_be_counted() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let checked = harness.password_work();

        let err = harness
            .with_attempts_unreachable()
            .accounts()
            .unwrap()
            .sign_in
            .execute(&Actor::anonymous(), input("ada@example.com", PASSWORD))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(harness.password_work(), checked);
    }

    /// Signs in at `email`, and once that has found the account, `meanwhile`
    /// happens before it checks the password. The session that it begins must
    /// have ended when it answers, and the answer be a refusal.
    async fn refused_since(
        harness: &Harness,
        email: &str,
        meanwhile: impl Future<Output = ()> + Send + 'static,
    ) {
        let ports = harness.ports();
        let issued = Arc::new(IssuedRefreshTokens::new(ports.refresh_tokens.clone()));
        let sign_in = SignIn::new(
            &IdentityPorts {
                passwords: InterruptedPasswords::at(1, ports.passwords.clone(), meanwhile),
                refresh_tokens: issued.clone(),
                ..ports
            },
            SessionSettings::default(),
            &harness.limits(),
        );
        let traced = TracedWarnings::start();

        let refused = sign_in
            .execute(&Actor::anonymous(), input(email, PASSWORD))
            .await
            .unwrap_err();

        assert_eq!(refused.code(), "identity.invalid_credentials");
        assert_eq!(
            reasons(&traced),
            ["the address or the password was replaced, or the account deleted, meanwhile"]
        );
        assert!(issued.all_revoked().await, "the session was revoked");
    }

    /// A password reset that commits while sign-in checks the old password:
    /// the second read finds the new one.
    #[tokio::test]
    async fn a_password_reset_during_sign_in_ends_the_session_it_began() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let (reset, new_password) = reset(&harness).await;

        refused_since(&harness, "ada@example.com", reset).await;

        let session = harness.sign_in("ada@example.com", &new_password).await;
        assert!(session.is_ok());
    }

    /// An operator corrects the address while somebody signs in at the old
    /// one: the correction ends the sessions that are there by then, and this
    /// one is not.
    #[tokio::test]
    async fn a_corrected_address_during_sign_in_ends_the_session_it_began() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@exmaple.com").await.user_id;
        let correction = harness.correction_of(ada, "ada@example.com");

        refused_since(&harness, "ada@exmaple.com", correction).await;

        let session = harness.sign_in("ada@example.com", PASSWORD).await;
        assert!(session.is_ok(), "the password stays");
    }

    #[tokio::test]
    async fn a_deletion_during_sign_in_ends_the_session_it_began() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let users = harness.users.clone();

        refused_since(
            &harness,
            "ada@example.com",
            async move { users.remove(ada) },
        )
        .await;
    }

    #[tokio::test]
    async fn a_hash_made_with_other_settings_is_replaced_at_sign_in_and_no_session_ends() {
        let harness = Harness::new();
        let before = harness.sign_up("ada@example.com").await;
        let ada = before.user_id;
        harness
            .put_password_hash(ada, HASH_WITH_OTHER_SETTINGS)
            .await;
        let passwords = harness.ports().passwords;

        let guess = Uuid::now_v7().to_string();
        let wrong = harness.sign_in("ada@example.com", &guess).await;
        assert_eq!(wrong.unwrap_err().code(), "identity.invalid_credentials");
        let kept = harness.password_hash(ada).await.unwrap();
        assert_eq!(kept.as_str(), HASH_WITH_OTHER_SETTINGS, "still hers");

        let work = harness.password_work();
        let first = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        assert_eq!(harness.password_work() - work, 2, "one check, one hash");
        let replaced = harness.password_hash(ada).await.unwrap();
        assert_ne!(replaced.as_str(), HASH_WITH_OTHER_SETTINGS);
        assert!(!passwords.needs_rehash(&replaced));

        let work = harness.password_work();
        let second = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        assert_eq!(harness.password_work() - work, 1, "one check, as ever");
        assert_eq!(harness.password_hash(ada).await, Some(replaced));

        for session in [before, first, second] {
            assert!(harness.works(&session.access_token).await);
            let refresh = &harness.accounts.refresh_session;
            assert!(refresh.execute(&session.refresh_token).await.is_ok());
        }
    }

    /// Only new passwords are held to the rules (ADR 0229). This one is too
    /// short, and easy to guess.
    #[tokio::test]
    async fn a_password_that_the_rules_of_now_refuse_signs_in_and_gets_a_new_hash() {
        // Of the password below, with the settings of `HASH_WITH_OTHER_SETTINGS`.
        const HASH: &str = "$argon2id$v=19$m=16,t=1,p=1$zEGCvMHoFJNIWdLx6LqBkg\
             $/UFaddeVzaa9/gtfo1DRxxRfkcNpOULHjINpbQpMs1Y";
        let eleven_characters: String = ('a'..='k').collect();
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        harness.put_password_hash(ada, HASH).await;
        let traced = TracedWarnings::start();

        for _ in 0..2 {
            let signed_in = harness.sign_in("ada@example.com", &eleven_characters).await;
            assert!(harness.works(&signed_in.unwrap().access_token).await);
        }

        let replaced = harness.password_hash(ada).await.unwrap();
        assert!(!harness.ports().passwords.needs_rehash(&replaced));
        assert_eq!(traced.events(), [], "nothing for an operator to look at");
    }

    /// The reset commits once the sign-in has found the hash that it checked
    /// still there, while it makes the new one.
    #[tokio::test]
    async fn a_password_reset_while_a_password_is_hashed_again_is_kept() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        harness
            .put_password_hash(ada, HASH_WITH_OTHER_SETTINGS)
            .await;
        let (reset, new_password) = reset(&harness).await;
        let passwords = InterruptedPasswords::at(2, harness.ports().passwords, reset);

        let late = sign_in_with(&harness, passwords)
            .execute(&Actor::anonymous(), input("ada@example.com", PASSWORD))
            .await
            .unwrap();

        let old = harness.sign_in("ada@example.com", PASSWORD).await;
        assert_eq!(old.unwrap_err().code(), "identity.invalid_credentials");
        assert!(
            harness
                .sign_in("ada@example.com", &new_password)
                .await
                .is_ok()
        );
        assert!(
            !harness.works(&late.access_token).await,
            "the reset ended the session, as it ends one signed in just before it"
        );
        let refreshed = harness
            .accounts
            .refresh_session
            .execute(&late.refresh_token)
            .await;
        assert_eq!(
            refreshed.unwrap_err().code(),
            "identity.invalid_refresh_token"
        );
    }

    /// Two sign-ins at once, with one hash made with other settings: the
    /// other one replaces it while this one checks the password against it.
    #[tokio::test]
    async fn a_sign_in_whose_hash_another_replaced_keeps_its_session() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        harness
            .put_password_hash(ada, HASH_WITH_OTHER_SETTINGS)
            .await;
        let other = harness.accounts.sign_in.clone();
        let passwords = InterruptedPasswords::at(1, harness.ports().passwords, async move {
            let (anyone, input) = (Actor::anonymous(), input("ada@example.com", PASSWORD));
            other.execute(&anyone, input).await.unwrap();
        });

        let session = sign_in_with(&harness, passwords)
            .execute(&Actor::anonymous(), input("ada@example.com", PASSWORD))
            .await
            .unwrap();

        assert_eq!(
            harness.password_work(),
            1 + 2 + 2,
            "the sign-up's hash, the other's check and hash, and this one's two checks"
        );
        assert!(harness.works(&session.access_token).await);
        let refresh = &harness.accounts.refresh_session;
        assert!(refresh.execute(&session.refresh_token).await.is_ok());
    }

    /// A hasher whose every turn others have taken, once it has checked the
    /// password.
    struct EveryTurnTaken(Arc<dyn PasswordHasher>);

    #[async_trait::async_trait]
    impl PasswordHasher for EveryTurnTaken {
        async fn hash(&self, _: &Password) -> Result<PasswordHash, AppError> {
            unreachable!("it would wait its turn")
        }

        async fn verify(&self, password: &str, hash: &PasswordHash) -> Result<bool, AppError> {
            self.0.verify(password, hash).await
        }

        fn needs_rehash(&self, hash: &PasswordHash) -> bool {
            self.0.needs_rehash(hash)
        }

        async fn try_hash(&self, _: &Password) -> Result<Option<PasswordHash>, AppError> {
            Ok(None)
        }

        async fn verify_decoy(&self, password: &str) -> Result<(), AppError> {
            self.0.verify_decoy(password).await
        }
    }

    #[tokio::test]
    async fn a_sign_in_waits_for_no_turn_to_hash_again_and_a_later_one_does_it() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        harness
            .put_password_hash(ada, HASH_WITH_OTHER_SETTINGS)
            .await;
        let busy = Arc::new(EveryTurnTaken(harness.ports().passwords));
        let traced = TracedWarnings::start();

        let session = sign_in_with(&harness, busy)
            .execute(&Actor::anonymous(), input("ada@example.com", PASSWORD))
            .await
            .unwrap();

        assert!(harness.works(&session.access_token).await);
        let kept = harness.password_hash(ada).await.unwrap();
        assert_eq!(kept.as_str(), HASH_WITH_OTHER_SETTINGS);
        assert_eq!(traced.events(), [], "nothing for an operator to look at");

        harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let replaced = harness.password_hash(ada).await.unwrap();
        assert!(!harness.ports().passwords.needs_rehash(&replaced));
    }

    /// Credentials whose hash cannot be replaced, as while the database
    /// refuses the statement. It counts how often it is asked for one.
    struct HashesStay {
        inner: Arc<dyn CredentialRepository>,
        asked: AtomicUsize,
    }

    impl HashesStay {
        /// Signs in with those of `harness`.
        fn sign_in(harness: &Harness) -> (Arc<Self>, SignIn) {
            let ports = harness.ports();
            let credentials = Arc::new(Self {
                inner: ports.credentials.clone(),
                asked: AtomicUsize::new(0),
            });
            let ports = IdentityPorts {
                credentials: credentials.clone(),
                ..ports
            };
            let sign_in = SignIn::new(&ports, SessionSettings::default(), &harness.limits());
            (credentials, sign_in)
        }
    }

    #[async_trait::async_trait]
    impl CredentialRepository for HashesStay {
        async fn find(&self, user_id: Uuid) -> Result<Option<Credential>, AppError> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.inner.find(user_id).await
        }

        async fn verify_email(&self, user_id: Uuid, at: Timestamp) -> Result<(), AppError> {
            self.inner.verify_email(user_id, at).await
        }

        async fn insert(&self, credential: &Credential) -> Result<bool, AppError> {
            self.inner.insert(credential).await
        }

        async fn replace_password_hash(
            &self,
            _: Uuid,
            _: &PasswordHash,
            _: PasswordHash,
            _: Timestamp,
        ) -> Result<bool, AppError> {
            Err(AppError::internal("the row is locked"))
        }

        async fn delete(&self, user_id: Uuid) -> Result<(), AppError> {
            self.inner.delete(user_id).await
        }
    }

    #[tokio::test]
    async fn a_hash_that_cannot_be_replaced_fails_no_sign_in() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        harness
            .put_password_hash(ada, HASH_WITH_OTHER_SETTINGS)
            .await;
        let (_, sign_in) = HashesStay::sign_in(&harness);
        let traced = TracedWarnings::start();

        let session = sign_in
            .execute(&Actor::anonymous(), input("ada@example.com", PASSWORD))
            .await
            .unwrap();

        assert!(harness.works(&session.access_token).await);
        let logged = traced.events();
        let [event] = &logged[..] else {
            panic!("one event: {logged:?}");
        };
        assert_eq!(event.fields["user.id"], ada.to_string());
        assert!(event.fields["error"].contains("the row is locked"));
        for secret in [PASSWORD, "$argon2id$", "ada@example.com"] {
            assert!(!event.text().contains(secret), "{event:?}");
        }
        assert!(
            harness.sign_in("ada@example.com", PASSWORD).await.is_ok(),
            "the hash still works"
        );
    }

    #[tokio::test]
    async fn signs_in_with_the_right_password_in_any_email_case() {
        let harness = Harness::new();
        let signed_up = harness.sign_up("ada@example.com").await;

        let session = harness.sign_in("ADA@example.com", PASSWORD).await.unwrap();

        assert_eq!(session.user_id, signed_up.user_id);
        assert_ne!(session.refresh_token, signed_up.refresh_token);
    }

    #[tokio::test]
    async fn a_wrong_password_and_an_unknown_email_fail_the_same_way() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;

        let wrong = harness
            .sign_in("ada@example.com", "not the password")
            .await
            .unwrap_err();
        let unknown = harness
            .sign_in("bob@example.com", PASSWORD)
            .await
            .unwrap_err();

        assert_eq!(wrong.code(), "identity.invalid_credentials");
        assert_eq!(unknown.code(), wrong.code());
        assert_eq!(unknown.message(), wrong.message());
    }

    /// One question less for an address that nobody has would be a statement
    /// less, which the time of a refusal tells.
    #[tokio::test]
    async fn an_unknown_email_asks_for_a_credential_as_a_known_one_does() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let (credentials, sign_in) = HashesStay::sign_in(&harness);

        let guess = Uuid::now_v7().to_string();
        for email in ["ada@example.com", "bob@example.com"] {
            let input = input(email, &guess);
            let refused = sign_in.execute(&Actor::anonymous(), input).await;
            assert_eq!(refused.unwrap_err().code(), "identity.invalid_credentials");
            let asked = credentials.asked.swap(0, Ordering::SeqCst);
            assert_eq!(asked, 1, "{email}");
        }
    }

    #[tokio::test]
    async fn a_token_signed_in_as_its_user_is_deleted_expires_before_their_entry_however_long_the_sign_in_runs()
     {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        // The instance that deletes her lets a request run 30 seconds, the
        // default. The one she signs in on lets it run ten minutes, and the
        // sign-in takes them, once it has found her account the last time.
        let deletion = Arc::new(DeletedWhileUnderWay::new(
            &harness,
            std::time::Duration::from_secs(30),
            TimeDelta::minutes(10),
        ));
        let ports = harness.ports();
        let sign_in = SignIn::new(
            &IdentityPorts {
                accounts: Arc::new(FoundThenDeleted::at(
                    1,
                    ports.accounts.clone(),
                    deletion.clone(),
                )),
                clock: deletion.clock.clone(),
                ..ports.clone()
            },
            SessionSettings {
                access_token_ttl: MAX_ACCESS_TOKEN_TTL,
                ..SessionSettings::default()
            },
            &harness.limits(),
        );

        let late = sign_in
            .execute(&Actor::anonymous(), input("ada@example.com", PASSWORD))
            .await
            .unwrap();

        assert!(!harness.works(&late.access_token).await, "refused at once");
        let expires = ports
            .access_tokens
            .read(&late.access_token)
            .expect("a token the server signed")
            .expires_at;
        let listed_until = deletion.listed_until(&harness);
        assert!(
            listed_until >= expires + TimeDelta::minutes(1),
            "her entry alone refuses the token until it has expired, with a minute for \
             clocks: listed until {listed_until}, the token expires at {expires}"
        );
    }
}
