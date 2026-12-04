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
        }
    }
}
