use std::{fmt, sync::Arc};

use identity_domain::{
    AttemptFlow, CredentialRepository, IdentityError, KnownWords, NewPassword,
    OneTimeTokenRepository, PasswordChange, PasswordHasher, SessionId, UserAccounts,
    authorization::{self, CHANGE_PASSWORD},
    jobs::RevocationFlow,
};
use kernel::{Actor, AppError, Authorizer};

use crate::{
    AttemptLimits, IdentityPorts, Session, SessionSettings,
    accounts::find_account,
    attempts::{Attempts, Target},
    credentials::find_if_still_opened_by,
    quiet::{LOG_EVERY, QuietPeriods},
    revocations::SessionRevocations,
    sessions::{REVOCATION_TTL, SessionIssuer},
};

/// How often a change writes, each time against the hash that is stored by
/// then: once, and once more for each sign-in that hashed the same password
/// again meanwhile. One does so once the hasher's settings have changed, and
/// more only while instances with other settings run beside each other. A
/// change that still finds another hash fails, having changed nothing.
const MAX_WRITES: usize = 3;

/// Input of [`ChangePassword`].
#[derive(Clone)]
pub struct ChangePasswordInput {
    /// The password that the user signs in with now.
    pub current_password: String,
    pub new_password: String,
}

/// Written by hand so that the passwords never reach the logs.
impl fmt::Debug for ChangePasswordInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChangePasswordInput")
            .field("current_password", &"<redacted>")
            .field("new_password", &"<redacted>")
            .finish()
    }
}

/// Changes the password of the user who calls, once they have given the one
/// they have. Needs `identity:ChangePassword` on `urn:bento::users:user/<id>`,
/// which the built-in policy `IdentityUserSelfService` allows every signed-in
/// user on themselves (ADR 0155).
///
/// It takes the current password, since an access token alone does not show
/// that its user is the one who calls. Attempts are counted first, from the
/// caller's address and at the user, and those past the limits get
/// `identity.too_many_attempts` before any password is checked: whoever has a
/// token tries as few passwords here as at signing in. A wrong one gets
/// `identity.wrong_password`, and only the log is told of any other reason,
/// and never whose password it was. A new password that is the current one
/// gets `identity.same_password`, and is no attempt: whoever knew it could
/// still sign in.
///
/// Every session of the user ends, the one that asked included, and their
/// reset links go: whoever holds a copy of a token, or a link, is out. A
/// reset that was asked for before, and whose job has not run yet, still
/// sends its link (ADR 0146), as one asked for afterwards would. The caller
/// goes on in the new session that it gets, whose refresh token is
/// stored in the transaction that changes the password: they come together,
/// or not at all.
///
/// The password is written only while the hash that the current one matched
/// is still stored. A sign-in may have hashed the same password again
/// meanwhile, with other settings: then the change is written once more.
/// Where a reset or another change came first, or the user was erased, it
/// writes nothing, and is refused as a wrong password is, which the current
/// one is by then.
///
/// Nor does it write anything once `asking`, the session whose access token
/// the caller sent, has ended, as when an operator corrects the user's
/// address meanwhile (ADR 0186): it must not go on as a new one. Its caller
/// gets `authentication.required`, as they do for what they ask next. So does
/// one whose token names no session.
///
/// A deleted user is refused too, though their password stays until their
/// data is erased. The new session is issued as of just before the check of
/// the account, so that an access token issued as the user is deleted
/// expires before the entry that the deletion wrote, however long the change
/// runs (ADR 0074).
///
/// As a password reset, it fails (500) when the list of revoked tokens
/// cannot take the access tokens of the sessions that it ended, and a job
/// lists them once it can (ADR 0093). The password has changed by then: a
/// client that gets no answer, or this one, signs in with the new password.
#[derive(Clone)]
pub struct ChangePassword {
    authorizer: Arc<dyn Authorizer>,
    accounts: Arc<dyn UserAccounts>,
    credentials: Arc<dyn CredentialRepository>,
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    passwords: Arc<dyn PasswordHasher>,
    service: KnownWords,
    attempts: Attempts,
    refusals: QuietPeriods,
    sessions: SessionIssuer,
    revocations: SessionRevocations,
}

impl ChangePassword {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings, limits: &AttemptLimits) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            accounts: ports.accounts.clone(),
            credentials: ports.credentials.clone(),
            one_time_tokens: ports.one_time_tokens.clone(),
            passwords: ports.passwords.clone(),
            service: ports.service.clone(),
            attempts: Attempts::new(ports.attempts.clone(), ports.clock.clone(), limits),
            refusals: QuietPeriods::new(ports.clock.clone()),
            sessions: SessionIssuer::new(ports, settings),
            revocations: SessionRevocations::new(ports),
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        asking: Option<SessionId>,
        input: ChangePasswordInput,
    ) -> Result<Session, AppError> {
        let user_id = actor.require_user()?;
        let own = authorization::user(user_id);
        self.authorizer
            .authorize(actor, &CHANGE_PASSWORD.on(own))
            .await?;
        let asking = asking.ok_or_else(signed_out)?;
        let password = NewPassword::parse(&input.new_password)?;
        if input.new_password == input.current_password {
            return Err(IdentityError::SamePassword.into());
        }
        self.attempts
            .count(AttemptFlow::PasswordChange, actor, Target::User(user_id))
            .await?;
        // Before the account is found: the session is issued as of then,
        // however long the passwords take (ADR 0074).
        let now = self.sessions.issue_time().await;
        let Some(account) = find_account(&*self.accounts, user_id).await? else {
            return Err(self.refusal("the user was deleted"));
        };
        let theirs = [account.email.as_str(), account.name.as_str()];
        let known = self.service.with(theirs);
        let password = self.passwords.judge(password, known).await?;
        let Some(credential) = self.credentials.find(user_id).await? else {
            return Err(self.refusal("the user has no password"));
        };
        let mut checked = credential.password_hash().clone();
        if !self
            .passwords
            .verify(&input.current_password, &checked)
            .await?
        {
            return Err(self.refusal("wrong password"));
        }
        let new = self.passwords.hash(&password).await?;
        let (session, first) = self.sessions.prepare(
            user_id,
            SessionId::new(),
            credential.is_email_verified(),
            now,
        )?;
        for _ in 0..MAX_WRITES {
            // It returns the sessions that issued an access token that may
            // still work, revoked before or not, as a reset's write does.
            let change = self
                .one_time_tokens
                .change_password(asking, &checked, new.clone(), &first, now - REVOCATION_TTL)
                .await?;
            match change {
                PasswordChange::Done { ended } => {
                    self.revocations
                        .revoke(RevocationFlow::PasswordChange, user_id, &ended)
                        .await?;
                    return Ok(session);
                }
                PasswordChange::SignedOut => return Err(signed_out()),
                PasswordChange::OtherHash => {}
            }
            let stored = find_if_still_opened_by(
                &input.current_password,
                &checked,
                user_id,
                &*self.credentials,
                &*self.passwords,
            )
            .await?;
            let Some(stored) = stored else {
                return Err(
                    self.refusal("the password was replaced, or its account erased, meanwhile")
                );
            };
            checked = stored.password_hash().clone();
        }
        Err(AppError::internal(format!(
            "the stored hash of a password changed {MAX_WRITES} times while it was being replaced"
        )))
    }

    /// The one error of every refusal of the current password. It logs the
    /// reason, once in [`LOG_EVERY`] at most for each, as a refused sign-in
    /// does (ADR 0133): the flow and the reason only, never the user or the
    /// address.
    fn refusal(&self, reason: &'static str) -> AppError {
        if self.refusals.is_due(reason) {
            tracing::warn!(
                flow = AttemptFlow::PasswordChange.name(),
                reason,
                "a password change was refused; refusals for this reason in the next {}s are not \
                 logged",
                LOG_EVERY.num_seconds()
            );
        }
        IdentityError::WrongPassword.into()
    }
}

/// What whoever is not signed in gets (`authentication.required`).
fn signed_out() -> AppError {
    let nobody = Actor::anonymous().require_user();
    nobody.expect_err("an anonymous caller is no user")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use identity_domain::{OneTimeToken, PasswordHash, RefreshToken, TokenHash, TokenPurpose};
    use kernel::{ErrorKind, TimeDelta, Timestamp, testing::FakeAuthorizer};
    use uuid::Uuid;

    use super::*;
    use crate::{
        FlowLimits, MAX_ACCESS_TOKEN_TTL, ResetPasswordInput, SignInInput,
        testing::{
            ADDRESS, DeletedWhileUnderWay, FoundThenDeleted, HASH_WITH_OTHER_SETTINGS, Harness,
            InterruptedPasswords, Logged, MovingClock, NotedRevocations, OTHER_ADDRESS, PASSWORD,
            TracedWarnings, UNLISTED, limit,
        },
    };

    /// What the log says of a refused change.
    const REFUSED: &str =
        "a password change was refused; refusals for this reason in the next 5s are not logged";

    /// A password of its own for each call.
    fn new_password() -> String {
        Uuid::now_v7().to_string()
    }

    /// Its first word alone.
    fn too_short() -> &'static str {
        PASSWORD.split_once(' ').unwrap().0
    }

    fn input(current: &str, new: &str) -> ChangePasswordInput {
        ChangePasswordInput {
            current_password: current.to_owned(),
            new_password: new.to_owned(),
        }
    }

    /// The same use case as the harness's, on `ports`.
    fn change_on(harness: &Harness, ports: &IdentityPorts) -> ChangePassword {
        ChangePassword::new(ports, SessionSettings::default(), &harness.limits())
    }

    /// The same use case as the harness's, on its stores, during which
    /// `meanwhile` happens before the `nth` password that it checks or
    /// hashes: it checks the current one, then hashes the new one.
    fn interrupted(
        harness: &Harness,
        nth: usize,
        meanwhile: impl Future<Output = ()> + Send + 'static,
    ) -> ChangePassword {
        let ports = harness.ports();
        let passwords = InterruptedPasswords::at(nth, ports.passwords.clone(), meanwhile);
        change_on(harness, &IdentityPorts { passwords, ..ports })
    }

    /// Whether the session goes on: its access token works, and its refresh
    /// token, which this spends. Both, or neither.
    async fn goes_on(harness: &Harness, session: &Session) -> bool {
        let works = harness.works(&session.access_token).await;
        let refresh = &harness.accounts.refresh_session;
        let refreshed = refresh.execute(&session.refresh_token).await;
        if let Err(err) = &refreshed {
            assert_eq!(err.code(), "identity.invalid_refresh_token");
        }
        assert_eq!(works, refreshed.is_ok(), "one kind of token works alone");
        works
    }

    /// Whether Ada signs in with `password`.
    async fn signs_in(harness: &Harness, password: &str) -> bool {
        match harness.sign_in("ada@example.com", password).await {
            Ok(_) => true,
            Err(err) => {
                assert_eq!(err.code(), "identity.invalid_credentials");
                false
            }
        }
    }

    /// Asks for a link to reset Ada's password, and returns its token.
    async fn reset_link(harness: &Harness) -> String {
        let email = "ada@example.com";
        harness.ask_for_a_reset(email).await;
        harness.mailer.last_link("reset-password", email).unwrap()
    }

    #[tokio::test]
    async fn a_change_ends_every_session_of_the_user_and_begins_a_new_one() {
        let harness = Harness::new();
        let here = harness.sign_up("ada@example.com").await;
        let there = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let grace = harness.sign_up("grace@example.com").await;
        let ada = Actor::user(here.user_id);
        let new = new_password();

        let change = &harness.accounts.change_password;
        let asking = harness.in_session(&here);
        let changed = change.execute(&ada, asking, input(PASSWORD, &new)).await;
        let session = changed.unwrap();

        assert_eq!(session.user_id, here.user_id);
        assert!(!session.email_verified, "as it was");
        assert!(goes_on(&harness, &session).await);
        for ended in [&here, &there] {
            assert!(!goes_on(&harness, ended).await);
        }
        assert!(goes_on(&harness, &grace).await, "another user's session");
        assert_eq!(harness.revocations_to_list(), [], "each was listed");
        assert!(!signs_in(&harness, PASSWORD).await);
        assert!(signs_in(&harness, &new).await);
        let own = format!("urn:bento::users:user/{}", here.user_id);
        assert_eq!(harness.authorizer.asked(), [CHANGE_PASSWORD.on(own)]);
    }

    #[tokio::test]
    async fn a_wrong_current_password_changes_nothing() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let new = new_password();
        let checked = harness.password_work();

        let change = &harness.accounts.change_password;
        let (user, wrong) = (Actor::user(ada.user_id), input(&new_password(), &new));
        let refused = change
            .execute(&user, harness.in_session(&ada), wrong)
            .await
            .unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::Validation, "not a 401");
        assert_eq!(refused.code(), "identity.wrong_password");
        assert_eq!(harness.password_work() - checked, 1, "no hash is made");
        assert!(goes_on(&harness, &ada).await);
        assert!(signs_in(&harness, PASSWORD).await);
        assert!(!signs_in(&harness, &new).await);
    }

    #[tokio::test]
    async fn only_a_user_whom_a_policy_allows_it_gets_a_password_checked() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let change = &harness.accounts.change_password;
        let denying = change_on(
            &harness,
            &IdentityPorts {
                authorizer: Arc::new(FakeAuthorizer::deny_all()),
                ..harness.ports()
            },
        );
        let checked = harness.password_work();
        let ask = || input(PASSWORD, &new_password());

        let user = Actor::user(ada.user_id);
        for ask in [ask(), input(PASSWORD, too_short())] {
            let refused = denying.execute(&user, harness.in_session(&ada), ask).await;
            assert_eq!(refused.unwrap_err().code(), "authorization.denied");
        }
        let service = Actor::service_account(Uuid::now_v7());
        let refused = change.execute(&service, None, ask()).await.unwrap_err();
        assert_eq!(refused.code(), "authorization.denied");
        // A token that names no session is none that a change can go by.
        for nobody in [Actor::anonymous(), user] {
            let refused = change.execute(&nobody, None, ask()).await.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Unauthorized);
            assert_eq!(refused.code(), "authentication.required");
        }

        assert_eq!(harness.password_work(), checked);
        assert!(goes_on(&harness, &ada).await);
    }

    /// Someone whose sign-up stopped before it stored their password has
    /// none: a reset gives them one, and a change does not.
    #[tokio::test]
    async fn a_user_without_a_password_gets_none() {
        let harness = Harness::new();
        let id = harness.users.add("ada@example.com");

        let change = &harness.accounts.change_password;
        let (user, asking) = (Actor::user(id), Some(SessionId::new()));
        let refused = change
            .execute(&user, asking, input(PASSWORD, &new_password()))
            .await;

        assert_eq!(refused.unwrap_err().code(), "identity.wrong_password");
        assert_eq!(harness.password_hash(id).await, None);
    }

    #[tokio::test]
    async fn an_easy_password_changes_nothing_and_counts_as_an_attempt() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada.lovelace@example.com").await;
        let limits = AttemptLimits {
            password_change: FlowLimits {
                per_account: limit(2),
                per_address: None,
            },
            ..harness.limits()
        };
        let change = harness.accounts_limited(&limits).change_password;
        let (user, here) = (Actor::user(ada.user_id), harness.in_session(&ada));
        let work = harness.password_work();

        for easy in ["ada.lovelace@example.com", "bento-bento-bento-bento"] {
            let refused = change.execute(&user, here, input(PASSWORD, easy)).await;
            let refused = refused.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Validation);
            assert_eq!(refused.code(), "identity.weak_password");
        }
        let right = input(PASSWORD, &new_password());
        let refused = change.execute(&user, here, right).await.unwrap_err();

        assert_eq!(refused.code(), "identity.too_many_attempts");
        assert_eq!(harness.password_work(), work, "no password checked");
        assert!(goes_on(&harness, &ada).await);
    }

    #[tokio::test]
    async fn past_its_limit_a_user_is_refused_before_any_password_is_checked() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let grace = harness.sign_up("grace@example.com").await;
        let limits = AttemptLimits {
            password_change: FlowLimits {
                per_account: limit(2),
                per_address: None,
            },
            ..harness.limits()
        };
        let change = harness.accounts_limited(&limits).change_password;
        let here = harness.in_session(&ada);
        let ada = |ip| Actor::user(ada.user_id).with_source_ip(ip);

        // Neither is an attempt: nothing costly comes of it.
        for (new, code) in [
            (too_short(), "identity.weak_password"),
            (PASSWORD, "identity.same_password"),
        ] {
            let useless = input(PASSWORD, new);
            let refused = change.execute(&ada(ADDRESS), here, useless).await;
            let refused = refused.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Validation);
            assert_eq!(refused.code(), code);
        }
        for ip in [ADDRESS, OTHER_ADDRESS] {
            let guess = input(&new_password(), &new_password());
            let wrong = change.execute(&ada(ip), here, guess).await.unwrap_err();
            assert_eq!(wrong.code(), "identity.wrong_password");
        }
        let checked = harness.password_work();
        let right = input(PASSWORD, &new_password());
        let refused = change.execute(&ada(ADDRESS), here, right).await;
        let refused = refused.unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::TooManyRequests);
        assert_eq!(refused.code(), "identity.too_many_attempts");
        assert!(refused.retry_after().is_some());
        assert_eq!(harness.password_work(), checked, "no password checked");
        let hers = harness.in_session(&grace);
        let grace = Actor::user(grace.user_id).with_source_ip(ADDRESS);
        let right = input(PASSWORD, &new_password());
        assert!(change.execute(&grace, hers, right).await.is_ok());
        assert!(
            signs_in(&harness, PASSWORD).await,
            "signing in counts apart"
        );
    }

    #[tokio::test]
    async fn past_its_limit_an_address_is_refused_whoever_asks_from_it() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let limits = AttemptLimits {
            password_change: FlowLimits {
                per_address: limit(2),
                per_account: None,
            },
            ..harness.limits()
        };
        let change = harness.accounts_limited(&limits).change_password;

        for _ in 0..2 {
            let someone = Actor::user(Uuid::now_v7()).with_source_ip(ADDRESS);
            let (asking, guess) = (Some(SessionId::new()), input(PASSWORD, &new_password()));
            let wrong = change.execute(&someone, asking, guess).await;
            assert_eq!(wrong.unwrap_err().code(), "identity.wrong_password");
        }
        let here = harness.in_session(&ada);
        let from = |ip| Actor::user(ada.user_id).with_source_ip(ip);
        let right = || input(PASSWORD, &new_password());
        let refused = change.execute(&from(ADDRESS), here, right()).await;

        assert_eq!(refused.unwrap_err().code(), "identity.too_many_attempts");
        let elsewhere = change.execute(&from(OTHER_ADDRESS), here, right()).await;
        assert!(elsewhere.is_ok());
    }

    #[tokio::test]
    async fn no_password_is_checked_while_attempts_cannot_be_counted() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let checked = harness.password_work();

        let use_cases = harness.with_attempts_unreachable();
        let change = &use_cases.accounts().unwrap().change_password;
        let (user, right) = (Actor::user(ada.user_id), input(PASSWORD, &new_password()));
        let failed = change
            .execute(&user, harness.in_session(&ada), right)
            .await
            .unwrap_err();

        assert_eq!(failed.kind(), ErrorKind::Internal);
        assert_eq!(harness.password_work(), checked);
        assert!(goes_on(&harness, &ada).await);
    }

    #[tokio::test]
    async fn a_refusal_is_logged_once_in_a_while_with_nothing_of_whose_it_was() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let clock = Arc::new(MovingClock::at(harness.now()));
        let change = change_on(
            &harness,
            &IdentityPorts {
                clock: clock.clone(),
                ..harness.ports()
            },
        );
        let (guess, new) = (new_password(), new_password());
        // As many clones as transports have one.
        let refuse = async |id: Uuid| {
            let from = Actor::user(id).with_source_ip(ADDRESS);
            let (asking, wrong) = (Some(SessionId::new()), input(&guess, &new));
            let refused = change.clone().execute(&from, asking, wrong).await;
            assert_eq!(refused.unwrap_err().code(), "identity.wrong_password");
        };
        let (without, deleted) = (harness.users.add("grace@example.com"), Uuid::now_v7());
        let traced = TracedWarnings::start();

        for id in [ada, ada, without, without, deleted, deleted] {
            refuse(id).await;
        }
        clock.advance(LOG_EVERY);
        refuse(ada).await;

        let logged = |reason: &str| Logged {
            level: tracing::Level::WARN,
            message: REFUSED.to_owned(),
            fields: [("flow", "password_change"), ("reason", reason)]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .into(),
        };
        let wrong = "wrong password";
        let others = ["the user has no password", "the user was deleted"];
        assert_eq!(
            traced.events(),
            [wrong, others[0], others[1], wrong].map(logged)
        );
    }

    #[tokio::test]
    async fn the_users_reset_links_go_with_the_old_password_and_no_other_link() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let ada = Actor::user(session.user_id);
        let link = reset_link(&harness).await;
        let new = new_password();

        let change = &harness.accounts.change_password;
        let asking = harness.in_session(&session);
        let changed = change.execute(&ada, asking, input(PASSWORD, &new)).await;
        let session = changed.unwrap();

        let reset = &harness.accounts.reset_password;
        let refused = reset
            .execute(ResetPasswordInput {
                token: link,
                password: new_password(),
            })
            .await;
        assert_eq!(refused.unwrap_err().code(), "identity.invalid_link");
        assert!(signs_in(&harness, &new).await);
        let verify = harness.mailer.last_link("verify-email", "ada@example.com");
        let confirm = &harness.accounts.verify_email;
        let confirmed = confirm.execute(&verify.unwrap()).await;
        assert!(confirmed.is_ok(), "the link that confirms her address");
        let (asking, again) = (harness.in_session(&session), input(&new, &new_password()));
        let again = change.execute(&ada, asking, again).await;
        assert!(again.unwrap().email_verified, "as it is by then");
    }

    /// An access token lives an hour at most: one issued 61 minutes ago may
    /// still work on an instance whose clock is a minute behind.
    #[tokio::test]
    async fn a_change_lists_every_session_that_issued_a_token_in_the_last_61_minutes() {
        let harness = Harness::new();
        let now = harness.sign_up("ada@example.com").await;
        let sign_in_ago = |ago: TimeDelta| {
            let accounts = harness.accounts_at(-ago);
            async move {
                let ada = SignInInput {
                    email: "ada@example.com".to_owned(),
                    password: PASSWORD.to_owned(),
                };
                let anyone = Actor::anonymous();
                accounts.sign_in.execute(&anyone, ada).await.unwrap()
            }
        };
        let last = sign_in_ago(REVOCATION_TTL).await;
        let before = sign_in_ago(REVOCATION_TTL + TimeDelta::seconds(1)).await;
        let ports = harness.ports();
        let revoked_tokens = Arc::new(NotedRevocations::new(ports.revoked_tokens.clone()));
        let noted = IdentityPorts {
            revoked_tokens: revoked_tokens.clone(),
            ..ports
        };

        let ada = Actor::user(now.user_id);
        let change = change_on(&harness, &noted);
        let (asking, right) = (harness.in_session(&now), input(PASSWORD, &new_password()));
        change.execute(&ada, asking, right).await.unwrap();

        let mut listed: Vec<Uuid> = revoked_tokens
            .sessions()
            .into_iter()
            .flat_map(|(sessions, _)| sessions)
            .map(|session| session.as_uuid())
            .collect();
        listed.sort();
        let mut ended = [&now, &last].map(|session| harness.session_of(&session.access_token));
        ended.sort();
        assert_eq!(listed, ended, "not the one a second earlier, nor the new");
        assert!(!goes_on(&harness, &before).await, "it ends, listed or not");
    }

    /// The reset has claimed its link when the change comes, and hashes its
    /// password.
    #[tokio::test]
    async fn a_change_that_completes_during_a_reset_is_kept() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let token = reset_link(&harness).await;
        let (new, from_reset) = (new_password(), new_password());
        let ports = harness.ports();
        let change = harness.accounts.change_password.clone();
        let (asking, changed) = (harness.in_session(&ada), input(PASSWORD, &new));
        let passwords = InterruptedPasswords::at(1, ports.passwords.clone(), async move {
            let ada = Actor::user(ada.user_id);
            change.execute(&ada, asking, changed).await.unwrap();
        });
        let reset =
            crate::ResetPassword::new(&IdentityPorts { passwords, ..ports }, &harness.limits());

        let refused = reset
            .execute(ResetPasswordInput {
                token,
                password: from_reset.clone(),
            })
            .await;

        assert_eq!(refused.unwrap_err().code(), "identity.invalid_link");
        assert!(signs_in(&harness, &new).await);
        assert!(!signs_in(&harness, &from_reset).await);
    }

    #[tokio::test]
    async fn a_reset_that_completes_during_a_change_is_kept() {
        // Before the change checks the current password, and before it
        // hashes the new one.
        for nth in [1, 2] {
            let harness = Harness::new();
            let ada = harness.sign_up("ada@example.com").await;
            let (new, from_reset) = (new_password(), new_password());
            let reset = harness.accounts.reset_password.clone();
            let followed = ResetPasswordInput {
                token: reset_link(&harness).await,
                password: from_reset.clone(),
            };
            let change = interrupted(&harness, nth, async move {
                reset.execute(followed).await.unwrap();
            });
            let user = Actor::user(ada.user_id);
            let traced = TracedWarnings::start();

            let refused = change
                .execute(&user, harness.in_session(&ada), input(PASSWORD, &new))
                .await
                .unwrap_err();

            assert_eq!(refused.code(), "identity.wrong_password");
            let logged = traced.saying(REFUSED);
            let [event] = &logged[..] else {
                panic!("one event: {:?}", traced.events());
            };
            assert_eq!(
                event.fields["reason"],
                "the password was replaced, or its account erased, meanwhile"
            );
            assert!(signs_in(&harness, &from_reset).await);
            assert!(!signs_in(&harness, &new).await);
        }
    }

    /// An operator corrects the address meanwhile, which ends the session
    /// that asks: it must not go on as a new one, whoever has signed in since.
    /// The same correction once more leaves the address as it was, and ends
    /// the sessions all the same.
    #[tokio::test]
    async fn a_change_that_its_session_ends_during_changes_nothing() {
        let mistyped = "ada@exmaple.com";
        // Before the change checks the current password, and before it
        // hashes the new one.
        for (nth, corrected) in [
            (1, "ada@example.com"),
            (2, "ada@example.com"),
            (2, mistyped),
        ] {
            let harness = Harness::new();
            let before = harness.sign_up(mistyped).await;
            let ada = before.user_id;
            let correction = harness.correction_of(ada, corrected);
            let sign_in = harness.accounts.sign_in.clone();
            let (signed_in, since) = tokio::sync::oneshot::channel();
            let change = interrupted(&harness, nth, async move {
                correction.await;
                let right = SignInInput {
                    email: corrected.to_owned(),
                    password: PASSWORD.to_owned(),
                };
                let session = sign_in.execute(&Actor::anonymous(), right).await;
                signed_in.send(session.unwrap()).unwrap();
            });
            let new = new_password();

            let refused = change
                .execute(
                    &Actor::user(ada),
                    harness.in_session(&before),
                    input(PASSWORD, &new),
                )
                .await
                .unwrap_err();

            assert_eq!(refused.kind(), ErrorKind::Unauthorized, "to sign in again");
            assert_eq!(refused.code(), "authentication.required");
            assert!(harness.sign_in(corrected, &new).await.is_err());
            let since = since.await.expect("whoever signed in since");
            assert!(goes_on(&harness, &since).await);
            let keep = harness.in_session(&since).unwrap();
            let (at, lately) = (harness.now(), harness.now() - REVOCATION_TTL);
            let sessions = harness.ports().refresh_tokens;
            let others = sessions.revoke_others(ada, keep, at, lately).await;
            let others = others.unwrap().expect("a session to keep");
            assert_eq!(others.ended, [], "none but theirs goes on");
            assert_eq!(others.ended_before, [harness.in_session(&before).unwrap()]);
        }
    }

    /// The hash that the change checked is not the one stored any more, but
    /// the password is.
    #[tokio::test]
    async fn a_sign_in_that_hashes_the_password_again_during_a_change_does_not_stop_it() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        harness
            .put_password_hash(ada.user_id, HASH_WITH_OTHER_SETTINGS)
            .await;
        let new = new_password();
        let sign_in = harness.accounts.sign_in.clone();
        let change = interrupted(&harness, 2, async move {
            let right = crate::SignInInput {
                email: "ada@example.com".to_owned(),
                password: PASSWORD.to_owned(),
            };
            sign_in.execute(&Actor::anonymous(), right).await.unwrap();
        });

        let (user, asking) = (Actor::user(ada.user_id), harness.in_session(&ada));
        let changed = change.execute(&user, asking, input(PASSWORD, &new)).await;

        assert!(goes_on(&harness, &changed.unwrap()).await);
        assert!(signs_in(&harness, &new).await);
        assert!(!signs_in(&harness, PASSWORD).await);
    }

    #[tokio::test]
    async fn a_change_during_the_users_erasure_leaves_no_password() {
        for nth in [1, 2] {
            let harness = Harness::new();
            let session = harness.sign_up("ada@example.com").await;
            let (ada, asking) = (session.user_id, harness.in_session(&session));
            let credentials = harness.ports().credentials;
            let issued = harness.ports().refresh_tokens;
            let change = interrupted(&harness, nth, async move {
                issued.delete_all(ada).await.unwrap();
                credentials.delete(ada).await.unwrap();
            });

            let refused = change
                .execute(&Actor::user(ada), asking, input(PASSWORD, &new_password()))
                .await;

            assert_eq!(refused.unwrap_err().code(), "identity.wrong_password");
            assert_eq!(harness.password_hash(ada).await, None);
        }
    }

    /// Their account goes first, and their password with the rest of their
    /// data, once a worker takes the job. The caller's token was checked
    /// before.
    #[tokio::test]
    async fn a_deleted_user_begins_no_session_while_their_password_is_still_stored() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let (ada, asking) = (session.user_id, harness.in_session(&session));
        let (stored, checked) = (harness.password_hash(ada).await, harness.password_work());
        harness.users.remove(ada);

        let change = &harness.accounts.change_password;
        let refused = change
            .execute(&Actor::user(ada), asking, input(PASSWORD, &new_password()))
            .await;

        assert_eq!(refused.unwrap_err().code(), "identity.wrong_password");
        assert_eq!(harness.password_work(), checked, "no password checked");
        assert!(stored.is_some());
        assert_eq!(harness.password_hash(ada).await, stored);
    }

    /// They are deleted as the change has just found their account, and it
    /// then takes ten minutes, on an instance that lets it.
    #[tokio::test]
    async fn a_token_from_a_change_as_its_user_is_deleted_expires_before_their_entry() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let (ada, asking) = (session.user_id, harness.in_session(&session));
        let deletion = Arc::new(DeletedWhileUnderWay::new(
            &harness,
            std::time::Duration::from_secs(30),
            TimeDelta::minutes(10),
        ));
        let ports = harness.ports();
        let change = ChangePassword::new(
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

        let late = change
            .execute(&Actor::user(ada), asking, input(PASSWORD, &new_password()))
            .await
            .unwrap();

        assert!(!harness.works(&late.access_token).await, "refused at once");
        let claims = ports.access_tokens.read(&late.access_token).unwrap();
        let listed_until = deletion.listed_until(&harness);
        assert!(
            listed_until >= claims.expires_at + TimeDelta::minutes(1),
            "her entry alone refuses the token until it has expired, with a minute for \
             clocks: listed until {listed_until}, the token expires at {}",
            claims.expires_at
        );
    }

    #[tokio::test]
    async fn while_the_list_refuses_a_job_lists_the_sessions_and_the_new_password_stands() {
        let harness = Harness::new();
        let first = harness.sign_up("ada@example.com").await;
        let second = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let refusing = harness.with_revocations_refused();
        let new = new_password();
        let traced = TracedWarnings::start();

        let change = &refusing.accounts().unwrap().change_password;
        let (user, asking) = (Actor::user(first.user_id), harness.in_session(&first));
        let failed = change
            .execute(&user, asking, input(PASSWORD, &new))
            .await
            .unwrap_err();

        assert_eq!(failed.kind(), ErrorKind::Internal);
        let queued = harness.revocations_to_list();
        let [job] = &queued[..] else {
            panic!("one job: {queued:?}");
        };
        assert_eq!(job.flow, "password_change");
        assert_eq!(job.principal, first.user_id);
        let mut listed = job.sessions.clone();
        listed.sort();
        let mut ended = [&first, &second].map(|session| harness.session_of(&session.access_token));
        ended.sort();
        assert_eq!(listed, ended, "every session of hers but the new one");
        let logged = traced.saying(UNLISTED);
        assert_eq!(logged.len(), 1, "{:?}", traced.events());
        for secret in [PASSWORD, &new, &first.access_token] {
            assert!(!logged[0].text().contains(secret), "{logged:?}");
        }
        harness.run_listing_jobs().await;
        for ended in [first, second] {
            assert!(!goes_on(&harness, &ended).await);
        }
        assert!(signs_in(&harness, &new).await);
    }

    /// A store whose hash is another each time that a change comes to write,
    /// and always of the same password.
    #[derive(Default)]
    struct HashedAgainEachTime {
        writes: AtomicUsize,
    }

    #[async_trait]
    impl OneTimeTokenRepository for HashedAgainEachTime {
        async fn insert(&self, _: &OneTimeToken) -> Result<(), AppError> {
            unreachable!("a change only changes the password")
        }

        async fn find(&self, _: &TokenHash) -> Result<Option<OneTimeToken>, AppError> {
            unreachable!("a change only changes the password")
        }

        async fn mark_used(&self, _: &TokenHash, _: Timestamp) -> Result<bool, AppError> {
            unreachable!("a change only changes the password")
        }

        async fn claim_for_reset(
            &self,
            _: &TokenHash,
            _: Timestamp,
        ) -> Result<Option<Uuid>, AppError> {
            unreachable!("a change only changes the password")
        }

        async fn complete_reset(
            &self,
            _: &TokenHash,
            _: Uuid,
            _: PasswordHash,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<Option<Vec<SessionId>>, AppError> {
            unreachable!("a change only changes the password")
        }

        async fn change_password(
            &self,
            _: SessionId,
            _: &PasswordHash,
            _: PasswordHash,
            _: &RefreshToken,
            _: Timestamp,
        ) -> Result<PasswordChange, AppError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Ok(PasswordChange::OtherHash)
        }

        async fn delete_all_and_end_sessions(
            &self,
            _: Uuid,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<Vec<SessionId>, AppError> {
            unreachable!("a change only changes the password")
        }

        async fn invalidate_all(
            &self,
            _: Uuid,
            _: TokenPurpose,
            _: Timestamp,
        ) -> Result<(), AppError> {
            unreachable!("a change only changes the password")
        }

        async fn delete_all(&self, _: Uuid) -> Result<(), AppError> {
            unreachable!("a change only changes the password")
        }

        async fn delete_expired(&self, _: Timestamp, _: u32) -> Result<u64, AppError> {
            unreachable!("a change only changes the password")
        }
    }

    #[tokio::test]
    async fn a_change_gives_up_where_the_hash_never_stays() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let store = Arc::new(HashedAgainEachTime::default());
        let change = change_on(
            &harness,
            &IdentityPorts {
                one_time_tokens: store.clone(),
                ..harness.ports()
            },
        );

        let (user, right) = (Actor::user(ada.user_id), input(PASSWORD, &new_password()));
        let failed = change
            .execute(&user, harness.in_session(&ada), right)
            .await
            .unwrap_err();

        assert_eq!(failed.kind(), ErrorKind::Internal);
        assert_eq!(store.writes.load(Ordering::SeqCst), MAX_WRITES);
    }

    #[test]
    fn no_password_shows_in_what_an_input_prints() {
        let (current, new) = (new_password(), new_password());
        let printed = format!("{:?}", input(&current, &new));
        assert!(printed.contains("<redacted>"));
        for secret in [current, new] {
            assert!(!printed.contains(&secret), "one of them shows");
        }
    }
}
