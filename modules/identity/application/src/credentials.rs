use std::sync::Arc;

use identity_domain::{
    Account, AttemptFlow, Credential, CredentialRepository, IdentityError, Password, PasswordHash,
    PasswordHasher, UserAccounts,
};
use kernel::{AppError, Clock};
use uuid::Uuid;

use crate::{
    IdentityPorts,
    accounts::still_has_its_address,
    quiet::{LOG_EVERY, QuietPeriods},
};

/// Why a flow is refused that began with what opened the account, and ended
/// without: for the log.
pub(crate) const REPLACED: &str =
    "the address or the password was replaced, or the account deleted, meanwhile";

/// The user's credential as it is stored now, if `typed`, which matched
/// `checked` before the caller issued a session, still opens it. `None`
/// once a reset or a change has set another password, or the user has been
/// erased: both revoke the sessions that they find, which may not include
/// the caller's, so the caller must end it.
///
/// Another hash may be of the same password, where another sign-in has
/// replaced `checked` by one made with other settings
/// ([`PasswordHasher::needs_rehash`]). That ends no session, so the password
/// decides, not the hash. It costs one more check, in that race only.
pub(crate) async fn find_if_still_opened_by(
    typed: &str,
    checked: &PasswordHash,
    user_id: Uuid,
    credentials: &dyn CredentialRepository,
    passwords: &dyn PasswordHasher,
) -> Result<Option<Credential>, AppError> {
    let Some(stored) = credentials.find(user_id).await? else {
        return Ok(None);
    };
    let opens = stored.password_hash() == checked
        || passwords.verify(typed, stored.password_hash()).await?;
    Ok(opens.then_some(stored))
}

/// The check of an email and a password, for the flows that a person proves
/// with them whose account they act on: signing in
/// ([`SignIn`](crate::SignIn)), and letting an app in
/// ([`ConnectApp`](crate::ConnectApp)). Each counts the attempt first.
#[derive(Clone)]
pub(crate) struct PasswordSignIn {
    accounts: Arc<dyn UserAccounts>,
    credentials: Arc<dyn CredentialRepository>,
    passwords: Arc<dyn PasswordHasher>,
    clock: Arc<dyn Clock>,
    refusals: QuietPeriods,
    /// The flow that they are given to, for the log.
    flow: AttemptFlow,
}

impl PasswordSignIn {
    pub(crate) fn new(ports: &IdentityPorts, flow: AttemptFlow) -> Self {
        Self {
            accounts: ports.accounts.clone(),
            credentials: ports.credentials.clone(),
            passwords: ports.passwords.clone(),
            clock: ports.clock.clone(),
            refusals: QuietPeriods::new(ports.clock.clone()),
            flow,
        }
    }

    /// The account with this email, and its credential, if `typed` is its
    /// password. Every failure is the same `identity.invalid_credentials`,
    /// and an unknown email takes as long to refuse as a wrong password: its
    /// credential is looked for too, by an id that nobody has.
    pub(crate) async fn check(
        &self,
        email: &str,
        typed: &str,
    ) -> Result<(Account, Credential), AppError> {
        let account = self.accounts.find_by_email(email).await?;
        let user_id = account
            .as_ref()
            .map_or_else(Uuid::now_v7, |account| account.id);
        let credential = self.credentials.find(user_id).await?;
        let (Some(account), Some(credential)) = (account, credential) else {
            self.passwords.verify_decoy(typed).await?;
            return Err(self.refusal("no account signs in with this email"));
        };
        if !self
            .passwords
            .verify(typed, credential.password_hash())
            .await?
        {
            return Err(self.refusal("wrong password"));
        }
        Ok((account, credential))
    }

    /// The credential as it is stored now, if the email and `typed`, which
    /// opened `account` and `checked`, still do ([`still_has_its_address`],
    /// [`find_if_still_opened_by`]). A flow asks once it has stored the
    /// session that they bought, which it must end if this is `None`, and
    /// then answer [`replaced`](Self::replaced).
    pub(crate) async fn if_still_opens(
        &self,
        typed: &str,
        account: &Account,
        checked: &Credential,
    ) -> Result<Option<Credential>, AppError> {
        if !still_has_its_address(&*self.accounts, account).await? {
            return Ok(None);
        }
        find_if_still_opened_by(
            typed,
            checked.password_hash(),
            checked.user_id(),
            &*self.credentials,
            &*self.passwords,
        )
        .await
    }

    /// The refusal of an email and a password that opened the account as they
    /// were checked, and no longer do.
    pub(crate) fn replaced(&self) -> AppError {
        self.refusal(REPLACED)
    }

    /// The one error of every refusal. It logs the reason, once in
    /// [`LOG_EVERY`] at most for each: whoever tries to sign in decides how
    /// often they are refused, but not how much is logged (ADR 0133). The
    /// flow and the reason only: never the email, the account or the
    /// address.
    fn refusal(&self, reason: &'static str) -> AppError {
        if self.refusals.is_due(reason) {
            tracing::warn!(
                flow = self.flow.name(),
                reason,
                "a sign-in was refused; refusals for this reason in the next {}s are not logged",
                LOG_EVERY.num_seconds()
            );
        }
        IdentityError::InvalidCredentials.into()
    }

    /// Replaces the hash of `stored`, which `typed` opens, if it was made
    /// with other settings than the hasher's of now. The user has signed in
    /// by then, whatever comes of it, so it must not cost them their
    /// session: it waits for no turn to hash, for no other change of the
    /// credential, and only about a second for the store. A hash that stays
    /// goes on working, and a later sign-in tries again.
    pub(crate) async fn rehash_if_needed(&self, typed: &str, stored: &Credential) {
        let (user_id, current) = (stored.user_id(), stored.password_hash());
        if !self.passwords.needs_rehash(current) {
            return;
        }
        // The hasher takes only what the policy of now accepts. A password
        // set under an older one, such as a shorter one, keeps its hash.
        let Ok(password) = Password::parse(typed) else {
            return;
        };
        let replaced = async {
            let Some(new) = self.passwords.try_hash(&password).await? else {
                return Ok(Some("as many hashes ran as may"));
            };
            let replaced = self
                .credentials
                .replace_password_hash(user_id, current, new, self.clock.now())
                .await?;
            // By a reset or a change of the password, another sign-in or the
            // user's erasure.
            Ok::<_, AppError>((!replaced).then_some("something else changed it, or was about to"))
        };
        match replaced.await {
            Ok(None) => {}
            Ok(Some(reason)) => tracing::debug!(
                user.id = %user_id,
                reason,
                "did not replace a password hash made with other settings"
            ),
            Err(err) => tracing::warn!(
                user.id = %user_id,
                error = ?err,
                "could not replace a password hash made with other settings; it still works, \
                 and a later sign-in tries again"
            ),
        }
    }
}
