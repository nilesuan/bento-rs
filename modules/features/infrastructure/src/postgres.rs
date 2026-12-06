use async_trait::async_trait;
use chrono::{DateTime, Utc};
use features_domain::{FeatureState, FeatureStore, Rollout};
use kernel::AppError;
use platform::database::Database;
use uuid::Uuid;

/// [`FeatureStore`] backed by the `features.rollouts` table.
///
/// Everything is read from the writer, lists included: turning a feature
/// off must apply from the next request, on every instance, as a change to
/// a policy does, so no read may lag behind it.
#[derive(Debug, Clone)]
pub struct PgFeatureStore {
    db: Database,
}

impl PgFeatureStore {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

/// The columns, in the order [`RolloutRow`] reads them.
macro_rules! columns {
    () => {
        "feature, everyone, percent, users, updated_at, updated_by"
    };
}

#[derive(sqlx::FromRow)]
struct RolloutRow {
    feature: String,
    everyone: bool,
    percent: i16,
    users: Vec<Uuid>,
    updated_at: DateTime<Utc>,
    updated_by: Option<Uuid>,
}

impl RolloutRow {
    fn into_state(self) -> Result<FeatureState, AppError> {
        let corrupt = || {
            AppError::internal(format!(
                "features.rollouts row {} has an invalid rollout",
                self.feature
            ))
        };
        let percent = u8::try_from(self.percent).map_err(|_| corrupt())?;
        let rollout = Rollout::new(self.everyone, percent, self.users.iter().copied())
            .map_err(|_| corrupt())?;
        Ok(FeatureState {
            name: self.feature,
            rollout,
            updated_at: self.updated_at,
            updated_by: self.updated_by,
        })
    }
}

#[async_trait]
impl FeatureStore for PgFeatureStore {
    async fn find(&self, name: &str) -> Result<Option<FeatureState>, AppError> {
        sqlx::query_as::<_, RolloutRow>(concat!(
            "SELECT ",
            columns!(),
            " FROM features.rollouts WHERE feature = $1"
        ))
        .bind(name)
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(RolloutRow::into_state)
        .transpose()
    }

    async fn list(&self) -> Result<Vec<FeatureState>, AppError> {
        sqlx::query_as::<_, RolloutRow>(concat!(
            "SELECT ",
            columns!(),
            " FROM features.rollouts ORDER BY feature"
        ))
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(RolloutRow::into_state)
        .collect()
    }

    async fn save(&self, state: &FeatureState) -> Result<(), AppError> {
        let users: Vec<Uuid> = state.rollout.users().iter().copied().collect();
        sqlx::query(concat!(
            "INSERT INTO features.rollouts (",
            columns!(),
            ", id) VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (feature) DO UPDATE SET \
             everyone = EXCLUDED.everyone, percent = EXCLUDED.percent, users = EXCLUDED.users, \
             updated_at = EXCLUDED.updated_at, updated_by = EXCLUDED.updated_by"
        ))
        .bind(&state.name)
        .bind(state.rollout.everyone())
        .bind(i16::from(state.rollout.percent()))
        .bind(users)
        .bind(state.updated_at)
        .bind(state.updated_by)
        // The row's key, made with its first rollout and kept after
        // (ADR 0028): a rollout is found by its feature.
        .bind(Uuid::now_v7())
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn forget_user(&self, user_id: Uuid, at: DateTime<Utc>) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE features.rollouts \
             SET users = array_remove(users, $1), updated_at = $2, updated_by = NULL \
             WHERE $1 = ANY (users)",
        )
        .bind(user_id)
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }
}
