use access_domain::{Role, RoleName, RoleRepository};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;
use sqlx::PgPool;
use uuid::Uuid;

/// [`RoleRepository`] backed by the `access.roles` and
/// `access.role_assignments` tables.
#[derive(Debug, Clone)]
pub struct PgRoleRepository {
    pool: PgPool,
}

impl PgRoleRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(sqlx::FromRow)]
struct RoleRow {
    name: String,
    description: String,
    grants: Vec<String>,
}

impl RoleRow {
    fn into_role(self) -> Result<Role, AppError> {
        let name = RoleName::parse(&self.name).map_err(|_| {
            AppError::internal(format!(
                "access.roles row {:?} has an invalid name",
                self.name
            ))
        })?;
        Ok(Role::restore(name, self.description, self.grants))
    }
}

#[async_trait]
impl RoleRepository for PgRoleRepository {
    async fn list(&self) -> Result<Vec<Role>, AppError> {
        sqlx::query_as::<_, RoleRow>(
            "SELECT name, description, grants FROM access.roles ORDER BY name",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(RoleRow::into_role)
        .collect()
    }

    async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError> {
        sqlx::query_as::<_, RoleRow>(
            "SELECT name, description, grants FROM access.roles WHERE name = $1",
        )
        .bind(name.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .map(RoleRow::into_role)
        .transpose()
    }

    async fn roles_of(&self, user_id: Uuid) -> Result<Vec<Role>, AppError> {
        sqlx::query_as::<_, RoleRow>(
            "SELECT r.name, r.description, r.grants \
             FROM access.roles r JOIN access.role_assignments a ON a.role = r.name \
             WHERE a.user_id = $1 ORDER BY r.name",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(RoleRow::into_role)
        .collect()
    }

    async fn assign(
        &self,
        user_id: Uuid,
        role: &RoleName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO access.role_assignments (user_id, role, assigned_at) \
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(user_id)
        .bind(role.as_str())
        .bind(at)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn revoke(&self, user_id: Uuid, role: &RoleName) -> Result<(), AppError> {
        sqlx::query("DELETE FROM access.role_assignments WHERE user_id = $1 AND role = $2")
            .bind(user_id)
            .bind(role.as_str())
            .execute(&self.pool)
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }
}
