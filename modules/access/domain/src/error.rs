use std::error::Error;

use kernel::AppError;

/// Everything that can go wrong in the access domain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccessError {
    #[error(
        "role names are 1 to 63 lower-case letters, digits and underscores, starting with a letter"
    )]
    InvalidRoleName,
    #[error(
        "group names are 1 to 63 lower-case letters, digits and underscores, starting with a letter"
    )]
    InvalidGroupName,
    #[error("policy names are 1 to 128 letters, digits and +=,.@_-, and not dots alone")]
    InvalidPolicyName,
    /// The reason says where the document is wrong and how.
    #[error("invalid policy document: {0}")]
    InvalidPolicy(String),
    #[error(
        "descriptions are at most 1000 characters, with no control character but line breaks and tabs"
    )]
    InvalidDescription,
    #[error("role not found")]
    UnknownRole,
    #[error("policy not found")]
    UnknownPolicy,
    #[error("user not found")]
    UnknownUser,
    #[error("service account not found")]
    UnknownServiceAccount,
    #[error("no user or service account has this id")]
    UnknownPrincipal,
    #[error("group not found")]
    UnknownGroup,
    #[error("built-in roles cannot be changed or deleted; create your own role instead")]
    BuiltInRole,
    /// As [`BuiltInRole`](Self::BuiltInRole), with its code, for one that is
    /// gone, since somebody deleted it from the database (ADR 0182).
    #[error(
        "this role ships with the code, and is gone: an operator makes it again, with the command \
         `attach-policy <role> <policy>`"
    )]
    BuiltInRoleIsGone,
    #[error("built-in policies change with the code; create your own policy instead")]
    BuiltInPolicy,
    #[error(
        "every signed-in user holds authenticated, every service account service, and every anonymous caller anonymous; nobody can be given or lose them"
    )]
    ImplicitRole,
    #[error("the policy is attached to a role, a group or a user; detach it first")]
    PolicyInUse,
    /// Another request created or deleted a role, a policy or a group of this
    /// name between this one's lookup and its write: its id is not this one's,
    /// or nothing is called so any more. Or another server, as it started,
    /// wrote a built-in between the two.
    #[error("another request created, changed or deleted it at the same moment; try again")]
    ChangedConcurrently,
    /// For `clear-grants`, as those below.
    #[error("the row counts, so change what it holds over the API")]
    RowCounts,
    /// As [`RowCounts`](Self::RowCounts), with its code, for a row that would
    /// not count if only signed ones did.
    #[error(
        "every row counts while APP_ENCRYPTION is `both` or `off`, this one too, so nothing was \
         taken away. Take what should not be there away over the API, which works now, and then \
         have `keys rotate access` sign every row as it is, while it is `both`. Or set it to \
         `on`, and clear what does not count then"
    )]
    EveryRowCounts,
    #[error("there is no such row, and nothing on a list that it would sign")]
    NoSuchRow,
    /// For a start as well, where the row of a built-in policy does not count.
    #[error(
        "another row has the name that this one is to have, or this one has a built-in role's: \
         give each its own name again first, with SQL"
    )]
    NameTaken,
    #[error("a built-in role that this release does not ship: use the release that does")]
    OfAnotherRelease,
}

const CHANGED_CONCURRENTLY: &str = "access.changed_concurrently";
const NAME_TAKEN: &str = "access.name_taken";
const UNKNOWN_POLICY: &str = "access.unknown_policy";
const UNKNOWN_ROLE: &str = "access.unknown_role";

impl AccessError {
    /// Whether `error`, from the write of a role or a policy that was read
    /// just before it, says that another writer came first, so that what the
    /// write was decided on no longer holds: its name or its id is taken, or
    /// it has changed, or the policy to attach to it is gone, or the role to
    /// attach it to.
    pub fn another_came_first(error: &AppError) -> bool {
        [CHANGED_CONCURRENTLY, UNKNOWN_POLICY, UNKNOWN_ROLE].contains(&error.code())
    }

    /// Whether `error` is [`NameTaken`](Self::NameTaken): somebody gave the
    /// name that a row is to have to another one.
    pub fn name_is_taken(error: &AppError) -> bool {
        error.code() == NAME_TAKEN
    }
}

/// Why a repository gives nothing for a role, a policy, a group, or what a
/// principal holds: it is stored, and nothing shows that this module wrote
/// it, so it counts for nothing (ADR 0182). Its message names the row.
///
/// Callers get an internal error, which is no mistake of theirs, and the log
/// has this as its cause. It is no missing one: what it says may be what
/// somebody may not do.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct DoesNotCount(Box<dyn Error + Send + Sync>);

impl DoesNotCount {
    /// `why` names the row, and shows nothing of what it holds.
    pub fn new(why: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self(why.into())
    }

    /// Whether `error` is there because of one.
    pub fn caused(error: &AppError) -> bool {
        error.source().is_some_and(|source| source.is::<Self>())
    }
}

impl From<DoesNotCount> for AppError {
    fn from(why: DoesNotCount) -> Self {
        Self::internal(why)
    }
}

/// Where the module's error codes are defined. Codes are part of the API:
/// never change one that has shipped.
impl From<AccessError> for AppError {
    fn from(err: AccessError) -> Self {
        let message = err.to_string();
        match err {
            AccessError::InvalidRoleName => {
                AppError::validation("access.invalid_role_name", message)
            }
            AccessError::InvalidGroupName => {
                AppError::validation("access.invalid_group_name", message)
            }
            AccessError::InvalidPolicyName => {
                AppError::validation("access.invalid_policy_name", message)
            }
            AccessError::InvalidPolicy(_) => AppError::validation("access.invalid_policy", message),
            AccessError::InvalidDescription => {
                AppError::validation("access.invalid_description", message)
            }
            AccessError::UnknownRole => AppError::not_found(UNKNOWN_ROLE, message),
            AccessError::UnknownPolicy => AppError::not_found(UNKNOWN_POLICY, message),
            AccessError::UnknownUser => AppError::not_found("access.unknown_user", message),
            AccessError::UnknownServiceAccount => {
                AppError::not_found("access.unknown_service_account", message)
            }
            AccessError::UnknownPrincipal => {
                AppError::not_found("access.unknown_principal", message)
            }
            AccessError::UnknownGroup => AppError::not_found("access.unknown_group", message),
            AccessError::BuiltInRole | AccessError::BuiltInRoleIsGone => {
                AppError::conflict("access.built_in_role", message)
            }
            AccessError::BuiltInPolicy => AppError::conflict("access.built_in_policy", message),
            AccessError::ImplicitRole => AppError::validation("access.implicit_role", message),
            AccessError::PolicyInUse => AppError::conflict("access.policy_in_use", message),
            AccessError::ChangedConcurrently => AppError::conflict(CHANGED_CONCURRENTLY, message),
            AccessError::RowCounts | AccessError::EveryRowCounts => {
                AppError::conflict("access.row_counts", message)
            }
            AccessError::NoSuchRow => AppError::not_found("access.no_such_row", message),
            AccessError::NameTaken => AppError::conflict(NAME_TAKEN, message),
            AccessError::OfAnotherRelease => {
                AppError::conflict("access.of_another_release", message)
            }
        }
    }
}
