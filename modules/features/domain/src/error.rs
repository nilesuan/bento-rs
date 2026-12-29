use kernel::AppError;

use crate::Rollout;

/// Everything that can go wrong in the features domain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FeatureError {
    #[error("no feature has that name")]
    UnknownFeature,
    #[error("percent must be from 0 to 100")]
    InvalidPercent,
    #[error(
        "a rollout can name at most {} users; for more, use a percentage",
        Rollout::MAX_USERS
    )]
    TooManyUsers,
    /// It would look on, and be off for the system, which does what it is
    /// for (ADR 0171).
    #[error("this feature is on for everyone or for no one: leave out percent and users")]
    AllOrNothing,
    /// The rollout was set again after the change's client read it, by an
    /// admin or by erasing a deleted user: saving the change would undo
    /// that (ADR 0083).
    #[error("the rollout changed after this version of it was read; read it again")]
    ChangedConcurrently,
    #[error("this is not a version that a rollout's answer gave")]
    InvalidVersion,
}

/// Where the module's error codes are defined. Codes are part of the API:
/// never change one that has shipped.
impl From<FeatureError> for AppError {
    fn from(err: FeatureError) -> Self {
        let message = err.to_string();
        match err {
            FeatureError::UnknownFeature => {
                AppError::not_found("features.unknown_feature", message)
            }
            FeatureError::InvalidPercent => {
                AppError::validation("features.invalid_percent", message)
            }
            FeatureError::TooManyUsers => AppError::validation("features.too_many_users", message),
            FeatureError::AllOrNothing => AppError::validation("features.all_or_nothing", message),
            FeatureError::ChangedConcurrently => {
                AppError::conflict("features.changed_concurrently", message)
            }
            FeatureError::InvalidVersion => {
                AppError::validation("features.invalid_version", message)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use kernel::ErrorKind;

    use super::*;

    #[test]
    fn feature_errors_keep_their_api_kind_code_and_message() {
        let cases = [
            (
                FeatureError::UnknownFeature,
                ErrorKind::NotFound,
                "features.unknown_feature",
                "no feature has that name",
            ),
            (
                FeatureError::InvalidPercent,
                ErrorKind::Validation,
                "features.invalid_percent",
                "percent must be from 0 to 100",
            ),
            (
                FeatureError::TooManyUsers,
                ErrorKind::Validation,
                "features.too_many_users",
                "a rollout can name at most 1000 users; for more, use a percentage",
            ),
            (
                FeatureError::AllOrNothing,
                ErrorKind::Validation,
                "features.all_or_nothing",
                "this feature is on for everyone or for no one: leave out percent and users",
            ),
            (
                FeatureError::ChangedConcurrently,
                ErrorKind::Conflict,
                "features.changed_concurrently",
                "the rollout changed after this version of it was read; read it again",
            ),
            (
                FeatureError::InvalidVersion,
                ErrorKind::Validation,
                "features.invalid_version",
                "this is not a version that a rollout's answer gave",
            ),
        ];

        for (error, kind, code, message) in cases {
            let app_error = AppError::from(error);

            assert_eq!(app_error.kind(), kind, "{code}");
            assert_eq!(app_error.code(), code);
            assert_eq!(app_error.message(), message, "{code}");
        }
    }
}
