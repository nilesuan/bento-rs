use async_trait::async_trait;
use chrono::{DateTime, SubsecRound, Utc};
use kernel::{AppError, Page, PageRequest, TimeAndId};
use platform::database::{Database, push_page};
use sqlx::QueryBuilder;
use users_domain::{Email, User, UserError, UserId, UserName, UserRepository};
use uuid::Uuid;

/// [`UserRepository`] backed by the `users.users` table.
#[derive(Debug, Clone)]
pub struct PgUserRepository {
    lifecycle: sqlx::PgPool,
    db: Database,
}

impl PgUserRepository {
    pub fn new(db: impl Into<Database>) -> Self {
        let db = db.into();
        // Neither permits nor a deletion waiting on them may occupy the
        // connections needed by the admitted writes to finish.
        let writer = db.writer();
        let lifecycle = sqlx::postgres::PgPoolOptions::new()
            .max_connections(writer.options().get_max_connections())
            .acquire_timeout(writer.options().get_acquire_timeout())
            .connect_lazy_with((*writer.connect_options()).clone());
        Self { db, lifecycle }
    }
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: Uuid,
    email: String,
    name: String,
    created_at: DateTime<Utc>,
}

impl UserRow {
    /// Rows are validated on the way in, so a row that no longer parses is
    /// corrupt: an internal error, not the caller's fault.
    fn into_user(self) -> Result<User, AppError> {
        let corrupt = |field: &str| {
            AppError::internal(format!(
                "users.users row {} has an invalid {field}",
                self.id
            ))
        };
        let email = Email::parse(&self.email).map_err(|_| corrupt("email"))?;
        let name = UserName::parse(&self.name).map_err(|_| corrupt("name"))?;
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
    async fn admit(&self, id: UserId) -> Result<Option<kernel::UserPermit>, AppError> {
        let mut tx = self.lifecycle.begin().await.map_err(AppError::internal)?;
        let row = sqlx::query("SELECT id FROM users.users WHERE id = $1 FOR KEY SHARE")
            .bind(id.as_uuid())
            .fetch_optional(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        Ok(row.map(|_| Box::new(tx) as kernel::UserPermit))
    }

    async fn insert(&self, user: &User) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO users.users (id, email, name, created_at) VALUES ($1, $2, $3, $4)",
        )
        .bind(user.id().as_uuid())
        .bind(user.email().as_str())
        .bind(user.name().as_str())
        .bind(user.created_at())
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

    async fn delete(&self, id: UserId) -> Result<bool, AppError> {
        let result = sqlx::query("DELETE FROM users.users WHERE id = $1")
            .bind(id.as_uuid())
            .execute(&self.lifecycle)
            .await
            .map_err(AppError::internal)?;
        Ok(result.rows_affected() > 0)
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
