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
    #[error("built-in policies change with the code; create your own policy instead")]
    BuiltInPolicy,
    #[error(
        "every signed-in user holds authenticated, every service account service, and every anonymous caller anonymous; nobody can be given or lose them"
    )]
    ImplicitRole,
    #[error("the policy is attached to a role, a group or a user; detach it first")]
    PolicyInUse,
    /// Another request created a role, a policy or a group of this name
    /// between this one's lookup and its write: its id is not this one's.
    /// Or another server, as it started, wrote a built-in between the two.
    #[error("another request created one of this name at the same moment; try again")]
    ChangedConcurrently,
}

const CHANGED_CONCURRENTLY: &str = "access.changed_concurrently";
const UNKNOWN_POLICY: &str = "access.unknown_policy";

impl AccessError {
    /// Whether `error`, from the write of a role or a policy that was read
    /// just before it, says that another writer came first, so that what the
    /// write was decided on no longer holds: its name or its id is taken, or
    /// it has changed, or a policy to attach to it is gone.
    pub fn another_came_first(error: &AppError) -> bool {
        [CHANGED_CONCURRENTLY, UNKNOWN_POLICY].contains(&error.code())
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
            AccessError::UnknownRole => AppError::not_found("access.unknown_role", message),
            AccessError::UnknownPolicy => AppError::not_found(UNKNOWN_POLICY, message),
            AccessError::UnknownUser => AppError::not_found("access.unknown_user", message),
            AccessError::UnknownServiceAccount => {
                AppError::not_found("access.unknown_service_account", message)
            }
            AccessError::UnknownPrincipal => {
                AppError::not_found("access.unknown_principal", message)
            }
            AccessError::UnknownGroup => AppError::not_found("access.unknown_group", message),
            AccessError::BuiltInRole => AppError::conflict("access.built_in_role", message),
            AccessError::BuiltInPolicy => AppError::conflict("access.built_in_policy", message),
            AccessError::ImplicitRole => AppError::validation("access.implicit_role", message),
            AccessError::PolicyInUse => AppError::conflict("access.policy_in_use", message),
            AccessError::ChangedConcurrently => AppError::conflict(CHANGED_CONCURRENTLY, message),
        }
    }
}
