use std::{fmt, sync::Arc, time::Duration};

use identity_domain::{
    AccessClaims, AccessTokens, RefreshToken, RefreshTokenRepository, RevokedTokens, SecretToken,
    SessionId, Subject,
};
use kernel::{AppError, Clock, TimeDelta, Timestamp};
use uuid::Uuid;

use crate::IdentityPorts;

/// The longest an access token may live. `AUTH_ACCESS_TOKEN_TTL_SECS` may
/// not be more, and a token that claims a longer life is refused.
///
/// Revocations are kept for this long, whatever the current setting, so
/// that one made under a shorter setting still covers a token issued under
/// a longer one: by an earlier configuration, or another instance during a
/// rollout (ADR 0026).
pub const MAX_ACCESS_TOKEN_TTL: TimeDelta = TimeDelta::seconds(60 * 60);

/// The longest a session may last unused: ten years. A setting meant as
/// "never" would otherwise pass startup and overflow the date of each new
/// token, so that every sign-in failed.
pub const MAX_REFRESH_TOKEN_TTL: TimeDelta = TimeDelta::days(3650);

/// How long a revocation is kept: until every access token it refuses has
/// expired, under any setting. A minute more covers a token issued by a
/// request that raced the revocation, and clocks that differ a little.
pub(crate) const REVOCATION_TTL: TimeDelta = TimeDelta::seconds(60 * 60 + 60);

/// The longest that a principal is asked to stay on the list, whatever the
/// request timeout: a hundred years. Redis refuses an entry that would end
/// later than it can count, so that a timeout which means "none" would fail
/// every deletion.
const LONGEST_REVOCATION: TimeDelta = TimeDelta::days(36_500);

/// How long a deleted user or service account stays on the list of revoked
/// tokens: as long as a revocation, and twice `request_timeout` more, the
/// longest a request may run (`APP_REQUEST_TIMEOUT_SECS`). The request that
/// deletes them lists them before the account goes, which may take it that
/// long. A refresh, sign-in, sign-up or change of password that found or
/// made the user's account before it went issues its token as of before then
/// ([`SessionIssuer::issue`]), however long it runs, and so does the token
/// endpoint that found a service account's client secret
/// ([`IssueServiceToken`](crate::IssueServiceToken)). So the token expires
/// within a token's longest life of the account's going, and the entry alone
/// refuses it until then, with the revocation's spare minute for clocks that
/// differ a little, whatever each instance's own timeout. The second
/// `request_timeout` covers an instance of the release before ADR 0074
/// during a rollout, which dates a user's token as it signs it: one whose
/// timeout is at most a minute longer than this one's. The identity eraser
/// lists the user for as long, on each pass (ADR 0074, ADR 0144). At most
/// [`LONGEST_REVOCATION`].
pub(crate) fn deleted_principal_revocation(request_timeout: Duration) -> TimeDelta {
    request_timeout
        .checked_mul(2)
        .and_then(|window| TimeDelta::from_std(window).ok())
        .and_then(|window| REVOCATION_TTL.checked_add(window))
        .map_or(LONGEST_REVOCATION, |kept| kept.min(LONGEST_REVOCATION))
}

/// How long tokens live, and are kept once they stop working. `framework`
/// reads them from the configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionSettings {
    /// How long an access token works, unless its session ends, its client
    /// secret is revoked, or its service account or its user is deleted
    /// first: each stops it at once (ADR 0026, ADR 0074). Role and policy
    /// changes apply at once too, since the authorizer reads them on every
    /// request. At most [`MAX_ACCESS_TOKEN_TTL`].
    pub access_token_ttl: TimeDelta,
    /// How long a session lasts without being used. At most
    /// [`MAX_REFRESH_TOKEN_TTL`].
    pub refresh_token_ttl: TimeDelta,
    /// How long a refresh token, an email link's token or a client secret
    /// is kept once it stopped working, before [`DeleteExpiredTokens`]
    /// deletes it (ADR 0039).
    ///
    /// [`DeleteExpiredTokens`]: crate::DeleteExpiredTokens
    pub token_retention: TimeDelta,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            access_token_ttl: TimeDelta::minutes(15),
            refresh_token_ttl: TimeDelta::days(30),
            token_retention: TimeDelta::days(30),
        }
    }
}

/// What a client gets when it signs up, signs in, refreshes, or changes its
/// user's password.
#[derive(Clone, PartialEq, Eq)]
pub struct Session {
    pub user_id: Uuid,
    /// Sent with every request, as `Authorization: Bearer <access token>`.
    pub access_token: String,
    pub expires_in_secs: i64,
    /// Exchanged for new tokens (once) before the access token expires.
    pub refresh_token: String,
    pub email_verified: bool,
}

/// Written by hand so that tokens never reach the logs.
impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("user_id", &self.user_id)
            .field("access_token", &"<redacted>")
            .field("expires_in_secs", &self.expires_in_secs)
            .field("refresh_token", &"<redacted>")
            .field("email_verified", &self.email_verified)
            .finish()
    }
}

/// The time to issue an access token at, by a flow that has yet to check, or
/// make, what the token will name: read once the list of revoked tokens has
/// begun, so that the list does not refuse the token for its age (ADR 0099).
///
/// While the list cannot say that it has, a token is issued all the same,
/// as signing in and refreshing need only the database: at worst it is
/// refused once, when the list answers again, or until this instance's clock
/// gets to where the list began, by a clock far ahead of it.
pub(crate) async fn issue_time(revoked: &dyn RevokedTokens, clock: &dyn Clock) -> Timestamp {
    if let Err(err) = revoked.begin().await {
        tracing::debug!(
            error = ?err,
            "the list of revoked access tokens may have yet to begin; a token is issued anyway"
        );
    }
    clock.now()
}

/// Issues the tokens of a session: shared by sign-up, sign-in, refresh and
/// the change of a password.
#[derive(Clone)]
pub(crate) struct SessionIssuer {
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    access_tokens: Arc<dyn AccessTokens>,
    revoked: Arc<dyn RevokedTokens>,
    clock: Arc<dyn Clock>,
    settings: SessionSettings,
}

impl SessionIssuer {
    pub(crate) fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            refresh_tokens: ports.refresh_tokens.clone(),
            access_tokens: ports.access_tokens.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
            settings,
        }
    }

    /// The time to issue a session at ([`issue_time`]): read by a flow
    /// before it checks, or makes, the user's account, and passed to
    /// [`issue`](Self::issue).
    pub(crate) async fn issue_time(&self) -> Timestamp {
        issue_time(&*self.revoked, &*self.clock).await
    }

    /// An access token naming the user, and the next refresh token of the
    /// session, issued `at`: a time the flow read before it checked, or
    /// made, the user's account, never once it has. However long the flow
    /// then takes, on an instance whose `APP_REQUEST_TIMEOUT_SECS` may be
    /// longer than any other's, the token expires within its life of that
    /// check, and so within its life of the account's deletion, should the
    /// check have just beaten it: the entry that the deletion wrote before
    /// the account went outlives it ([`deleted_principal_revocation`], ADR 0074).
    /// The token has that much less of its life left when the flow answers.
    pub(crate) async fn issue(
        &self,
        user_id: Uuid,
        session_id: SessionId,
        email_verified: bool,
        at: Timestamp,
    ) -> Result<Session, AppError> {
        let (session, refresh_token) = self.prepare(user_id, session_id, email_verified, at)?;
        self.refresh_tokens.insert(&refresh_token).await?;
        Ok(session)
    }

    /// The tokens that [`issue`](Self::issue) answers with, and the refresh
    /// token as it stores it, stored nowhere yet: for a flow that stores it
    /// with changes of its own, in one transaction. The session has not begun
    /// until it does.
    pub(crate) fn prepare(
        &self,
        user_id: Uuid,
        session_id: SessionId,
        email_verified: bool,
        at: Timestamp,
    ) -> Result<(Session, RefreshToken), AppError> {
        let access_token = self.access_tokens.sign(&AccessClaims {
            subject: Subject::User(user_id),
            session: Some(session_id),
            resource: None,
            app: None,
            issued_at: at,
            expires_at: at + self.settings.access_token_ttl,
        })?;
        let refresh_token = SecretToken::generate();
        let stored = RefreshToken::issue(
            refresh_token.hash(),
            session_id,
            user_id,
            at,
            self.settings.refresh_token_ttl,
        );
        let session = Session {
            user_id,
            access_token,
            expires_in_secs: self.settings.access_token_ttl.num_seconds(),
            refresh_token: refresh_token.expose().to_owned(),
            email_verified,
        };
        Ok((session, stored))
    }

    /// Ends a session that [`issue`](Self::issue) began. Its access token
    /// still works until it expires.
    pub(crate) async fn revoke(&self, session_id: SessionId) -> Result<(), AppError> {
        self.refresh_tokens
            .revoke_session(session_id, self.clock.now())
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use kernel::{Actor, AppError, TimeDelta};
    use uuid::Uuid;

    use super::{LONGEST_REVOCATION, deleted_principal_revocation};
    use crate::{
        ChangePasswordInput, IdentityUseCases, NewClientSecret, Session, SignInInput, SignUpInput,
        testing::{Harness, PASSWORD},
    };

    /// The flows that issue an access token, and end no session.
    const FLOWS: [&str; 4] = ["sign-up", "sign-in", "refresh", "client credentials"];

    /// The one that issues an access token and ends sessions. After the
    /// others, since they sign in with the password that it changes.
    const PASSWORD_CHANGE: &str = "password change";

    /// Someone who has signed up, and a service account with a secret: what
    /// each of the flows needs.
    struct Callers {
        harness: Harness,
        ada: Session,
        etl: Uuid,
        secret: NewClientSecret,
    }

    impl Callers {
        async fn new() -> Self {
            let harness = Harness::new();
            let ada = harness.sign_up("ada@example.com").await;
            let etl = harness.service_account("etl").await;
            let secret = harness.secret(etl).await;
            Self {
                harness,
                ada,
                etl,
                secret,
            }
        }

        /// The access token that `flow` gets from `use_cases`.
        async fn token(
            &self,
            use_cases: &IdentityUseCases,
            flow: &str,
        ) -> Result<String, AppError> {
            let (anyone, password) = (Actor::anonymous(), PASSWORD.to_owned());
            let accounts = use_cases.accounts()?;
            let session = match flow {
                "sign-up" => {
                    let (email, name) = ("grace@example.com".to_owned(), "Grace".to_owned());
                    let input = SignUpInput {
                        email,
                        name,
                        password,
                    };
                    accounts.sign_up.execute(&anyone, input).await?
                }
                "sign-in" => {
                    let email = "ada@example.com".to_owned();
                    let input = SignInInput { email, password };
                    accounts.sign_in.execute(&anyone, input).await?
                }
                "refresh" => {
                    accounts
                        .refresh_session
                        .execute(&self.ada.refresh_token)
                        .await?
                }
                PASSWORD_CHANGE => {
                    let input = ChangePasswordInput {
                        current_password: password,
                        new_password: Uuid::now_v7().to_string(),
                    };
                    let ada = Actor::user(self.ada.user_id);
                    let asking = self.harness.in_session(&self.ada);
                    let change = &accounts.change_password;
                    change.execute(&ada, asking, input).await?
                }
                _ => {
                    let bought = use_cases
                        .service_accounts()?
                        .issue_service_token
                        .execute(&anyone, &self.etl.to_string(), &self.secret.value, None)
                        .await?;
                    return Ok(bought.access_token);
                }
            };
            Ok(session.access_token)
        }
    }

    /// Whoever wants no limit on a request may write the largest number
    /// there is, and Redis refuses an entry for that long.
    #[test]
    fn a_request_timeout_as_good_as_none_keeps_an_entry_for_a_hundred_years() {
        let two_minutes = Duration::from_secs(120);
        assert_eq!(
            deleted_principal_revocation(two_minutes),
            TimeDelta::minutes(61 + 2 * 2)
        );
        for endless in [36_500 * 24 * 60 * 60, i64::MAX.unsigned_abs(), u64::MAX] {
            assert_eq!(
                deleted_principal_revocation(Duration::from_secs(endless)),
                LONGEST_REVOCATION,
                "{endless} seconds"
            );
        }
    }

    /// The first call after the list's server restarted may be one that
    /// issues a token. The client would take a 401 for a token that it has
    /// just been given for the end of its session.
    #[tokio::test]
    async fn a_token_works_at_once_though_the_list_had_yet_to_begin() {
        let callers = Callers::new().await;
        for flow in FLOWS.into_iter().chain([PASSWORD_CHANGE]) {
            let use_cases = callers.harness.with_revocations_restarted();

            let token = callers.token(&use_cases, flow).await.expect(flow);

            let actor = use_cases.authenticate.execute(&token).await;
            assert!(actor.is_ok(), "{flow}: its token is refused");
            let old = use_cases
                .authenticate
                .execute(&callers.ada.access_token)
                .await;
            assert!(old.is_err(), "{flow}: a token of before the restart works");
        }
    }

    /// Requests fail while the list cannot answer, but nobody is kept from
    /// signing in for when it does. The change of a password says that it
    /// failed then, as each flow does that ends sessions (ADR 0093).
    #[tokio::test]
    async fn a_token_is_issued_though_the_list_cannot_answer() {
        let callers = Callers::new().await;
        let use_cases = callers.harness.with_revocations_unreachable();
        for flow in FLOWS {
            let token = callers.token(&use_cases, flow).await.expect(flow);

            let later = callers.harness.works(&token).await;
            assert!(later, "{flow}: its token is refused once the list answers");
        }
    }
}
