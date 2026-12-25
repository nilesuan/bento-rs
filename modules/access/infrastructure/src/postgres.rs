use std::collections::{BTreeMap, BTreeSet};

use access_domain::{
    AccessError, CallerPolicies, ChangeLog, GrantRepository, Group, GroupId, GroupName,
    GroupRepository, Member, Policy, PolicyDocument, PolicyId, PolicyName, PolicyRepository,
    PolicySource, Role, RoleId, RoleName, RoleRepository,
};
use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeAndId, Timestamp};
use platform::database::{Database, PgTimestamp, list_changes, push_page, record_change};
use sqlx::{Postgres, QueryBuilder, Transaction, postgres::PgDatabaseError};
use uuid::Uuid;

/// The access ports backed by Postgres: [`PolicyRepository`],
/// [`RoleRepository`], [`GroupRepository`], [`PolicySource`] and
/// [`ChangeLog`] over the tables of the `access` schema.
///
/// Each write runs in a transaction that also saves its [`Change`] in
/// `access.changes`, when it changed anything (ADR 0041).
///
/// Each role, policy and group has a UUID primary key, and the tables that
/// link them hold those ids (ADR 0028). The ports name them, as admins and
/// policies do: each statement finds the ids of the names it is given.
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

    async fn begin(&self) -> Result<Transaction<'static, Postgres>, AppError> {
        self.db.writer().begin().await.map_err(AppError::internal)
    }
}

/// Where the module records its changes.
const CHANGES: &str = "access.changes";

/// Saves `change` in `tx` if the write changed anything, then commits: the
/// write and its record are saved together, or neither is. Returns
/// `changed`.
async fn commit(
    mut tx: Transaction<'_, Postgres>,
    change: &Change,
    changed: bool,
) -> Result<bool, AppError> {
    if changed {
        record_change(&mut tx, CHANGES, change).await?;
    }
    tx.commit().await.map_err(AppError::internal)?;
    Ok(changed)
}

#[derive(sqlx::FromRow)]
struct PolicyRow {
    id: Uuid,
    name: String,
    description: String,
    document: String,
    built_in: bool,
    built_in_revision: Option<i32>,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
    #[sqlx(try_from = "PgTimestamp")]
    updated_at: Timestamp,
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
            PolicyId::from_uuid(self.id),
            name,
            self.description,
            document,
            self.built_in,
            revision(self.built_in_revision)?,
            self.created_at,
            self.updated_at,
        ))
    }
}

/// A policy's columns, as `p`.
macro_rules! policy_columns {
    () => {
        "p.id, p.name, p.description, p.document::text AS document, p.built_in, \
         p.built_in_revision, p.created_at, p.updated_at"
    };
}

#[derive(sqlx::FromRow)]
struct RoleRow {
    id: Uuid,
    name: String,
    description: String,
    built_in: bool,
    built_in_revision: Option<i32>,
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
            RoleId::from_uuid(self.id),
            role_name(&self.name)?,
            self.description,
            self.built_in,
            revision(self.built_in_revision)?,
            policies,
        ))
    }
}

/// A role's columns, as `r`, with the names of its policies, sorted: a
/// macro, so that `concat!` keeps every query a literal.
macro_rules! role_columns {
    () => {
        "r.id, r.name, r.description, r.built_in, r.built_in_revision, \
         COALESCE((SELECT array_agg(p.name ORDER BY p.name COLLATE \"C\") \
             FROM access.role_policies rp JOIN access.policies p ON p.id = rp.policy_id \
             WHERE rp.role_id = r.id), '{}') AS policies"
    };
}

#[derive(sqlx::FromRow)]
struct GroupRow {
    id: Uuid,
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
        Ok(Group::restore(
            GroupId::from_uuid(self.id),
            name,
            self.description,
            roles,
            policies,
        ))
    }
}

/// A group's columns, as `g`, with the names of its roles and policies,
/// each sorted. Subqueries rather than joins, which would pair every role
/// with every policy.
macro_rules! group_columns {
    () => {
        "g.id, g.name, g.description, \
         COALESCE((SELECT array_agg(r.name ORDER BY r.name COLLATE \"C\") \
             FROM access.group_roles gr JOIN access.roles r ON r.id = gr.role_id \
             WHERE gr.group_id = g.id), '{}') AS roles, \
         COALESCE((SELECT array_agg(p.name ORDER BY p.name COLLATE \"C\") \
             FROM access.group_policies gp JOIN access.policies p ON p.id = gp.policy_id \
             WHERE gp.group_id = g.id), '{}') AS policies"
    };
}

/// The id of the role, the policy or the group of the name bound as `$n`:
/// null when there is none, which a `NOT NULL` column refuses.
macro_rules! role_id {
    ($n:literal) => {
        concat!("(SELECT id FROM access.roles WHERE name = $", $n, ")")
    };
}

macro_rules! policy_id {
    ($n:literal) => {
        concat!("(SELECT id FROM access.policies WHERE name = $", $n, ")")
    };
}

macro_rules! group_id {
    ($n:literal) => {
        concat!("(SELECT id FROM access.groups WHERE name = $", $n, ")")
    };
}

#[derive(sqlx::FromRow)]
struct MemberRow {
    principal_id: Uuid,
    #[sqlx(try_from = "PgTimestamp")]
    added_at: Timestamp,
}

/// A member's place in a group's list: when it was added, then its id.
pub(crate) fn member_sort_key(member: &Member) -> TimeAndId {
    TimeAndId::new(member.added_at, member.principal_id)
}

/// One row per group, role and policy that applies to a caller, told apart
/// by `kind`; the other columns are null but for policies.
#[derive(sqlx::FromRow)]
struct CallerRow {
    kind: String,
    name: String,
    id: Option<Uuid>,
    description: Option<String>,
    document: Option<String>,
    built_in: Option<bool>,
    built_in_revision: Option<i32>,
    created_at: Option<PgTimestamp>,
    updated_at: Option<PgTimestamp>,
}

impl CallerRow {
    fn policy(self) -> Option<PolicyRow> {
        Some(PolicyRow {
            id: self.id?,
            name: self.name,
            description: self.description?,
            document: self.document?,
            built_in: self.built_in?,
            built_in_revision: self.built_in_revision,
            created_at: self.created_at.map(Timestamp::from)?,
            updated_at: self.updated_at.map(Timestamp::from)?,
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

/// The revision of the built-ins stored in a row.
fn revision(stored: Option<i32>) -> Result<Option<u32>, AppError> {
    stored
        .map(|revision| {
            u32::try_from(revision)
                .map_err(|_| corrupt(format!("access has the invalid revision {revision}")))
        })
        .transpose()
}

/// A revision of the built-ins, as a row stores it.
fn revision_column(revision: Option<u32>) -> Result<Option<i32>, AppError> {
    revision
        .map(|revision| i32::try_from(revision).map_err(AppError::internal))
        .transpose()
}

/// Postgres's code for a null in a `NOT NULL` column.
const NOT_NULL_VIOLATION: &str = "23502";

/// Maps the error of a write that links roles, policies, groups and
/// principals by name to the domain error for the one that is missing. A
/// name that matches no row leaves its id null, which `NOT NULL` refuses;
/// a row deleted meanwhile breaks the foreign key, named
/// `<table>_<column>_fkey`.
fn unknown(err: sqlx::Error) -> AppError {
    let column = err.as_database_error().and_then(|db| {
        if db.is_foreign_key_violation() {
            db.constraint()
                .and_then(|constraint| constraint.strip_suffix("_fkey"))
                .map(ToOwned::to_owned)
        } else if db.code().as_deref() == Some(NOT_NULL_VIOLATION) {
            db.try_downcast_ref::<PgDatabaseError>()
                .and_then(PgDatabaseError::column)
                .map(ToOwned::to_owned)
        } else {
            None
        }
    });
    match column {
        Some(column) if column.ends_with("role_id") => AccessError::UnknownRole.into(),
        Some(column) if column.ends_with("policy_id") => AccessError::UnknownPolicy.into(),
        Some(column) if column.ends_with("group_id") => AccessError::UnknownGroup.into(),
        _ => AppError::internal(err),
    }
}

/// What saving, installing or syncing a role, a policy or a group did. A
/// name is unique: when another id holds it, the upsert updates nothing, as
/// for a request that lost a race to create it. Nor does it overwrite a role
/// or policy that a later revision of the built-ins wrote. An install inserts
/// nothing when the name or the id is taken, and a sync updates nothing once
/// the built-in that was read is gone, ordinary or a later revision's.
fn saved(rows: u64) -> Result<(), AppError> {
    if rows == 0 {
        Err(AccessError::ChangedConcurrently.into())
    } else {
        Ok(())
    }
}

#[async_trait]
impl PolicyRepository for PgAccessStore {
    async fn list(&self) -> Result<Vec<Policy>, AppError> {
        sqlx::query_as::<_, PolicyRow>(concat!(
            "SELECT ",
            policy_columns!(),
            " FROM access.policies p ORDER BY p.name COLLATE \"C\""
        ))
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(PolicyRow::into_policy)
        .collect()
    }

    async fn find(&self, name: &PolicyName) -> Result<Option<Policy>, AppError> {
        sqlx::query_as::<_, PolicyRow>(concat!(
            "SELECT ",
            policy_columns!(),
            " FROM access.policies p WHERE p.name = $1"
        ))
        .bind(name.as_str())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(PolicyRow::into_policy)
        .transpose()
    }

    async fn save(&self, policy: &Policy, change: &Change) -> Result<(), AppError> {
        // For what admins write: a start uses `install` and `sync`. Even so,
        // an earlier revision of the built-ins never overwrites what a later
        // one wrote.
        let mut tx = self.begin().await?;
        let saved_rows = sqlx::query(
            "INSERT INTO access.policies \
                 (id, name, description, document, built_in, built_in_revision, created_at, \
                  updated_at) \
             VALUES ($1, $2, $3, $4::json, $5, $6, $7, $8) \
             ON CONFLICT (name) DO UPDATE SET \
                 description = EXCLUDED.description, \
                 document = EXCLUDED.document, \
                 built_in = EXCLUDED.built_in, \
                 built_in_revision = EXCLUDED.built_in_revision, \
                 updated_at = EXCLUDED.updated_at \
             WHERE access.policies.id = EXCLUDED.id \
                 AND COALESCE(access.policies.built_in_revision, -1) \
                     <= COALESCE(EXCLUDED.built_in_revision, -1)",
        )
        .bind(policy.id().as_uuid())
        .bind(policy.name().as_str())
        .bind(policy.description())
        .bind(policy.document().to_value().to_string())
        .bind(policy.is_built_in())
        .bind(revision_column(policy.built_in_revision())?)
        .bind(PgTimestamp::from(policy.created_at()))
        .bind(PgTimestamp::from(policy.updated_at()))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?
        .rows_affected();
        saved(saved_rows)?;
        commit(tx, change, true).await.map(drop)
    }

    async fn install(
        &self,
        policy: &Policy,
        roles: &[RoleName],
        change: &Change,
    ) -> Result<(), AppError> {
        // No index is named, so that a conflict on any of them counts, once
        // the transaction that holds the row has ended: another server that
        // creates the same built-in takes its id as well as its name, and
        // Postgres may meet either first.
        let mut tx = self.begin().await?;
        let installed_rows = sqlx::query(
            "INSERT INTO access.policies \
                 (id, name, description, document, built_in, built_in_revision, created_at, \
                  updated_at) \
             VALUES ($1, $2, $3, $4::json, $5, $6, $7, $8) \
             ON CONFLICT DO NOTHING",
        )
        .bind(policy.id().as_uuid())
        .bind(policy.name().as_str())
        .bind(policy.description())
        .bind(policy.document().to_value().to_string())
        .bind(policy.is_built_in())
        .bind(revision_column(policy.built_in_revision())?)
        .bind(PgTimestamp::from(policy.created_at()))
        .bind(PgTimestamp::from(policy.updated_at()))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?
        .rows_affected();
        saved(installed_rows)?;
        for role in roles {
            sqlx::query(concat!(
                "INSERT INTO access.role_policies (role_id, policy_id, attached_at) VALUES (",
                role_id!(1),
                ", $2, $3) ON CONFLICT DO NOTHING"
            ))
            .bind(role.as_str())
            .bind(policy.id().as_uuid())
            .bind(PgTimestamp::from(change.at))
            .execute(&mut *tx)
            .await
            .map_err(unknown)?;
        }
        commit(tx, change, true).await.map(drop)
    }

    async fn sync(&self, policy: &Policy, change: &Change) -> Result<(), AppError> {
        // An update, not an upsert: another server may have retired the
        // policy since it was read, and an insert would bring it back
        // without its attachments.
        let mut tx = self.begin().await?;
        let synced_rows = sqlx::query(
            "UPDATE access.policies \
             SET description = $3, document = $4::json, built_in = $5, built_in_revision = $6, \
                 updated_at = $7 \
             WHERE name = $1 AND id = $2 AND built_in \
                 AND COALESCE(built_in_revision, -1) <= COALESCE($6, -1)",
        )
        .bind(policy.name().as_str())
        .bind(policy.id().as_uuid())
        .bind(policy.description())
        .bind(policy.document().to_value().to_string())
        .bind(policy.is_built_in())
        .bind(revision_column(policy.built_in_revision())?)
        .bind(PgTimestamp::from(policy.updated_at()))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?
        .rows_affected();
        saved(synced_rows)?;
        commit(tx, change, true).await.map(drop)
    }

    async fn delete(&self, name: &PolicyName, change: &Change) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let deleted = sqlx::query("DELETE FROM access.policies WHERE name = $1")
            .bind(name.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|err| {
                // The only foreign keys that can stop it: an attachment.
                let in_use = err
                    .as_database_error()
                    .is_some_and(|db| db.is_foreign_key_violation());
                if in_use {
                    AccessError::PolicyInUse.into()
                } else {
                    AppError::internal(err)
                }
            })?;
        commit(tx, change, deleted.rows_affected() > 0).await
    }

    async fn retire(
        &self,
        name: &PolicyName,
        revision: u32,
        change: &Change,
    ) -> Result<bool, AppError> {
        // The policy is locked before its attachments go: one that is being
        // made is waited for, and goes too, and a later one waits, and then
        // finds no policy. Were the policy found last, an attachment made
        // since would stop its deletion.
        let mut tx = self.begin().await?;
        let id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM access.policies \
             WHERE name = $1 AND built_in AND COALESCE(built_in_revision, -1) <= $2 \
             FOR UPDATE",
        )
        .bind(name.as_str())
        // As a `bigint`, which holds a revision later than the column can.
        .bind(i64::from(revision))
        .fetch_optional(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        if let Some(id) = id {
            for statement in [
                "DELETE FROM access.role_policies WHERE policy_id = $1",
                "DELETE FROM access.group_policies WHERE policy_id = $1",
                "DELETE FROM access.principal_policies WHERE policy_id = $1",
                "DELETE FROM access.policies WHERE id = $1",
            ] {
                sqlx::query(statement)
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(AppError::internal)?;
            }
        }
        commit(tx, change, id.is_some()).await
    }

    async fn policies_of(&self, principal_id: Uuid) -> Result<Vec<Policy>, AppError> {
        sqlx::query_as::<_, PolicyRow>(concat!(
            "SELECT ",
            policy_columns!(),
            " FROM access.principal_policies pp \
             JOIN access.policies p ON p.id = pp.policy_id \
             WHERE pp.principal_id = $1 \
             ORDER BY p.name COLLATE \"C\""
        ))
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
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let attached = sqlx::query(concat!(
            "INSERT INTO access.principal_policies (principal_id, policy_id, attached_at) \
             VALUES ($1, ",
            policy_id!(2),
            ", $3) ON CONFLICT DO NOTHING"
        ))
        .bind(principal_id)
        .bind(policy.as_str())
        .bind(PgTimestamp::from(change.at))
        .execute(&mut *tx)
        .await
        .map_err(unknown)?;
        commit(tx, change, attached.rows_affected() > 0).await
    }

    async fn detach_from(
        &self,
        principal_id: Uuid,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let detached = sqlx::query(concat!(
            "DELETE FROM access.principal_policies WHERE principal_id = $1 AND policy_id = ",
            policy_id!(2)
        ))
        .bind(principal_id)
        .bind(policy.as_str())
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        commit(tx, change, detached.rows_affected() > 0).await
    }
}

#[async_trait]
impl RoleRepository for PgAccessStore {
    async fn list(&self) -> Result<Vec<Role>, AppError> {
        sqlx::query_as::<_, RoleRow>(concat!(
            "SELECT ",
            role_columns!(),
            " FROM access.roles r ORDER BY r.name COLLATE \"C\""
        ))
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(RoleRow::into_role)
        .collect()
    }

    async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError> {
        sqlx::query_as::<_, RoleRow>(concat!(
            "SELECT ",
            role_columns!(),
            " FROM access.roles r WHERE r.name = $1"
        ))
        .bind(name.as_str())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(RoleRow::into_role)
        .transpose()
    }

    async fn save(&self, role: &Role, change: &Change) -> Result<(), AppError> {
        let mut tx = self.begin().await?;
        let saved_rows = sqlx::query(
            "INSERT INTO access.roles (id, name, description, built_in, built_in_revision) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (name) DO UPDATE SET \
                 description = EXCLUDED.description, built_in = EXCLUDED.built_in, \
                 built_in_revision = EXCLUDED.built_in_revision \
             WHERE access.roles.id = EXCLUDED.id \
                 AND COALESCE(access.roles.built_in_revision, -1) \
                     <= COALESCE(EXCLUDED.built_in_revision, -1)",
        )
        .bind(role.id().as_uuid())
        .bind(role.name().as_str())
        .bind(role.description())
        .bind(role.is_built_in())
        .bind(revision_column(role.built_in_revision())?)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?
        .rows_affected();
        saved(saved_rows)?;
        commit(tx, change, true).await.map(drop)
    }

    async fn install(
        &self,
        role: &Role,
        policies: &[PolicyName],
        change: &Change,
    ) -> Result<(), AppError> {
        // As for a policy: whichever index a conflict is on, it counts.
        let mut tx = self.begin().await?;
        let installed_rows = sqlx::query(
            "INSERT INTO access.roles (id, name, description, built_in, built_in_revision) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT DO NOTHING",
        )
        .bind(role.id().as_uuid())
        .bind(role.name().as_str())
        .bind(role.description())
        .bind(role.is_built_in())
        .bind(revision_column(role.built_in_revision())?)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?
        .rows_affected();
        saved(installed_rows)?;
        for policy in policies {
            sqlx::query(concat!(
                "INSERT INTO access.role_policies (role_id, policy_id, attached_at) VALUES ($1, ",
                policy_id!(2),
                ", $3) ON CONFLICT DO NOTHING"
            ))
            .bind(role.id().as_uuid())
            .bind(policy.as_str())
            .bind(PgTimestamp::from(change.at))
            .execute(&mut *tx)
            .await
            .map_err(unknown)?;
        }
        commit(tx, change, true).await.map(drop)
    }

    async fn sync(&self, role: &Role, change: &Change) -> Result<(), AppError> {
        // As for a policy: an update, which brings nothing back. An admin may
        // have deleted a role once another server had retired it.
        let mut tx = self.begin().await?;
        let synced_rows = sqlx::query(
            "UPDATE access.roles \
             SET description = $3, built_in = $4, built_in_revision = $5 \
             WHERE name = $1 AND id = $2 AND built_in \
                 AND COALESCE(built_in_revision, -1) <= COALESCE($5, -1)",
        )
        .bind(role.name().as_str())
        .bind(role.id().as_uuid())
        .bind(role.description())
        .bind(role.is_built_in())
        .bind(revision_column(role.built_in_revision())?)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?
        .rows_affected();
        saved(synced_rows)?;
        commit(tx, change, true).await.map(drop)
    }

    async fn delete(&self, name: &RoleName, change: &Change) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        // Attachments and assignments, to principals and groups, go with it
        // (ON DELETE CASCADE).
        let deleted = sqlx::query("DELETE FROM access.roles WHERE name = $1")
            .bind(name.as_str())
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        commit(tx, change, deleted.rows_affected() > 0).await
    }

    async fn attach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let attached = sqlx::query(concat!(
            "INSERT INTO access.role_policies (role_id, policy_id, attached_at) VALUES (",
            role_id!(1),
            ", ",
            policy_id!(2),
            ", $3) ON CONFLICT DO NOTHING"
        ))
        .bind(role.as_str())
        .bind(policy.as_str())
        .bind(PgTimestamp::from(change.at))
        .execute(&mut *tx)
        .await
        .map_err(unknown)?;
        commit(tx, change, attached.rows_affected() > 0).await
    }

    async fn detach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let detached = sqlx::query(concat!(
            "DELETE FROM access.role_policies WHERE role_id = ",
            role_id!(1),
            " AND policy_id = ",
            policy_id!(2)
        ))
        .bind(role.as_str())
        .bind(policy.as_str())
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        commit(tx, change, detached.rows_affected() > 0).await
    }

    async fn roles_of(&self, principal_id: Uuid) -> Result<Vec<Role>, AppError> {
        sqlx::query_as::<_, RoleRow>(concat!(
            "SELECT ",
            role_columns!(),
            " FROM access.role_assignments a \
             JOIN access.roles r ON r.id = a.role_id \
             WHERE a.principal_id = $1 \
             ORDER BY r.name COLLATE \"C\""
        ))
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
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let assigned = sqlx::query(concat!(
            "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at) \
             VALUES ($1, ",
            role_id!(2),
            ", $3) ON CONFLICT DO NOTHING"
        ))
        .bind(principal_id)
        .bind(role.as_str())
        .bind(PgTimestamp::from(change.at))
        .execute(&mut *tx)
        .await
        .map_err(unknown)?;
        commit(tx, change, assigned.rows_affected() > 0).await
    }

    async fn revoke(
        &self,
        principal_id: Uuid,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let revoked = sqlx::query(concat!(
            "DELETE FROM access.role_assignments WHERE principal_id = $1 AND role_id = ",
            role_id!(2)
        ))
        .bind(principal_id)
        .bind(role.as_str())
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        commit(tx, change, revoked.rows_affected() > 0).await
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

    async fn save(&self, group: &Group, change: &Change) -> Result<(), AppError> {
        let mut tx = self.begin().await?;
        let saved_rows = sqlx::query(
            "INSERT INTO access.groups (id, name, description) VALUES ($1, $2, $3) \
             ON CONFLICT (name) DO UPDATE SET description = EXCLUDED.description \
             WHERE access.groups.id = EXCLUDED.id",
        )
        .bind(group.id().as_uuid())
        .bind(group.name().as_str())
        .bind(group.description())
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?
        .rows_affected();
        saved(saved_rows)?;
        commit(tx, change, true).await.map(drop)
    }

    async fn delete(&self, name: &GroupName, change: &Change) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        // Members, roles and policies go with it (ON DELETE CASCADE).
        let deleted = sqlx::query("DELETE FROM access.groups WHERE name = $1")
            .bind(name.as_str())
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        commit(tx, change, deleted.rows_affected() > 0).await
    }

    async fn assign_role(
        &self,
        group: &GroupName,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let assigned = sqlx::query(concat!(
            "INSERT INTO access.group_roles (group_id, role_id, assigned_at) VALUES (",
            group_id!(1),
            ", ",
            role_id!(2),
            ", $3) ON CONFLICT DO NOTHING"
        ))
        .bind(group.as_str())
        .bind(role.as_str())
        .bind(PgTimestamp::from(change.at))
        .execute(&mut *tx)
        .await
        .map_err(unknown)?;
        commit(tx, change, assigned.rows_affected() > 0).await
    }

    async fn revoke_role(
        &self,
        group: &GroupName,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let revoked = sqlx::query(concat!(
            "DELETE FROM access.group_roles WHERE group_id = ",
            group_id!(1),
            " AND role_id = ",
            role_id!(2)
        ))
        .bind(group.as_str())
        .bind(role.as_str())
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        commit(tx, change, revoked.rows_affected() > 0).await
    }

    async fn attach_policy(
        &self,
        group: &GroupName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let attached = sqlx::query(concat!(
            "INSERT INTO access.group_policies (group_id, policy_id, attached_at) VALUES (",
            group_id!(1),
            ", ",
            policy_id!(2),
            ", $3) ON CONFLICT DO NOTHING"
        ))
        .bind(group.as_str())
        .bind(policy.as_str())
        .bind(PgTimestamp::from(change.at))
        .execute(&mut *tx)
        .await
        .map_err(unknown)?;
        commit(tx, change, attached.rows_affected() > 0).await
    }

    async fn detach_policy(
        &self,
        group: &GroupName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let detached = sqlx::query(concat!(
            "DELETE FROM access.group_policies WHERE group_id = ",
            group_id!(1),
            " AND policy_id = ",
            policy_id!(2)
        ))
        .bind(group.as_str())
        .bind(policy.as_str())
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        commit(tx, change, detached.rows_affected() > 0).await
    }

    async fn add_member(
        &self,
        group: &GroupName,
        principal_id: Uuid,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let added = sqlx::query(concat!(
            "INSERT INTO access.group_members (group_id, principal_id, added_at) VALUES (",
            group_id!(1),
            ", $2, $3) ON CONFLICT DO NOTHING"
        ))
        .bind(group.as_str())
        .bind(principal_id)
        .bind(PgTimestamp::from(change.at))
        .execute(&mut *tx)
        .await
        .map_err(unknown)?;
        commit(tx, change, added.rows_affected() > 0).await
    }

    async fn remove_member(
        &self,
        group: &GroupName,
        principal_id: Uuid,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let removed = sqlx::query(concat!(
            "DELETE FROM access.group_members WHERE group_id = ",
            group_id!(1),
            " AND principal_id = $2"
        ))
        .bind(group.as_str())
        .bind(principal_id)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        commit(tx, change, removed.rows_affected() > 0).await
    }

    // From the reader: a list may lag a moment behind the writes.
    async fn members(
        &self,
        group: &GroupName,
        page: PageRequest,
    ) -> Result<Page<Member>, AppError> {
        let mut query = QueryBuilder::new(
            "SELECT principal_id, added_at FROM access.group_members \
             WHERE group_id = (SELECT id FROM access.groups WHERE name = ",
        );
        query.push_bind(group.as_str()).push(")");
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
             JOIN access.groups g ON g.id = m.group_id \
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
impl ChangeLog for PgAccessStore {
    // From the reader: a list may lag a moment behind the writes.
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        list_changes(self.db.reader(), CHANGES, filter, &page).await
    }
}

#[async_trait]
impl GrantRepository for PgAccessStore {
    async fn forget(&self, principal_id: Uuid, change: &Change) -> Result<bool, AppError> {
        let mut tx = self.begin().await?;
        let mut removed = 0;
        for statement in [
            "DELETE FROM access.role_assignments WHERE principal_id = $1",
            "DELETE FROM access.group_members WHERE principal_id = $1",
            "DELETE FROM access.principal_policies WHERE principal_id = $1",
        ] {
            removed += sqlx::query(statement)
                .bind(principal_id)
                .execute(&mut *tx)
                .await
                .map_err(AppError::internal)?
                .rows_affected();
        }
        commit(tx, change, removed > 0).await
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
                 SELECT g.id, g.name FROM access.group_members m \
                 JOIN access.groups g ON g.id = m.group_id \
                 WHERE m.principal_id = $1 \
             ), caller_roles AS ( \
                 SELECT r.id, r.name FROM access.role_assignments a \
                 JOIN access.roles r ON r.id = a.role_id \
                 WHERE a.principal_id = $1 \
                 UNION \
                 SELECT r.id, r.name FROM access.group_roles gr \
                 JOIN caller_groups g ON g.id = gr.group_id \
                 JOIN access.roles r ON r.id = gr.role_id \
                 UNION \
                 SELECT id, name FROM access.roles WHERE name = $2 \
             ), caller_policies AS ( \
                 SELECT rp.policy_id FROM access.role_policies rp \
                 JOIN caller_roles r ON r.id = rp.role_id \
                 UNION \
                 SELECT policy_id FROM access.principal_policies WHERE principal_id = $1 \
                 UNION \
                 SELECT gp.policy_id FROM access.group_policies gp \
                 JOIN caller_groups g ON g.id = gp.group_id \
             ) \
             SELECT 'group' AS kind, name, NULL::uuid AS id, NULL::text AS description, \
                 NULL::text AS document, NULL::boolean AS built_in, \
                 NULL::integer AS built_in_revision, \
                 NULL::timestamptz AS created_at, NULL::timestamptz AS updated_at \
             FROM caller_groups \
             UNION ALL \
             SELECT 'role', name, NULL, NULL, NULL, NULL, NULL, NULL, NULL FROM caller_roles \
             UNION ALL \
             SELECT 'policy', p.name, p.id, p.description, p.document::text, p.built_in, \
                 p.built_in_revision, p.created_at, p.updated_at \
             FROM caller_policies c JOIN access.policies p ON p.id = c.policy_id",
        )
        .bind(principal_id)
        .bind(implicit.as_str())
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        let mut groups = BTreeSet::new();
        // The implicit role applies whether or not it is installed yet.
        let mut roles = BTreeSet::from([implicit.as_str().to_owned()]);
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
