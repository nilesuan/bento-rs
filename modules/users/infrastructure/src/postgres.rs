use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeAndId, Timestamp};
use platform::database::{Database, PgTimestamp, list_changes, push_page, record_change};
use sqlx::QueryBuilder;
use users_domain::{
    ChangeLog, Email, Erasure, Erasures, User, UserError, UserId, UserName, UserRepository,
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
    /// Rows are validated on the way in, and a name is read as any release
    /// may have stored it, so a row that does not parse is corrupt: an
    /// internal error, not the caller's fault.
    fn into_user(self) -> Result<User, AppError> {
        let corrupt = |field: &str| {
            AppError::internal(format!(
                "users.users row {} has an invalid {field}",
                self.id
            ))
        };
        let email = Email::parse(&self.email).map_err(|_| corrupt("email"))?;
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
    async fn begin_erasure(&self, id: UserId, erasure: Uuid) -> Result<Uuid, AppError> {
        // On a conflict, the update that changes nothing locks the row and
        // returns it, though a deletion that began at once committed it
        // after this statement began, where DO NOTHING would return none.
        let (begun,): (Uuid,) = sqlx::query_as(
            "INSERT INTO users.erasures (user_id, erasure_id) VALUES ($1, $2) \
             ON CONFLICT (user_id) DO UPDATE SET erasure_id = users.erasures.erasure_id \
             RETURNING erasure_id",
        )
        .bind(id.as_uuid())
        .bind(erasure)
        .fetch_one(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(begun)
    }

    // From the writer: a pass that read a lagging copy could erase after
    // the erasure has ended.
    async fn erasure(&self, id: UserId) -> Result<Option<Erasure>, AppError> {
        let row: Option<(Uuid, bool, Option<Uuid>)> = sqlx::query_as(
            "SELECT erasure_id, first_pass_done, latest_pass FROM users.erasures \
             WHERE user_id = $1",
        )
        .bind(id.as_uuid())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(row.map(|(id, first_pass_done, latest_pass)| Erasure {
            id,
            first_pass_done,
            latest_pass,
        }))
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
             WHERE user_id = $1 AND erasure_id = $2",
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

    async fn end_erasure(&self, id: UserId, pass: Option<Uuid>) -> Result<bool, AppError> {
        let query = match pass {
            Some(pass) => sqlx::query(
                "DELETE FROM users.erasures \
                 WHERE user_id = $1 AND latest_pass = $2 AND first_pass_done",
            )
            .bind(id.as_uuid())
            .bind(pass),
            None => {
                sqlx::query("DELETE FROM users.erasures WHERE user_id = $1 AND latest_pass IS NULL")
                    .bind(id.as_uuid())
            }
        };
        let ended = query
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(ended.rows_affected() > 0)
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
