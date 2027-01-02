use async_trait::async_trait;
use features_domain::{ChangeLog, FeatureError, FeatureState, FeatureStore, Rollout};
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, Timestamp};
use platform::database::{CommonRead, Database, PgTimestamp, list_changes, record_change};
use uuid::Uuid;

/// The module's records of changes (ADR 0049).
const CHANGES: &str = "features.changes";

/// [`FeatureStore`] backed by the `features.rollouts` table, and
/// [`ChangeLog`] by `features.changes`.
///
/// Every rollout is read from the writer, lists included: turning a
/// feature off must apply from the next request, on every instance, as a
/// change to a policy does, so no read may lag behind it. Only the records
/// of changes are read from the reader.
#[derive(Debug, Clone)]
pub struct PgFeatureStore {
    db: Database,
    /// What each request asks that needs a feature.
    rollouts: CommonRead,
}

impl PgFeatureStore {
    pub fn new(db: impl Into<Database>) -> Self {
        Self {
            db: db.into(),
            rollouts: CommonRead::new("which features are on"),
        }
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
    #[sqlx(try_from = "PgTimestamp")]
    updated_at: Timestamp,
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
        let query = sqlx::query_as::<_, RolloutRow>(concat!(
            "SELECT ",
            columns!(),
            " FROM features.rollouts WHERE feature = $1"
        ))
        .bind(name);
        // One at most: a feature has one rollout.
        let mut rows = self.rollouts.fetch_all(self.db.writer(), query).await?;
        rows.pop().map(RolloutRow::into_state).transpose()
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

    async fn save(
        &self,
        state: &FeatureState,
        read: Option<Timestamp>,
        change: &Change,
    ) -> Result<(), AppError> {
        // No rollout was set at a time that Postgres holds no row of, and
        // it would refuse to compare with one: only a client could make up
        // such a version, before 4714 BC.
        if read.is_some_and(|read| !PgTimestamp::holds(read)) {
            return Err(FeatureError::ChangedConcurrently.into());
        }
        let users: Vec<Uuid> = state.rollout.users().iter().copied().collect();
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        match read {
            None => {
                sqlx::query(concat!(
                    "INSERT INTO features.rollouts (",
                    columns!(),
                    ", id) VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (feature) DO UPDATE \
                     SET everyone = EXCLUDED.everyone, percent = EXCLUDED.percent, \
                     users = EXCLUDED.users, updated_at = EXCLUDED.updated_at, \
                     updated_by = EXCLUDED.updated_by"
                ))
                .bind(&state.name)
                .bind(state.rollout.everyone())
                .bind(i16::from(state.rollout.percent()))
                .bind(users)
                .bind(PgTimestamp::from(state.updated_at))
                .bind(state.updated_by)
                // The row's key, made with its first rollout and kept after
                // (ADR 0028): a rollout is found by its feature.
                .bind(Uuid::now_v7())
                .execute(&mut *tx)
                .await
                .map_err(AppError::internal)?;
            }
            Some(read) => {
                // Only while the row still holds the rollout that was read,
                // so that a change decided on it never overwrites one made
                // since, by an admin or by erasing a user. Of two such
                // changes at once, the second waits for the first's lock
                // on the row, then finds it set at another time.
                let result = sqlx::query(
                    "UPDATE features.rollouts \
                     SET everyone = $2, percent = $3, users = $4, updated_at = $5, \
                     updated_by = $6 \
                     WHERE feature = $1 AND updated_at = $7",
                )
                .bind(&state.name)
                .bind(state.rollout.everyone())
                .bind(i16::from(state.rollout.percent()))
                .bind(users)
                .bind(PgTimestamp::from(state.updated_at))
                .bind(state.updated_by)
                .bind(PgTimestamp::from(read))
                .execute(&mut *tx)
                .await
                .map_err(AppError::internal)?;
                if result.rows_affected() == 0 {
                    // Set again since it was read, or never set. Nothing
                    // changed, and nothing is recorded: the transaction
                    // rolls back as it is dropped.
                    return Err(FeatureError::ChangedConcurrently.into());
                }
            }
        }
        record_change(&mut tx, CHANGES, change).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(())
    }

    async fn forget_user(&self, user_id: Uuid, at: Timestamp) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE features.rollouts \
             SET users = array_remove(users, $1), updated_at = $2, updated_by = NULL \
             WHERE $1 = ANY (users)",
        )
        .bind(user_id)
        .bind(PgTimestamp::from(at))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }
}

#[async_trait]
impl ChangeLog for PgFeatureStore {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        list_changes(self.db.reader(), CHANGES, filter, &page).await
    }
}
