use std::{fmt, sync::Arc};

use identity_domain::{
    AttemptFlow, Credential, CredentialRepository, IdentityError, IdentityMailer, KnownWords,
    NewPassword, OneTimeTokenRepository, Password, PasswordHasher, SessionId, TokenPurpose,
    UserAccounts,
};
use kernel::{Actor, AppError, Clock};

use crate::{
    AttemptLimits, IdentityPorts, Session, SessionSettings,
    attempts::{Attempts, Target},
    credentials::find_if_still_opened_by,
    links::issue_link,
    sessions::SessionIssuer,
};

/// Input of [`SignUp`].
#[derive(Clone)]
pub struct SignUpInput {
    pub email: String,
    pub name: String,
    pub password: String,
}

/// Written by hand so that the password never reaches the logs.
impl fmt::Debug for SignUpInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignUpInput")
            .field("email", &self.email)
            .field("name", &self.name)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Creates a user (in the users module) with a password, emails them a
/// link to confirm their address, and signs them in.
///
/// An email that is already registered fails with `users.email_taken`,
/// which tells the caller that the address has an account. Most products
/// accept this for sign-up; the limits on attempts bound how fast anyone
/// can ask. If a password reset for the new account lands before sign-up
/// has signed the user in, the reset's password stands, sign-up fails with
/// `identity.account_exists`, and the session it may have begun is revoked.
///
/// A password that is too short or too long fails at once. Other attempts
/// are counted before the password is judged and hashed, which take a
/// processor some time, and those past the limits get
/// `identity.too_many_attempts`.
#[derive(Clone)]
pub struct SignUp {
    accounts: Arc<dyn UserAccounts>,
    credentials: Arc<dyn CredentialRepository>,
    passwords: Arc<dyn PasswordHasher>,
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    mailer: Arc<dyn IdentityMailer>,
    clock: Arc<dyn Clock>,
    service: KnownWords,
    attempts: Attempts,
    sessions: SessionIssuer,
}

impl SignUp {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings, limits: &AttemptLimits) -> Self {
        Self {
            accounts: ports.accounts.clone(),
            credentials: ports.credentials.clone(),
            passwords: ports.passwords.clone(),
            one_time_tokens: ports.one_time_tokens.clone(),
            mailer: ports.mailer.clone(),
            clock: ports.clock.clone(),
            service: ports.service.clone(),
            attempts: Attempts::new(ports.attempts.clone(), ports.clock.clone(), limits),
            sessions: SessionIssuer::new(ports, settings),
        }
    }

    /// Refuses `input` if [`execute`](Self::execute) would for its password,
    /// for a command that makes several accounts at once, such as `bento
    /// seed`: the same password may do for one person and hold another's
    /// name, and the command must not find that out half way.
    pub async fn check_password(&self, input: &SignUpInput) -> Result<(), AppError> {
        let password = NewPassword::parse(&input.password)?;
        self.judge(password, input).await.map(drop)
    }

    /// Refuses a password that is easy to guess, also for somebody who knows
    /// who signs up (ADR 0229).
    async fn judge(
        &self,
        password: NewPassword,
        input: &SignUpInput,
    ) -> Result<Password, AppError> {
        let theirs = [input.email.as_str(), input.name.as_str()];
        let known = self.service.with(theirs);
        self.passwords.judge(password, known).await
    }

    /// `actor` is whoever is calling, signed in or not: only its address
    /// counts.
    // authorization: signing up, identity's flow that gives the caller who
    // they are, which no policy governs (ADR 0033).
    pub async fn execute(&self, actor: &Actor, input: SignUpInput) -> Result<Session, AppError> {
        // Check and hash the password before creating the user, so that a
        // weak password leaves nothing behind.
        let password = NewPassword::parse(&input.password)?;
        self.attempts
            .count(AttemptFlow::SignUp, actor, Target::Email(&input.email))
            .await?;
        let password = self.judge(password, &input).await?;
        let password_hash = self.passwords.hash(&password).await?;

        // There is no transaction across modules. If a step below fails, the
        // user exists without a password; a password reset repairs that. A
        // reset can also land before the insert below, from whoever controls
        // the mailbox: their password stands, and this sign-up fails.
        // The session is issued as of before the account is made, however
        // long the steps below take (ADR 0074).
        let now = self.sessions.issue_time().await;
        let account = self.accounts.register(&input.email, &input.name).await?;
        let inserted = self
            .credentials
            .insert(&Credential::new(
                account.id,
                password_hash.clone(),
                self.clock.now(),
            ))
            .await?;
        if !inserted {
            return Err(IdentityError::AccountExists.into());
        }

        let link = issue_link(
            &*self.accounts,
            &*self.one_time_tokens,
            &*self.clock,
            account.id,
            TokenPurpose::VerifyEmail,
        );
        // Nobody is there any more to send it to where the user was deleted
        // meanwhile.
        if let Some((account, token)) = link.await? {
            self.mailer
                .send_email_verification(&account, &token)
                .await?;
        }

        let session_id = SessionId::new();
        let session = self
            .sessions
            .issue(account.id, session_id, false, now)
            .await?;
        // A password reset that lands after the insert above replaces the
        // password and revokes the sessions it finds, which may not include
        // this one. Only whoever chose the stored password is signed in.
        let stored = find_if_still_opened_by(
            &input.password,
            &password_hash,
            account.id,
            &*self.credentials,
            &*self.passwords,
        )
        .await?;
        if stored.is_none() {
            self.sessions.revoke(session_id).await?;
            return Err(IdentityError::AccountExists.into());
        }
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::{Account, IdentityMailer, Password, PasswordHash, SecretToken, Weakness};
    use kernel::{ErrorKind, TimeDelta};

    use super::*;
    use crate::{
        FlowLimits, MAX_ACCESS_TOKEN_TTL,
        testing::{
            ADDRESS, DeletedWhileUnderWay, HASH_WITH_OTHER_SETTINGS, Harness, IssuedRefreshTokens,
            OTHER_ADDRESS, PASSWORD, limit,
        },
    };

    fn input(email: &str, typed: &str) -> SignUpInput {
        SignUpInput {
            email: email.to_owned(),
            name: "Ada".to_owned(),
            password: typed.to_owned(),
        }
    }

    #[tokio::test]
    async fn signs_a_user_up_and_in_and_sends_a_verification_link() {
        let harness = Harness::new();

        let session = harness.sign_up("ada@example.com").await;

        assert!(!session.email_verified);
        assert_eq!(session.expires_in_secs, 15 * 60);
        let caller = harness
            .use_cases
            .authenticate
            .execute(&session.access_token)
            .await
            .unwrap();
        assert!(caller.actor.is(session.user_id));
        assert!(
            harness
                .mailer
                .last_link("verify-email", "ada@example.com")
                .is_some()
        );
    }

    #[tokio::test]
    async fn a_weak_password_creates_nothing() {
        let harness = Harness::new();

        let err = harness
            .accounts
            .sign_up
            .execute(&Actor::anonymous(), input("ada@example.com", "short"))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "identity.weak_password");
        assert_eq!(err.kind(), ErrorKind::Validation);
        assert!(harness.users.all().is_empty());
        assert!(
            !format!(
                "{:?}",
                SignUpInput {
                    email: String::new(),
                    name: String::new(),
                    password: PASSWORD.to_owned(),
                }
            )
            .contains(PASSWORD)
        );
    }

    #[tokio::test]
    async fn an_easy_password_creates_nothing_and_is_not_hashed() {
        let harness = Harness::new();
        let sign_up = &harness.accounts.sign_up;

        for (easy, why) in [
            ("ada.lovelace@example.com", Weakness::Known),
            ("bento-bento-bento-bento", Weakness::Known),
            ("30secondstomars", Weakness::Common),
            ("zq3zq3zq3zq3zq3zq3", Weakness::Pattern),
        ] {
            let input = input("ada.lovelace@example.com", easy);
            let refused = sign_up.execute(&Actor::anonymous(), input).await;
            let refused = refused.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Validation);
            assert_eq!(refused.code(), "identity.weak_password");
            assert_eq!(refused.message(), why.to_string());
        }

        assert!(harness.users.all().is_empty());
        assert_eq!(harness.password_work(), 0);
    }

    /// Judging it takes a processor some time, so nobody has one judged
    /// more often than they may sign up.
    #[tokio::test]
    async fn an_easy_password_counts_as_an_attempt() {
        let harness = Harness::new();
        let limits = AttemptLimits {
            sign_up: FlowLimits {
                per_address: limit(1),
                per_account: None,
            },
            ..harness.limits()
        };
        let sign_up = harness.accounts_limited(&limits).sign_up;
        let from = Actor::anonymous().with_source_ip(ADDRESS);
        let easy = "bento-bento-bento-bento";

        let mut codes = Vec::new();
        for new in [easy, easy, PASSWORD] {
            let refused = sign_up.execute(&from, input("ada@example.com", new)).await;
            codes.push(refused.unwrap_err().code());
        }

        let past = "identity.too_many_attempts";
        assert_eq!(codes, ["identity.weak_password", past, past]);
    }

    /// A password reset that lands between registering the account and
    /// storing its first credential: what the mailbox's owner chose stands.
    #[tokio::test]
    async fn a_password_reset_that_lands_first_is_kept() {
        struct ResetFirst(Arc<dyn CredentialRepository>);

        #[async_trait::async_trait]
        impl CredentialRepository for ResetFirst {
            async fn find(&self, user_id: uuid::Uuid) -> Result<Option<Credential>, AppError> {
                self.0.find(user_id).await
            }

            async fn verify_email(
                &self,
                user_id: uuid::Uuid,
                at: kernel::Timestamp,
            ) -> Result<(), AppError> {
                self.0.verify_email(user_id, at).await
            }

            async fn insert(&self, credential: &Credential) -> Result<bool, AppError> {
                let mut recovered = credential.clone();
                recovered.change_password(
                    PasswordHash::from_phc("$argon2id$recovered"),
                    credential.created_at(),
                );
                assert!(self.0.insert(&recovered).await?);
                self.0.insert(credential).await
            }

            async fn replace_password_hash(
                &self,
                user_id: uuid::Uuid,
                current: &PasswordHash,
                new: PasswordHash,
                at: kernel::Timestamp,
            ) -> Result<bool, AppError> {
                self.0
                    .replace_password_hash(user_id, current, new, at)
                    .await
            }

            async fn delete(&self, user_id: uuid::Uuid) -> Result<(), AppError> {
                self.0.delete(user_id).await
            }
        }

        let harness = Harness::new();
        let ports = harness.ports();
        let sign_up = SignUp::new(
            &IdentityPorts {
                credentials: Arc::new(ResetFirst(ports.credentials.clone())),
                ..ports.clone()
            },
            crate::SessionSettings::default(),
            &harness.limits(),
        );

        let err = sign_up
            .execute(&Actor::anonymous(), input("ada@example.com", PASSWORD))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "identity.account_exists");
        assert_eq!(err.kind(), ErrorKind::Conflict);
        let account = harness.users.all().remove(0);
        let stored = ports.credentials.find(account.id).await.unwrap().unwrap();
        assert_eq!(stored.password_hash().as_str(), "$argon2id$recovered");
    }

    /// Credentials whose hash another flow replaces, by `.1`, before the
    /// sign-up that stored it reads it again.
    struct ReplacedMeanwhile(Arc<dyn CredentialRepository>, PasswordHash);

    #[async_trait::async_trait]
    impl CredentialRepository for ReplacedMeanwhile {
        async fn find(&self, user_id: uuid::Uuid) -> Result<Option<Credential>, AppError> {
            let first = self.0.find(user_id).await?.expect("a first password");
            let at = first.created_at();
            assert!(
                self.0
                    .replace_password_hash(user_id, first.password_hash(), self.1.clone(), at)
                    .await?
            );
            self.0.find(user_id).await
        }

        async fn verify_email(
            &self,
            user_id: uuid::Uuid,
            at: kernel::Timestamp,
        ) -> Result<(), AppError> {
            self.0.verify_email(user_id, at).await
        }

        async fn insert(&self, credential: &Credential) -> Result<bool, AppError> {
            self.0.insert(credential).await
        }

        async fn replace_password_hash(
            &self,
            user_id: uuid::Uuid,
            current: &PasswordHash,
            new: PasswordHash,
            at: kernel::Timestamp,
        ) -> Result<bool, AppError> {
            self.0
                .replace_password_hash(user_id, current, new, at)
                .await
        }

        async fn delete(&self, user_id: uuid::Uuid) -> Result<(), AppError> {
            self.0.delete(user_id).await
        }
    }

    /// Signs Ada up while another flow replaces the hash of her password by
    /// `hash`. Returns what she gets, and the refresh tokens issued to her.
    async fn sign_up_while_replaced_by(
        harness: &Harness,
        hash: PasswordHash,
    ) -> (Result<Session, AppError>, Arc<IssuedRefreshTokens>) {
        let ports = harness.ports();
        let issued = Arc::new(IssuedRefreshTokens::new(ports.refresh_tokens.clone()));
        let sign_up = SignUp::new(
            &IdentityPorts {
                credentials: Arc::new(ReplacedMeanwhile(ports.credentials.clone(), hash)),
                refresh_tokens: issued.clone(),
                ..ports
            },
            crate::SessionSettings::default(),
            &harness.limits(),
        );
        let signed_up = sign_up
            .execute(&Actor::anonymous(), input("ada@example.com", PASSWORD))
            .await;
        (signed_up, issued)
    }

    /// A password reset that lands after the credential is stored, and
    /// commits after sign-up has begun its session.
    #[tokio::test]
    async fn a_password_reset_that_lands_later_ends_the_sign_up_session() {
        let harness = Harness::new();
        let recovered = Password::already_set(&uuid::Uuid::now_v7().to_string());
        let recovered = harness.ports().passwords.hash(&recovered).await.unwrap();

        let (refused, issued) = sign_up_while_replaced_by(&harness, recovered).await;

        assert_eq!(refused.unwrap_err().code(), "identity.account_exists");
        assert!(issued.all_revoked().await, "the session was revoked");
    }

    /// A sign-in just after, on an instance with other settings, as during a
    /// rollout that changes them.
    #[tokio::test]
    async fn a_new_hash_of_the_same_password_ends_no_sign_up() {
        let harness = Harness::new();
        let hash = PasswordHash::from_phc(HASH_WITH_OTHER_SETTINGS);

        let (signed_up, _) = sign_up_while_replaced_by(&harness, hash).await;

        let session = signed_up.expect("the password is the one she signed up with");
        assert!(harness.works(&session.access_token).await);
        assert!(
            harness
                .accounts
                .refresh_session
                .execute(&session.refresh_token)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn past_its_limit_an_address_signs_up_nobody() {
        let harness = Harness::new();
        let limits = AttemptLimits {
            sign_up: FlowLimits {
                per_address: limit(1),
                per_account: None,
            },
            ..harness.limits()
        };
        let accounts = harness.accounts_limited(&limits);
        let from = Actor::anonymous().with_source_ip(ADDRESS);
        accounts
            .sign_up
            .execute(&from, input("ada@example.com", PASSWORD))
            .await
            .unwrap();
        let work = harness.password_work();

        let weak = accounts
            .sign_up
            .execute(&from, input("bob@example.com", "short"))
            .await;
        let refused = accounts
            .sign_up
            .execute(&from, input("bob@example.com", PASSWORD))
            .await
            .unwrap_err();

        assert_eq!(
            weak.unwrap_err().code(),
            "identity.weak_password",
            "a password that breaks the rules is told so, and costs nothing"
        );
        assert_eq!(refused.code(), "identity.too_many_attempts");
        assert_eq!(harness.password_work(), work, "no password hashed");
        assert_eq!(harness.users.all().len(), 1, "nobody else signed up");
        assert_eq!(harness.mailer.count("verify-email"), 1);
        let elsewhere = Actor::anonymous().with_source_ip(OTHER_ADDRESS);
        assert!(
            accounts
                .sign_up
                .execute(&elsewhere, input("bob@example.com", PASSWORD))
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn signing_up_fails_while_attempts_cannot_be_counted() {
        let harness = Harness::new();

        let err = harness
            .with_attempts_unreachable()
            .accounts()
            .unwrap()
            .sign_up
            .execute(&Actor::anonymous(), input("ada@example.com", PASSWORD))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(harness.password_work(), 0);
        assert!(harness.users.all().is_empty());
    }

    /// Sends the verification email, then deletes the user it went to, as
    /// an admin may while sign-up goes on, which then takes long.
    struct MailedThenDeleted(Arc<dyn IdentityMailer>, Arc<DeletedWhileUnderWay>);

    #[async_trait::async_trait]
    impl IdentityMailer for MailedThenDeleted {
        async fn send_email_verification(
            &self,
            to: &Account,
            token: &SecretToken,
        ) -> Result<(), AppError> {
            self.0.send_email_verification(to, token).await?;
            self.1.delete(to.id).await
        }

        async fn send_password_reset(
            &self,
            to: &Account,
            token: &SecretToken,
        ) -> Result<(), AppError> {
            self.0.send_password_reset(to, token).await
        }
    }

    #[tokio::test]
    async fn a_token_signed_up_for_as_its_user_is_deleted_expires_before_their_entry_however_long_the_sign_up_runs()
     {
        let harness = Harness::new();
        // The instance that deletes her lets a request run 30 seconds, the
        // default. The one she signs up on lets it run ten minutes, and the
        // sign-up takes them, once it has made her account.
        let deletion = Arc::new(DeletedWhileUnderWay::new(
            &harness,
            std::time::Duration::from_secs(30),
            TimeDelta::minutes(10),
        ));
        let ports = harness.ports();
        let sign_up = SignUp::new(
            &IdentityPorts {
                mailer: Arc::new(MailedThenDeleted(ports.mailer.clone(), deletion.clone())),
                clock: deletion.clock.clone(),
                ..ports.clone()
            },
            SessionSettings {
                access_token_ttl: MAX_ACCESS_TOKEN_TTL,
                ..SessionSettings::default()
            },
            &harness.limits(),
        );

        let late = sign_up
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
