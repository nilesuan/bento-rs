use std::collections::{BTreeMap, BTreeSet};

use access_domain::{
    AccessError, CallerPolicies, Policy, PolicyDocument, PolicyName, PolicyRepository,
    PolicySource, Role, RoleName, RoleRepository,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;
use platform::database::Database;
use uuid::Uuid;

/// The access ports backed by Postgres: [`PolicyRepository`],
/// [`RoleRepository`] and [`PolicySource`] over `access.policies`,
/// `access.roles`, `access.role_policies` and `access.role_assignments`.
///
/// Names sort with `COLLATE "C"`, byte by byte, as they do in Rust, so the
/// order does not depend on the database's locale.
#[derive(Debug, Clone)]
pub struct PgAccessStore {
    db: Database,
}

impl PgAccessStore {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

#[derive(sqlx::FromRow)]
struct PolicyRow {
    name: String,
    description: String,
    document: String,
    built_in: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl PolicyRow {
    fn into_policy(self) -> Result<Policy, AppError> {
        let name = PolicyName::parse(&self.name).map_err(|_| {
            corrupt(format!(
                "access.policies has the invalid name {:?}",
                self.name
            ))
        })?;
        let document = PolicyDocument::parse(&self.document)
            .map_err(|err| corrupt(format!("the stored policy {name}: {err}")))?;
        Ok(Policy::restore(
            name,
            self.description,
            document,
            self.built_in,
            self.created_at,
            self.updated_at,
        ))
    }
}

#[derive(sqlx::FromRow)]
struct RoleRow {
    name: String,
    description: String,
    built_in: bool,
    policies: Vec<String>,
}

impl RoleRow {
    fn into_role(self) -> Result<Role, AppError> {
        let policies = self
            .policies
            .iter()
            .map(|policy| policy_name(policy))
            .collect::<Result<_, _>>()?;
        Ok(Role::restore(
            role_name(&self.name)?,
            self.description,
            self.built_in,
            policies,
        ))
    }
}

/// One row per role the caller holds and policy attached to it; the policy
/// columns are null for a role without policies.
#[derive(sqlx::FromRow)]
struct CallerRow {
    role: String,
    name: Option<String>,
    description: Option<String>,
    document: Option<String>,
    built_in: Option<bool>,
    created_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
}

impl CallerRow {
    fn policy(self) -> Option<PolicyRow> {
        Some(PolicyRow {
            name: self.name?,
            description: self.description?,
            document: self.document?,
            built_in: self.built_in?,
            created_at: self.created_at?,
            updated_at: self.updated_at?,
        })
    }
}

fn role_name(name: &str) -> Result<RoleName, AppError> {
    RoleName::parse(name).map_err(|_| corrupt(format!("access has the invalid role name {name:?}")))
}

fn policy_name(name: &str) -> Result<PolicyName, AppError> {
    PolicyName::parse(name)
        .map_err(|_| corrupt(format!("access has the invalid policy name {name:?}")))
}

fn corrupt(reason: String) -> AppError {
    AppError::internal(reason)
}

/// Maps a foreign-key violation to the domain error for the row that is
/// missing (or, deleting a policy, still referenced), by constraint name.
fn foreign_key(err: sqlx::Error) -> AppError {
    let constraint = err
        .as_database_error()
        .filter(|db| db.is_foreign_key_violation())
        .and_then(|db| db.constraint().map(ToOwned::to_owned));
    match constraint.as_deref() {
        Some("role_policies_role_fkey" | "role_assignments_role_fkey") => {
            AccessError::UnknownRole.into()
        }
        Some("role_policies_policy_fkey") => AccessError::UnknownPolicy.into(),
        _ => AppError::internal(err),
    }
}

#[async_trait]
impl PolicyRepository for PgAccessStore {
    async fn list(&self) -> Result<Vec<Policy>, AppError> {
        sqlx::query_as::<_, PolicyRow>(
            "SELECT name, description, document::text AS document, built_in, created_at, updated_at \
             FROM access.policies ORDER BY name COLLATE \"C\"",
        )
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(PolicyRow::into_policy)
        .collect()
    }

    async fn find(&self, name: &PolicyName) -> Result<Option<Policy>, AppError> {
        sqlx::query_as::<_, PolicyRow>(
            "SELECT name, description, document::text AS document, built_in, created_at, updated_at \
             FROM access.policies WHERE name = $1",
        )
        .bind(name.as_str())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(PolicyRow::into_policy)
        .transpose()
    }

    async fn save(&self, policy: &Policy) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO access.policies \
                 (name, description, document, built_in, created_at, updated_at) \
             VALUES ($1, $2, $3::json, $4, $5, $6) \
             ON CONFLICT (name) DO UPDATE SET \
                 description = EXCLUDED.description, \
                 document = EXCLUDED.document, \
                 built_in = EXCLUDED.built_in, \
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(policy.name().as_str())
        .bind(policy.description())
        .bind(policy.document().to_value().to_string())
        .bind(policy.is_built_in())
        .bind(policy.created_at())
        .bind(policy.updated_at())
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn install(&self, policy: &Policy, roles: &[RoleName]) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        sqlx::query(
            "INSERT INTO access.policies (name, description, document, built_in, created_at, updated_at) \
             VALUES ($1, $2, $3::json, $4, $5, $6)",
        )
        .bind(policy.name().as_str())
        .bind(policy.description())
        .bind(policy.document().to_value().to_string())
        .bind(policy.is_built_in())
        .bind(policy.created_at())
        .bind(policy.updated_at())
        .execute(&mut *tx).await.map_err(AppError::internal)?;
        for role in roles {
            sqlx::query(
                "INSERT INTO access.role_policies (role, policy, attached_at) VALUES ($1, $2, $3) ON CONFLICT \
                 DO NOTHING",
            )
                .bind(role.as_str()).bind(policy.name().as_str()).bind(policy.created_at()).execute(&mut *tx).await.map_err(foreign_key)?;
        }
        tx.commit().await.map_err(AppError::internal)
    }

    async fn delete(&self, name: &PolicyName) -> Result<(), AppError> {
        sqlx::query("DELETE FROM access.policies WHERE name = $1")
            .bind(name.as_str())
            .execute(self.db.writer())
            .await
            .map_err(|err| {
                // The only foreign key that can stop it: an attachment.
                let in_use = err
                    .as_database_error()
                    .is_some_and(|db| db.is_foreign_key_violation());
                if in_use {
                    AccessError::PolicyInUse.into()
                } else {
                    AppError::internal(err)
                }
            })?;
        Ok(())
    }
}

#[async_trait]
impl RoleRepository for PgAccessStore {
    async fn list(&self) -> Result<Vec<Role>, AppError> {
        sqlx::query_as::<_, RoleRow>(
            "SELECT r.name, r.description, r.built_in, \
                 COALESCE(array_agg(rp.policy ORDER BY rp.policy COLLATE \"C\") \
                     FILTER (WHERE rp.policy IS NOT NULL), '{}') AS policies \
             FROM access.roles r \
             LEFT JOIN access.role_policies rp ON rp.role = r.name \
             GROUP BY r.name \
             ORDER BY r.name COLLATE \"C\"",
        )
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(RoleRow::into_role)
        .collect()
    }

    async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError> {
        sqlx::query_as::<_, RoleRow>(
            "SELECT r.name, r.description, r.built_in, \
                 COALESCE(array_agg(rp.policy ORDER BY rp.policy COLLATE \"C\") \
                     FILTER (WHERE rp.policy IS NOT NULL), '{}') AS policies \
             FROM access.roles r \
             LEFT JOIN access.role_policies rp ON rp.role = r.name \
             WHERE r.name = $1 \
             GROUP BY r.name",
        )
        .bind(name.as_str())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(RoleRow::into_role)
        .transpose()
    }

    async fn save(&self, role: &Role) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO access.roles (name, description, built_in) VALUES ($1, $2, $3) \
             ON CONFLICT (name) DO UPDATE SET \
                 description = EXCLUDED.description, built_in = EXCLUDED.built_in",
        )
        .bind(role.name().as_str())
        .bind(role.description())
        .bind(role.is_built_in())
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn delete(&self, name: &RoleName) -> Result<(), AppError> {
        // Attachments and assignments go with it (ON DELETE CASCADE).
        sqlx::query("DELETE FROM access.roles WHERE name = $1")
            .bind(name.as_str())
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    async fn attach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO access.role_policies (role, policy, attached_at) VALUES ($1, $2, $3) \
             ON CONFLICT DO NOTHING",
        )
        .bind(role.as_str())
        .bind(policy.as_str())
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(foreign_key)?;
        Ok(())
    }

    async fn detach(&self, role: &RoleName, policy: &PolicyName) -> Result<(), AppError> {
        sqlx::query("DELETE FROM access.role_policies WHERE role = $1 AND policy = $2")
            .bind(role.as_str())
            .bind(policy.as_str())
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    async fn roles_of(&self, user_id: Uuid) -> Result<Vec<Role>, AppError> {
        sqlx::query_as::<_, RoleRow>(
            "SELECT r.name, r.description, r.built_in, \
                 COALESCE(array_agg(rp.policy ORDER BY rp.policy COLLATE \"C\") \
                     FILTER (WHERE rp.policy IS NOT NULL), '{}') AS policies \
             FROM access.role_assignments a \
             JOIN access.roles r ON r.name = a.role \
             LEFT JOIN access.role_policies rp ON rp.role = r.name \
             WHERE a.user_id = $1 \
             GROUP BY r.name \
             ORDER BY r.name COLLATE \"C\"",
        )
        .bind(user_id)
        .fetch_all(self.db.writer())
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
        .execute(self.db.writer())
        .await
        .map_err(foreign_key)?;
        Ok(())
    }

    async fn revoke(&self, user_id: Uuid, role: &RoleName) -> Result<(), AppError> {
        sqlx::query("DELETE FROM access.role_assignments WHERE user_id = $1 AND role = $2")
            .bind(user_id)
            .bind(role.as_str())
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }
}

#[async_trait]
impl PolicySource for PgAccessStore {
    /// One query, since the authorizer runs it on every request.
    async fn policies_for(
        &self,
        user_id: Option<Uuid>,
        implicit: &RoleName,
    ) -> Result<CallerPolicies, AppError> {
        let rows = sqlx::query_as::<_, CallerRow>(
            "WITH caller_roles AS ( \
                 SELECT role FROM access.role_assignments WHERE user_id = $1 \
                 UNION \
                 SELECT $2::text \
             ) \
             SELECT c.role, p.name, p.description, p.document::text AS document, \
                 p.built_in, p.created_at, p.updated_at \
             FROM caller_roles c \
             LEFT JOIN access.role_policies rp ON rp.role = c.role \
             LEFT JOIN access.policies p ON p.name = rp.policy",
        )
        .bind(user_id)
        .bind(implicit.as_str())
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        let mut roles = BTreeSet::new();
        let mut policies = BTreeMap::new();
        for row in rows {
            roles.insert(row.role.clone());
            if let Some(policy) = row.policy() {
                policies.entry(policy.name.clone()).or_insert(policy);
            }
        }
        Ok(CallerPolicies {
            roles: roles
                .iter()
                .map(|role| role_name(role))
                .collect::<Result<_, _>>()?,
            policies: policies
                .into_values()
                .map(PolicyRow::into_policy)
                .collect::<Result<_, _>>()?,
        })
    }
}
