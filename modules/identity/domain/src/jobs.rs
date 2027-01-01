//! The jobs the identity module queues (`kernel::Jobs`), and runs with its
//! handlers in `identity-application`. See `kernel::JobKind`.

use kernel::{JobKind, TimeDelta, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Lists the access tokens of sessions that a flow ended when the list of
/// revoked tokens could not list them as the request ran, as when its
/// server refuses the list's script, or answers too slowly to list them
/// all within [`LISTING_BUDGET`] (ADR 0093): a sign-out, of one session or
/// of every other, a reused refresh token, a password reset, a change of
/// password, an address that an operator corrected, the revocation of a
/// client secret. Its payload is a [`RevocationToList`].
///
/// While the list refuses, it is tried again until the revocation's
/// entries would have expired, an hour and a minute after the flow failed
/// to list them; its first try after that succeeds without writing, since
/// every token they refuse has expired too. That try may come up to an
/// hour later, since the tries are then up to an hour apart: about two
/// hours after the revocation at most. Under the jobs' waits, 15 seconds
/// after the first failed try, twice as long after each that follows, up
/// to an hour, each cut by up to half, the tenth try comes at least 61
/// minutes and 56 seconds after the first, and the twelfth at least 2
/// hours, 1 minute and 59 seconds after it, which is at least an hour and
/// 59 seconds after the entries would have expired: so a job ends, listed
/// or with nothing left to list, before it runs out of tries, and never
/// waits dead for an admin, even on a worker whose clock is up to an hour
/// behind the flow's.
///
/// Once another run of the list's server answers, as after a restart, a
/// failover or a restore, the list begins again (ADRs 0099 and 0231), and refuses the
/// tokens of every job queued before, as it refuses every token issued
/// before it began: such a job lists them all the same, which does no harm.
pub const LIST_REVOKED_TOKENS: JobKind =
    JobKind::new("identity:ListRevokedTokens").with_max_attempts(12);

/// The most sessions that one `identity:ListRevokedTokens` job carries: a
/// password reset, a change of password, a corrected address, or a sign-out
/// of every other session, that ends more queues one job for each 100.
///
/// A try must list them all within the kind's timeout, 60 seconds, since a
/// try that is cut off is tried again from the first session. The list in
/// Redis writes one session a command, and each command may take up to the
/// cache's timeout, half a second, on a server that is slow but answers:
/// 100 take 50 seconds at most, as a test of `RedisRevokedTokens` checks.
/// The last entry that a try writes then outlasts the job's
/// [`until`](RevocationToList::until) by up to those 50 seconds, and by
/// however far the worker's clock is behind the flow's. At some 40 bytes a
/// session, the payload stays well within the 64 KiB that a job may
/// carry.
pub const SESSIONS_PER_JOB: usize = 100;

/// The time that a flow spends listing the sessions it ended, as its
/// request runs: 5 seconds. It lists them [`SESSIONS_PER_LISTING`] at a
/// time, reads the clock between two, and lists no more once this much
/// time has passed since it began: it queues jobs for the rest, and fails,
/// as when the list fails (ADR 0093).
///
/// Without it, a list that is slow but answers each command within the
/// cache's timeout, half a second, could keep a password reset that ends
/// many sessions listing past the request's timeout, 30 seconds by
/// default, which drops the request: no job is queued, nothing is logged,
/// and the tokens of the sessions not listed yet work until they expire.
/// The sessions under way as this time runs out still take theirs, 5
/// seconds at most ([`SESSIONS_PER_LISTING`]), so a flow lists for 10
/// seconds at most: a third of that default, which leaves the rest for
/// the flow's own work, such as a reset's hash and its three writes, each
/// of which may wait up to 5 seconds for a database connection, for what
/// the server asks its cache server before the flow, such as the request's
/// count, up to 2.5 seconds each (ADR 0084), and for queueing the jobs.
pub const LISTING_BUDGET: TimeDelta = TimeDelta::seconds(5);

/// How many sessions a flow lists at a time, within [`LISTING_BUDGET`]:
/// 10. The list in Redis writes one session a command, each within the
/// cache's timeout, half a second, so the 10 take 5 seconds at most, and
/// fit in the budget, as a test of `RedisRevokedTokens` checks: a flow
/// lists the first 10 however slow the server's answers, and passes its
/// budget by 5 seconds at most. Where they wait behind other commands for
/// longer than that, the list fails, and a job lists them.
pub const SESSIONS_PER_LISTING: usize = 10;

/// Emails a link to reset the password to the user whose id its payload, a
/// [`PasswordResetToSend`], carries, and ends where no user has the id. A
/// request for a reset queues one for every address, whether an account has
/// it or not, so that it takes as long, and fails as it would, for each
/// (ADR 0146).
///
/// A try makes a new link, so a job that runs twice may send two, and each
/// works.
pub const SEND_PASSWORD_RESET: JobKind = JobKind::new("identity:SendPasswordReset");

/// Every kind of job the module runs, for `framework` to collect.
pub const JOBS: &[JobKind] = &[LIST_REVOKED_TOKENS, SEND_PASSWORD_RESET];

/// What an `identity:SendPasswordReset` job carries: an id, never the
/// address that was asked for, which anyone may type and may be anyone's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordResetToSend {
    /// The user who has the address, or a new id, which no user has, where
    /// nobody has the address.
    pub user_id: Uuid,
}

/// What an `identity:ListRevokedTokens` job carries: ids and times only,
/// never a token, a secret, a hash of one or an address, since payloads
/// wait in the queue, and admins read those of the jobs that die.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevocationToList {
    /// The flow that revoked them, or that found them revoked, for the
    /// logs, as [`RevocationFlow::as_str`] names it. Text rather than the
    /// enum, so that a worker of a release that does not know a flow still
    /// lists its sessions.
    pub flow: String,
    /// The user or service account whose tokens they are, for the logs.
    pub principal: Uuid,
    /// The sessions whose access tokens are refused: for a client secret,
    /// its id, which the tokens that it bought carry as their session.
    pub sessions: Vec<Uuid>,
    /// A revocation's time, an hour and a minute, from when the flow's
    /// write to the list failed, or its [`LISTING_BUDGET`] ran out: when
    /// the entries it did not write would have expired, had they been
    /// written then. A try reads what is left of it once, as it begins, and
    /// lists each session for that, and nothing once it has come. Each
    /// entry's time runs from its own write, so on a slow server an entry
    /// that a try writes late outlasts it by as long as the try took to
    /// reach it: about 50 seconds at most, for [`SESSIONS_PER_JOB`]
    /// sessions at the cache's timeout, half a second a command; and by
    /// however far the worker's clock is behind the flow's, as below.
    /// Neither refuses more tokens: the sessions have ended, and issue
    /// none.
    ///
    /// It is set on the flow's clock, and what is left of it is read on
    /// the worker's, so a late entry ends later by as much as the worker's
    /// clock is behind the flow's, though never more than a revocation's
    /// time after its write, and sooner by as much as it is ahead. A token
    /// works longer by as much as the clock that signed it is ahead of the
    /// one that checks it: those two differences together must stay under
    /// the minute that a revocation outlasts an access token's longest life
    /// (ADR 0093).
    pub until: Timestamp,
}

/// The flows that end sessions and list their access tokens, and so may
/// queue an `identity:ListRevokedTokens` job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RevocationFlow {
    /// A user signed out.
    SignOut,
    /// A user signed out of every session but the one they asked from.
    SignOutOthers,
    /// A refresh token, or the code that an app got, came back after it was
    /// used: someone has a copy.
    RefreshTokenReuse,
    /// A user set a new password with a reset link, which signs them out
    /// everywhere.
    PasswordReset,
    /// A signed-in user changed their password, which ends every session of
    /// theirs and begins a new one (ADR 0155).
    PasswordChange,
    /// An operator gave a user another address, which ends every session of
    /// theirs (ADR 0186).
    AddressCorrection,
    /// A client secret was revoked, and the tokens it bought with it.
    ClientSecretRevocation,
    /// An app was disconnected from an account.
    DisconnectApp,
}

impl RevocationFlow {
    /// Its name in logs and payloads.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SignOut => "sign_out",
            Self::SignOutOthers => "sign_out_others",
            Self::RefreshTokenReuse => "refresh_token_reuse",
            Self::PasswordReset => "password_reset",
            Self::PasswordChange => "password_change",
            Self::AddressCorrection => "address_correction",
            Self::ClientSecretRevocation => "client_secret_revocation",
            Self::DisconnectApp => "disconnect_app",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_reset_carries_an_id_alone() {
        let user_id = Uuid::from_u128(1);
        let asked = PasswordResetToSend { user_id };

        let json = serde_json::to_string(&asked).unwrap();

        assert_eq!(json, format!(r#"{{"userId":"{user_id}"}}"#));
        assert_eq!(
            serde_json::from_str::<PasswordResetToSend>(&json).unwrap(),
            asked
        );
    }

    #[test]
    fn a_payload_holds_ids_and_times_in_camel_case() {
        let principal = Uuid::from_u128(1);
        let session = Uuid::from_u128(2);
        let revocation = RevocationToList {
            flow: RevocationFlow::SignOut.as_str().to_owned(),
            principal,
            sessions: vec![session],
            until: "2026-12-23T01:01:00Z".parse().unwrap(),
        };

        let json = serde_json::to_string(&revocation).unwrap();

        assert_eq!(
            json,
            format!(
                r#"{{"flow":"sign_out","principal":"{principal}","sessions":["{session}"],"until":"2026-12-23T01:01:00Z"}}"#
            )
        );
        assert_eq!(
            serde_json::from_str::<RevocationToList>(&json).unwrap(),
            revocation
        );
    }
}
