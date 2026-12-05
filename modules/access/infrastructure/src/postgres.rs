use std::collections::{BTreeMap, BTreeSet};

use access_domain::{
    AccessError, CallerPolicies, GrantRepository, Group, GroupName, GroupRepository, Member,
    Policy, PolicyDocument, PolicyName, PolicyRepository, PolicySource, Role, RoleName,
    RoleRepository,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::{AppError, Page, PageRequest, TimeAndId};
use platform::database::{Database, push_page};
use sqlx::QueryBuilder;
use uuid::Uuid;

/// The access ports backed by Postgres: [`PolicyRepository`],
/// [`RoleRepository`], [`GroupRepository`] and [`PolicySource`] over the
/// tables of the `access` schema.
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

#[derive(sqlx::FromRow)]
struct GroupRow {
    name: String,
    description: String,
    roles: Vec<String>,
    policies: Vec<String>,
}

impl GroupRow {
    fn into_group(self) -> Result<Group, AppError> {
        let name = GroupName::parse(&self.name)
            .map_err(|_| corrupt(format!("access has the invalid group name {:?}", self.name)))?;
        let roles = self
            .roles
            .iter()
            .map(|role| role_name(role))
            .collect::<Result<_, _>>()?;
        let policies = self
            .policies
            .iter()
            .map(|policy| policy_name(policy))
            .collect::<Result<_, _>>()?;
        Ok(Group::restore(name, self.description, roles, policies))
    }
}

/// A group's columns, with its roles and policies, each sorted: a macro, so
/// that `concat!` keeps every query a literal. Subqueries rather than joins,
/// which would pair every role with every policy.
macro_rules! group_columns {
    () => {
        "g.name, g.description, \
         COALESCE((SELECT array_agg(gr.role ORDER BY gr.role COLLATE \"C\") \
             FROM access.group_roles gr WHERE gr.group_name = g.name), '{}') AS roles, \
         COALESCE((SELECT array_agg(gp.policy ORDER BY gp.policy COLLATE \"C\") \
             FROM access.group_policies gp WHERE gp.group_name = g.name), '{}') AS policies"
    };
}

#[derive(sqlx::FromRow)]
struct MemberRow {
    principal_id: Uuid,
    added_at: DateTime<Utc>,
}

/// A member's place in a group's list: when it was added, then its id.
pub(crate) fn member_sort_key(member: &Member) -> TimeAndId {
    TimeAndId::new(member.added_at, member.principal_id)
}

/// One row per group, role and policy that applies to a caller, told apart
/// by `kind`; the policy columns are null but for policies.
#[derive(sqlx::FromRow)]
struct CallerRow {
    kind: String,
    name: String,
    description: Option<String>,
    document: Option<String>,
    built_in: Option<bool>,
    created_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
}

impl CallerRow {
    fn policy(self) -> Option<PolicyRow> {
        Some(PolicyRow {
            name: self.name,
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
        Some(
            "role_policies_role_fkey" | "role_assignments_role_fkey" | "group_roles_role_fkey",
        ) => AccessError::UnknownRole.into(),
        Some(
            "role_policies_policy_fkey"
            | "group_policies_policy_fkey"
            | "principal_policies_policy_fkey",
        ) => AccessError::UnknownPolicy.into(),
        Some(
            "group_members_group_name_fkey"
            | "group_roles_group_name_fkey"
            | "group_policies_group_name_fkey",
        ) => AccessError::UnknownGroup.into(),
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

    async fn retire(&self, name: &PolicyName) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        for statement in [
            "DELETE FROM access.role_policies WHERE policy = $1",
            "DELETE FROM access.group_policies WHERE policy = $1",
            "DELETE FROM access.principal_policies WHERE policy = $1",
            "DELETE FROM access.policies WHERE name = $1",
        ] {
            sqlx::query(statement)
                .bind(name.as_str())
                .execute(&mut *tx)
                .await
                .map_err(AppError::internal)?;
        }
        tx.commit().await.map_err(AppError::internal)
    }

    async fn policies_of(&self, principal_id: Uuid) -> Result<Vec<Policy>, AppError> {
        sqlx::query_as::<_, PolicyRow>(
            "SELECT p.name, p.description, p.document::text AS document, p.built_in, \
                 p.created_at, p.updated_at \
             FROM access.principal_policies pp \
             JOIN access.policies p ON p.name = pp.policy \
             WHERE pp.principal_id = $1 \
             ORDER BY p.name COLLATE \"C\"",
        )
        .bind(principal_id)
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(PolicyRow::into_policy)
        .collect()
    }

    async fn attach_to(
        &self,
        principal_id: Uuid,
        policy: &PolicyName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO access.principal_policies (principal_id, policy, attached_at) \
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(principal_id)
        .bind(policy.as_str())
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(foreign_key)?;
        Ok(())
    }

    async fn detach_from(&self, principal_id: Uuid, policy: &PolicyName) -> Result<(), AppError> {
        sqlx::query(
            "DELETE FROM access.principal_policies WHERE principal_id = $1 AND policy = $2",
        )
        .bind(principal_id)
        .bind(policy.as_str())
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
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
        // Attachments and assignments, to principals and groups, go with it
        // (ON DELETE CASCADE).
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

    async fn roles_of(&self, principal_id: Uuid) -> Result<Vec<Role>, AppError> {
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
        .bind(principal_id)
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(RoleRow::into_role)
        .collect()
    }

    async fn assign(
        &self,
        principal_id: Uuid,
        role: &RoleName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO access.role_assignments (user_id, role, assigned_at) \
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(principal_id)
        .bind(role.as_str())
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(foreign_key)?;
        Ok(())
    }

    async fn revoke(&self, principal_id: Uuid, role: &RoleName) -> Result<(), AppError> {
        sqlx::query("DELETE FROM access.role_assignments WHERE user_id = $1 AND role = $2")
            .bind(principal_id)
            .bind(role.as_str())
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }
}

#[async_trait]
impl GroupRepository for PgAccessStore {
    async fn list(&self) -> Result<Vec<Group>, AppError> {
        sqlx::query_as::<_, GroupRow>(concat!(
            "SELECT ",
            group_columns!(),
            " FROM access.groups g ORDER BY g.name COLLATE \"C\""
        ))
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(GroupRow::into_group)
        .collect()
    }

    async fn find(&self, name: &GroupName) -> Result<Option<Group>, AppError> {
        sqlx::query_as::<_, GroupRow>(concat!(
            "SELECT ",
            group_columns!(),
            " FROM access.groups g WHERE g.name = $1"
        ))
        .bind(name.as_str())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(GroupRow::into_group)
        .transpose()
    }

    async fn save(&self, group: &Group) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO access.groups (name, description) VALUES ($1, $2) \
             ON CONFLICT (name) DO UPDATE SET description = EXCLUDED.description",
        )
        .bind(group.name().as_str())
        .bind(group.description())
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn delete(&self, name: &GroupName) -> Result<(), AppError> {
        // Members, roles and policies go with it (ON DELETE CASCADE).
        sqlx::query("DELETE FROM access.groups WHERE name = $1")
            .bind(name.as_str())
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    async fn assign_role(
        &self,
        group: &GroupName,
        role: &RoleName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO access.group_roles (group_name, role, assigned_at) \
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(group.as_str())
        .bind(role.as_str())
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(foreign_key)?;
        Ok(())
    }

    async fn revoke_role(&self, group: &GroupName, role: &RoleName) -> Result<(), AppError> {
        sqlx::query("DELETE FROM access.group_roles WHERE group_name = $1 AND role = $2")
            .bind(group.as_str())
            .bind(role.as_str())
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    async fn attach_policy(
        &self,
        group: &GroupName,
        policy: &PolicyName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO access.group_policies (group_name, policy, attached_at) \
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(group.as_str())
        .bind(policy.as_str())
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(foreign_key)?;
        Ok(())
    }

    async fn detach_policy(&self, group: &GroupName, policy: &PolicyName) -> Result<(), AppError> {
        sqlx::query("DELETE FROM access.group_policies WHERE group_name = $1 AND policy = $2")
            .bind(group.as_str())
            .bind(policy.as_str())
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    async fn add_member(
        &self,
        group: &GroupName,
        principal_id: Uuid,
        at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO access.group_members (group_name, principal_id, added_at) \
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(group.as_str())
        .bind(principal_id)
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(foreign_key)?;
        Ok(())
    }

    async fn remove_member(&self, group: &GroupName, principal_id: Uuid) -> Result<(), AppError> {
        sqlx::query("DELETE FROM access.group_members WHERE group_name = $1 AND principal_id = $2")
            .bind(group.as_str())
            .bind(principal_id)
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    // From the reader: a list may lag a moment behind the writes.
    async fn members(
        &self,
        group: &GroupName,
        page: PageRequest,
    ) -> Result<Page<Member>, AppError> {
        let mut query = QueryBuilder::new(
            "SELECT principal_id, added_at FROM access.group_members WHERE group_name = ",
        );
        query.push_bind(group.as_str());
        push_page(&mut query, &page, ("added_at", "principal_id"), true)?;
        let members = query
            .build_query_as::<MemberRow>()
            .fetch_all(self.db.reader())
            .await
            .map_err(AppError::internal)?
            .into_iter()
            .map(|row| Member {
                principal_id: row.principal_id,
                added_at: row.added_at,
            })
            .collect();
        Ok(page.page(members, member_sort_key))
    }

    async fn groups_of(&self, principal_id: Uuid) -> Result<Vec<Group>, AppError> {
        sqlx::query_as::<_, GroupRow>(concat!(
            "SELECT ",
            group_columns!(),
            " FROM access.group_members m \
             JOIN access.groups g ON g.name = m.group_name \
             WHERE m.principal_id = $1 \
             ORDER BY g.name COLLATE \"C\""
        ))
        .bind(principal_id)
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(GroupRow::into_group)
        .collect()
    }
}

#[async_trait]
impl GrantRepository for PgAccessStore {
    async fn forget(&self, principal_id: Uuid) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        for statement in [
            "DELETE FROM access.role_assignments WHERE user_id = $1",
            "DELETE FROM access.group_members WHERE principal_id = $1",
            "DELETE FROM access.principal_policies WHERE principal_id = $1",
        ] {
            sqlx::query(statement)
                .bind(principal_id)
                .execute(&mut *tx)
                .await
                .map_err(AppError::internal)?;
        }
        tx.commit().await.map_err(AppError::internal)
    }
}

#[async_trait]
impl PolicySource for PgAccessStore {
    /// One query, since the authorizer runs it on every request.
    async fn policies_for(
        &self,
        principal_id: Option<Uuid>,
        implicit: &RoleName,
    ) -> Result<CallerPolicies, AppError> {
        let rows = sqlx::query_as::<_, CallerRow>(
            "WITH caller_groups AS ( \
                 SELECT group_name FROM access.group_members WHERE principal_id = $1 \
             ), caller_roles AS ( \
                 SELECT role FROM access.role_assignments WHERE user_id = $1 \
                 UNION \
                 SELECT gr.role FROM access.group_roles gr \
                 JOIN caller_groups g ON g.group_name = gr.group_name \
                 UNION \
                 SELECT $2::text \
             ), caller_policies AS ( \
                 SELECT rp.policy FROM access.role_policies rp \
                 JOIN caller_roles r ON r.role = rp.role \
                 UNION \
                 SELECT policy FROM access.principal_policies WHERE principal_id = $1 \
                 UNION \
                 SELECT gp.policy FROM access.group_policies gp \
                 JOIN caller_groups g ON g.group_name = gp.group_name \
             ) \
             SELECT 'group' AS kind, group_name AS name, NULL::text AS description, \
                 NULL::text AS document, NULL::boolean AS built_in, \
                 NULL::timestamptz AS created_at, NULL::timestamptz AS updated_at \
             FROM caller_groups \
             UNION ALL \
             SELECT 'role', role, NULL, NULL, NULL, NULL, NULL FROM caller_roles \
             UNION ALL \
             SELECT 'policy', p.name, p.description, p.document::text, p.built_in, \
                 p.created_at, p.updated_at \
             FROM caller_policies c JOIN access.policies p ON p.name = c.policy",
        )
        .bind(principal_id)
        .bind(implicit.as_str())
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        let mut groups = BTreeSet::new();
        let mut roles = BTreeSet::new();
        let mut policies = BTreeMap::new();
        for row in rows {
            match row.kind.as_str() {
                "group" => {
                    groups.insert(row.name);
                }
                "role" => {
                    roles.insert(row.name);
                }
                _ => {
                    if let Some(policy) = row.policy() {
                        policies.entry(policy.name.clone()).or_insert(policy);
                    }
                }
            }
        }
        Ok(CallerPolicies {
            groups: groups
                .iter()
                .map(|group| {
                    GroupName::parse(group).map_err(|_| {
                        corrupt(format!("access has the invalid group name {group:?}"))
                    })
                })
                .collect::<Result<_, _>>()?,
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
