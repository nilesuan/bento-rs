use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeAndId, TimeDelta, Timestamp};
use platform::database::{Database, PgTimestamp, list_changes, push_page, record_change};
use sqlx::{QueryBuilder, postgres::types::PgInterval};
use users_domain::{
    ChangeLog, Email, Erasure, Erasures, LastPass, User, UserError, UserId, UserName,
    UserRepository,
};
use uuid::Uuid;

/// The module's records of changes (ADR 0049).
const CHANGES: &str = "users.changes";

/// [`UserRepository`] backed by the `users.users` table, [`ChangeLog`] by
/// `users.changes`, and [`Erasures`] by `users.erasures`.
#[derive(Debug, Clone)]
pub struct PgUserRepository {
    db: Database,
}

impl PgUserRepository {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: Uuid,
    email: String,
    name: String,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
}

impl UserRow {
    /// Rows are validated on the way in, and an address and a name are read
    /// as any release may have stored them, so a row that does not parse is
    /// corrupt: an internal error, not the caller's fault.
    fn into_user(self) -> Result<User, AppError> {
        let corrupt = |field: &str| {
            AppError::internal(format!(
                "users.users row {} has an invalid {field}",
                self.id
            ))
        };
        let email = Email::from_stored(&self.email).map_err(|_| corrupt("email"))?;
        let name = UserName::from_stored(&self.name).map_err(|_| corrupt("name"))?;
        Ok(User::restore(
            UserId::from_uuid(self.id),
            email,
            name,
            self.created_at,
        ))
    }
}

#[async_trait]
impl UserRepository for PgUserRepository {
    async fn insert(&self, user: &User) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO users.users (id, email, name, created_at) VALUES ($1, $2, $3, $4)",
        )
        .bind(user.id().as_uuid())
        .bind(user.email().as_str())
        .bind(user.name().as_str())
        .bind(PgTimestamp::from(user.created_at()))
        .execute(self.db.writer())
        .await
        .map_err(|err| match unique_violation(&err) {
            // The other unique constraint is the email's.
            Some(constraint) if constraint != "users_pkey" => UserError::EmailTaken.into(),
            _ => AppError::internal(err),
        })?;
        Ok(())
    }

    async fn find_by_id(&self, id: UserId) -> Result<Option<User>, AppError> {
        sqlx::query_as::<_, UserRow>(
            "SELECT id, email, name, created_at FROM users.users WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(UserRow::into_user)
        .transpose()
    }

    async fn among(&self, ids: &[UserId]) -> Result<Vec<UserId>, AppError> {
        let ids: Vec<Uuid> = ids.iter().map(|id| id.as_uuid()).collect();
        let users = sqlx::query_scalar("SELECT id FROM users.users WHERE id = ANY($1)")
            .bind(ids)
            .fetch_all(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(users.into_iter().map(UserId::from_uuid).collect())
    }

    async fn find_by_email(&self, email: &Email) -> Result<Option<User>, AppError> {
        sqlx::query_as::<_, UserRow>(
            "SELECT id, email, name, created_at FROM users.users WHERE email = $1",
        )
        .bind(email.as_str())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(UserRow::into_user)
        .transpose()
    }

    // From the reader: a list may lag a moment behind the writes.
    async fn list(&self, page: PageRequest) -> Result<Page<User>, AppError> {
        let mut query = QueryBuilder::new("SELECT id, email, name, created_at FROM users.users");
        push_page(&mut query, &page, ("created_at", "id"), false)?;
        let users = query
            .build_query_as::<UserRow>()
            .fetch_all(self.db.reader())
            .await
            .map_err(AppError::internal)?;
        page.try_page(users, UserRow::into_user, sort_key)
    }

    async fn delete(&self, id: UserId, change: &Change) -> Result<bool, AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let result = sqlx::query("DELETE FROM users.users WHERE id = $1")
            .bind(id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        let deleted = result.rows_affected() > 0;
        if deleted {
            record_change(&mut tx, CHANGES, change).await?;
        }
        tx.commit().await.map_err(AppError::internal)?;
        Ok(deleted)
    }
}

#[async_trait]
impl ChangeLog for PgUserRepository {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        list_changes(self.db.reader(), CHANGES, filter, &page).await
    }
}

#[async_trait]
impl Erasures for PgUserRepository {
    async fn begin_erasure(
        &self,
        id: UserId,
        erasure: Uuid,
        at: Timestamp,
        pass: Option<Uuid>,
    ) -> Result<Uuid, AppError> {
        // On a conflict, the update locks the row and returns it, though a
        // deletion that began at once committed it after this statement
        // began, where DO NOTHING would return none. It leaves an erasure
        // that has not ended as it is, but for `pass`, which takes the place
        // of a latest last pass only once a first pass has succeeded, and
        // replaces one that has ended: each expression reads the row as it
        // was.
        let (begun,): (Uuid,) = sqlx::query_as(
            "INSERT INTO users.erasures (user_id, erasure_id, begun_at, latest_pass) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (user_id) DO UPDATE SET \
             erasure_id = CASE WHEN users.erasures.ended_at IS NULL \
             THEN users.erasures.erasure_id ELSE EXCLUDED.erasure_id END, \
             first_pass_done = users.erasures.first_pass_done \
             AND users.erasures.ended_at IS NULL, \
             latest_pass = CASE WHEN users.erasures.ended_at IS NOT NULL \
             THEN EXCLUDED.latest_pass \
             WHEN users.erasures.latest_pass IS NULL OR users.erasures.first_pass_done \
             THEN COALESCE(EXCLUDED.latest_pass, users.erasures.latest_pass) \
             ELSE users.erasures.latest_pass END, \
             begun_at = CASE WHEN users.erasures.ended_at IS NULL \
             THEN users.erasures.begun_at ELSE EXCLUDED.begun_at END, \
             ended_at = NULL \
             RETURNING erasure_id",
        )
        .bind(id.as_uuid())
        .bind(erasure)
        .bind(PgTimestamp::from(at))
        .bind(pass)
        .fetch_one(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(begun)
    }

    // From the writer: a pass that read a lagging copy could erase after
    // the erasure has ended.
    async fn erasure(&self, id: UserId) -> Result<Option<Erasure>, AppError> {
        let row: Option<(Uuid, bool, Option<Uuid>, bool)> = sqlx::query_as(
            "SELECT erasure_id, first_pass_done, latest_pass, ended_at IS NOT NULL \
             FROM users.erasures WHERE user_id = $1",
        )
        .bind(id.as_uuid())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(
            row.map(|(id, first_pass_done, latest_pass, ended)| Erasure {
                id,
                first_pass_done,
                latest_pass,
                ended,
            }),
        )
    }

    async fn set_latest_pass(
        &self,
        id: UserId,
        erasure: Uuid,
        pass: Uuid,
        first_pass_done: bool,
    ) -> Result<bool, AppError> {
        let set = sqlx::query(
            "UPDATE users.erasures \
             SET latest_pass = $3, first_pass_done = first_pass_done OR $4 \
             WHERE user_id = $1 AND erasure_id = $2 AND ended_at IS NULL",
        )
        .bind(id.as_uuid())
        .bind(erasure)
        .bind(pass)
        .bind(first_pass_done)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(set.rows_affected() > 0)
    }

    // The database's clock, which every instance shares, as the moment the
    // row ends: `clock_timestamp()`, not the statement's start, which a
    // wait for the row's lock would put earlier, and the id would be freed
    // sooner.
    async fn end_erasure(&self, id: UserId, pass: LastPass) -> Result<bool, AppError> {
        let query = match pass {
            LastPass::Named(pass) => sqlx::query(
                "UPDATE users.erasures SET ended_at = clock_timestamp() \
                 WHERE user_id = $1 AND ended_at IS NULL \
                 AND latest_pass = $2 AND first_pass_done",
            )
            .bind(id.as_uuid())
            .bind(pass),
            // Postgres holds no time before 4714 BC, and refuses one bound
            // to a query: no erasure began before it.
            LastPass::Unnamed(due) if !PgTimestamp::holds(due) => return Ok(false),
            LastPass::Unnamed(due) => sqlx::query(
                "UPDATE users.erasures SET ended_at = clock_timestamp() \
                 WHERE user_id = $1 AND ended_at IS NULL AND latest_pass IS NULL \
                 AND begun_at < $2",
            )
            .bind(id.as_uuid())
            .bind(PgTimestamp::from(due)),
        };
        let ended = query
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(ended.rows_affected() > 0)
    }

    // From the writer, by the database's clock: `now()`, the statement's
    // start, no later than when the row is read.
    async fn holds(&self, id: UserId, window: TimeDelta) -> Result<bool, AppError> {
        let (holds,): (bool,) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM users.erasures WHERE user_id = $1 \
             AND (ended_at IS NULL OR now() - ended_at < $2))",
        )
        .bind(id.as_uuid())
        .bind(interval(window))
        .fetch_one(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(holds)
    }

    async fn forget_ended(&self, window: TimeDelta, limit: u32) -> Result<u64, AppError> {
        let forgotten = sqlx::query(
            "DELETE FROM users.erasures WHERE user_id IN ( \
             SELECT user_id FROM users.erasures \
             WHERE ended_at IS NOT NULL AND now() - ended_at >= $1 \
             LIMIT $2 FOR UPDATE SKIP LOCKED)",
        )
        .bind(interval(window))
        .bind(i64::from(limit))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(forgotten.rows_affected())
    }
}

/// `window` as an interval, in microseconds, as Postgres keeps one: the
/// longest it holds past an `i64` of them. A difference of two times is
/// compared with it, so that no time is moved past the years Postgres
/// holds.
fn interval(window: TimeDelta) -> PgInterval {
    PgInterval {
        months: 0,
        days: 0,
        microseconds: window.num_microseconds().unwrap_or(i64::MAX),
    }
}

/// A user's place in the list: when they registered, then their id.
pub(crate) fn sort_key(user: &User) -> TimeAndId {
    // To the microsecond, as Postgres keeps it, so that in memory the list
    // is in the same order, with the same cursors.
    TimeAndId::new(user.created_at().trunc_subsecs(6), user.id().as_uuid())
}

/// The constraint that `err` violates, if it is a unique violation.
fn unique_violation(err: &sqlx::Error) -> Option<&str> {
    let db = err.as_database_error()?;
    db.is_unique_violation()
        .then(|| db.constraint().unwrap_or_default())
}
