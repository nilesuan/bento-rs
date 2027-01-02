//! Puts right the row of a principal, a role or a group that does not count
//! (ADR 0182), for `clear-grants`: its lists are emptied, and what is left is
//! signed.
//!
//! All else that changes a row checks it first, and refuses one that does not
//! count. This is the one that does not, so it takes no other: of what the
//! database gives, it compares the ids with those that it asked for, as all
//! else does.

use access_domain::{
    AccessError, BrokenHolder, Emptied, EmptyHolder, GrantKind, HolderId, PolicyId, RoleId,
    TakenAway,
};
use kernel::{AppError, Change, TenantId};
use platform::{
    config::EncryptionMode,
    crypto::{SignedRow, SignedTable},
};
use uuid::Uuid;

use super::{
    Edit, POLICY_TAKEN_OFF_ROLE, PgAccessStore, group_row, name_taken, revision_column, role_row,
    rows::{
        GROUPS, POLICIES, PRINCIPALS, ROLE_POLICIES_TAKEN_OFF, ROLES, links_of_another,
        not_asked_for, not_emptied, not_given, row_in, unless_it_counts, who_has_the_row,
    },
    tenants_row_of,
};

/// Takes all that `$1` has on one of its lists off it. For each, it gives
/// whose list that was, the id of what was on it, and the row that has this
/// id, with its name.
struct Emptying {
    kind: GrantKind,
    /// The table of what is on the list.
    items: SignedTable,
    statement: &'static str,
}

macro_rules! emptying {
    ($kind:ident: $item:literal of $owner:literal on $list:literal, in $table:literal, $items:ident) => {
        Emptying {
            kind: GrantKind::$kind,
            items: $items,
            // Whatever has no name any more is on the list all the same.
            statement: concat!(
                "WITH taken AS (DELETE FROM access.",
                $list,
                " WHERE ",
                $owner,
                " = $1 RETURNING ",
                $owner,
                " AS owner, ",
                $item,
                " AS id) SELECT taken.owner, taken.id, named.id, COALESCE(named.name, '') \
                 FROM taken LEFT JOIN access.",
                $table,
                " AS named ON named.id = taken.id"
            ),
        }
    };
}

const OF_A_PRINCIPAL: &[Emptying] = &[
    emptying!(Role: "role_id" of "principal_id" on "role_assignments", in "roles", ROLES),
    emptying!(Group: "group_id" of "principal_id" on "group_members", in "groups", GROUPS),
    emptying!(Policy: "policy_id" of "principal_id" on "principal_policies", in "policies", POLICIES),
];
const OF_A_ROLE: &[Emptying] =
    &[emptying!(Policy: "policy_id" of "role_id" on "role_policies", in "policies", POLICIES)];
const OF_A_GROUP: &[Emptying] = &[
    emptying!(Role: "role_id" of "group_id" on "group_roles", in "roles", ROLES),
    emptying!(Policy: "policy_id" of "group_id" on "group_policies", in "policies", POLICIES),
];

pub(super) async fn tenant_of(
    store: &PgAccessStore,
    holder: HolderId,
) -> Result<Option<TenantId>, AppError> {
    if !store.db.has_tenants() {
        return Ok(None);
    }
    let (statement, id) = match holder {
        // They may have something on a list, and no row.
        HolderId::Principal(id) => (
            "SELECT tenant_id FROM ( \
                 SELECT 0 AS place, tenant_id FROM access.principals WHERE id = $1 \
                 UNION SELECT 1, tenant_id FROM access.role_assignments WHERE principal_id = $1 \
                 UNION SELECT 1, tenant_id FROM access.group_members WHERE principal_id = $1 \
                 UNION SELECT 1, tenant_id FROM access.principal_policies WHERE principal_id = $1 \
             ) AS found ORDER BY place, tenant_id LIMIT 1",
            id,
        ),
        HolderId::Role(id) => (
            "SELECT tenant_id FROM access.roles WHERE id = $1",
            id.as_uuid(),
        ),
        HolderId::Group(id) => (
            "SELECT tenant_id FROM access.groups WHERE id = $1",
            id.as_uuid(),
        ),
    };
    let tenant: Option<Uuid> = sqlx::query_scalar(statement)
        .bind(id)
        .fetch_optional(store.db.across_tenants().writer())
        .await
        .map_err(AppError::internal)?;
    Ok(tenant.and_then(TenantId::from_uuid))
}

pub(super) async fn find_broken(
    store: &PgAccessStore,
    holder: HolderId,
) -> Result<BrokenHolder, AppError> {
    let mut edit = begin(store).await?;
    let broken = edit.broken(holder).await?;
    edit.leave().await?;
    Ok(broken)
}

pub(super) async fn clear(
    store: &PgAccessStore,
    holder: &EmptyHolder,
    change: &Change,
) -> Result<Emptied, AppError> {
    let mut edit = begin(store).await?;
    // Again, since the row may have been put right since it was found.
    edit.broken(holder.id()).await?;
    let taken_away = edit.empty(holder.id()).await?;
    let held_by = edit.write_emptied(holder, change).await?;
    edit.save(change).await?;
    Ok(Emptied {
        taken_away,
        held_by,
    })
}

/// Begins a change, once this program can tell what counts: with another root
/// key each row would seem broken, and be emptied. So would each whose version
/// of the key is lost, which [`ModuleKeys::lock_broken`] refuses.
///
/// [`ModuleKeys::lock_broken`]: platform::crypto::ModuleKeys::lock_broken
async fn begin(store: &PgAccessStore) -> Result<Edit, AppError> {
    store.keys.can_tell_what_counts().await?;
    store.begin().await
}

impl Edit {
    /// The table that has the row of `holder`, and its id there. For a built-in
    /// role, in a tenant, that of the tenant's row of it, by the id of either.
    fn place(&self, holder: HolderId) -> (SignedTable, Uuid) {
        match holder {
            HolderId::Principal(row) => (PRINCIPALS, row),
            HolderId::Role(id) => {
                let ships = self.shipped.roles().any(|(built_in, _)| built_in == id);
                let tenant = self.tenant.filter(|_| ships);
                (ROLES, row_in(tenant, id.as_uuid()))
            }
            HolderId::Group(id) => (GROUPS, id.as_uuid()),
        }
    }

    /// The role whose row is `row`: another one than the row says, where that is
    /// a tenant's of a built-in role.
    fn role_of(&self, row: Uuid) -> RoleId {
        let mut built_in = self.shipped.roles().map(|(id, _)| id);
        let its = built_in.find(|id| row_in(self.tenant, id.as_uuid()) == row);
        its.unwrap_or(RoleId::from_uuid(row))
    }

    /// What the row of `holder` says, which stays as it is until this ends.
    /// Fails if it counts, or if there is none.
    async fn broken(&mut self, holder: HolderId) -> Result<BrokenHolder, AppError> {
        let (table, id) = self.place(holder);
        if matches!(holder, HolderId::Principal(_)) {
            self.add_row_of_owner(id).await?;
        }
        // It locks the row, so nobody else changes it from here on.
        let broken = self.keys.lock_broken(&mut self.tx, &table, id).await;
        let broken = broken.map_err(unless_it_counts)?;
        let named = match holder {
            HolderId::Principal(_) => {
                "SELECT id, '', '', principal_id FROM access.principals WHERE id = $1"
            }
            HolderId::Role(_) => {
                "SELECT id, name, description, NULL::uuid FROM access.roles WHERE id = $1"
            }
            HolderId::Group(_) => {
                "SELECT id, name, description, NULL::uuid FROM access.groups WHERE id = $1"
            }
        };
        let rows: Vec<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(named)
            .bind(id)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        if let Some((other, ..)) = rows.iter().find(|(found, ..)| *found != id) {
            return Err(not_asked_for(&table, *other));
        }
        let row = rows.into_iter().next().ok_or(AccessError::NoSuchRow)?;
        let (_, name, description, says) = row;
        if broken.is_none() {
            return Err(match self.keys.mode() {
                EncryptionMode::On => AccessError::RowCounts.into(),
                EncryptionMode::Both | EncryptionMode::Off => AccessError::EveryRowCounts.into(),
            });
        }
        Ok(match holder {
            HolderId::Principal(row) => BrokenHolder::Principal {
                row,
                who: who_has_the_row(row, self.tenant, says),
            },
            HolderId::Role(_) => BrokenHolder::Role {
                id: self.role_of(id),
                name,
                description,
            },
            HolderId::Group(id) => BrokenHolder::Group {
                id,
                name,
                description,
            },
        })
    }

    /// Adds the row of a principal who has something on a list and no row,
    /// which would sign it. Nothing has signed the one that it adds.
    async fn add_row_of_owner(&mut self, id: Uuid) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO access.principals (id) SELECT $1 \
             WHERE EXISTS (SELECT 1 FROM access.role_assignments WHERE principal_id = $1) \
                 OR EXISTS (SELECT 1 FROM access.group_members WHERE principal_id = $1) \
                 OR EXISTS (SELECT 1 FROM access.principal_policies WHERE principal_id = $1) \
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .execute(&mut *self.tx)
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    /// Takes everything off the lists of `holder`. What that was.
    async fn empty(&mut self, holder: HolderId) -> Result<Vec<TakenAway>, AppError> {
        let lists = match holder {
            HolderId::Principal(_) => OF_A_PRINCIPAL,
            HolderId::Role(_) => OF_A_ROLE,
            HolderId::Group(_) => OF_A_GROUP,
        };
        let (_, id) = self.place(holder);
        let mut taken_away = Vec::new();
        for Emptying {
            kind,
            items,
            statement,
        } in lists
        {
            let taken: Vec<(Uuid, Uuid, Option<Uuid>, String)> = sqlx::query_as(*statement)
                .bind(id)
                .fetch_all(&mut *self.tx)
                .await
                .map_err(AppError::internal)?;
            let mut off = Vec::new();
            for (owner, item, named, name) in taken {
                if owner != id {
                    return Err(links_of_another(owner, id));
                }
                if let Some(other) = named.filter(|named| *named != item) {
                    return Err(not_asked_for(items, other));
                }
                // A tenant does not see the row of what is built in.
                let name = self.built_in_name(*kind, item).unwrap_or(name);
                off.push(TakenAway {
                    kind: *kind,
                    id: item,
                    name,
                });
            }
            off.sort_by(|one, other| (&one.name, one.id).cmp(&(&other.name, other.id)));
            taken_away.append(&mut off);
        }
        if matches!(holder, HolderId::Role(_)) {
            // That one says what the role did not have.
            self.delete_links(
                "DELETE FROM access.role_policies_taken_off WHERE role_id = $1 RETURNING role_id",
                id,
            )
            .await?;
        }
        Ok(taken_away)
    }

    /// What the code calls `id`, in a tenant.
    fn built_in_name(&self, kind: GrantKind, id: Uuid) -> Option<String> {
        self.tenant?;
        match kind {
            GrantKind::Role => {
                let mut roles = self.shipped.roles();
                let role = roles.find(|(role, _)| role.as_uuid() == id);
                role.map(|(_, name)| name.to_string())
            }
            GrantKind::Group => None,
            GrantKind::Policy => {
                let policy = self.shipped.policy(PolicyId::from_uuid(id));
                policy.map(|policy| policy.name().to_string())
            }
        }
    }

    /// The row of `role`, whose lists are empty, to be written and signed. In a
    /// tenant, what ships with a built-in role is taken off it, so that it has
    /// nothing there either.
    async fn emptied_role(
        &mut self,
        role: &access_domain::Role,
        change: &Change,
    ) -> Result<(access_domain::Role, SignedRow), AppError> {
        let (_, id) = self.place(HolderId::Role(role.id()));
        if id == role.id().as_uuid() {
            return Ok((role.clone(), role_row(role, self.tenant)?));
        }
        let role_there = tenants_row_of(self.tenant, role.id(), role.name().as_str())?;
        let mut row = role_row(&role_there, self.tenant)?;
        let ships: Vec<PolicyId> = self.shipped.with_role(role.id()).collect();
        for policy in ships {
            let policy = policy.as_uuid();
            row.add(&ROLE_POLICIES_TAKEN_OFF, policy);
            self.insert(&POLICY_TAKEN_OFF_ROLE, id, policy, change)
                .await?;
        }
        Ok((role_there, row))
    }

    /// Writes the row of `holder`, whose lists are empty now, and signs it.
    /// How many have it on a list of theirs.
    async fn write_emptied(
        &mut self,
        holder: &EmptyHolder,
        change: &Change,
    ) -> Result<u64, AppError> {
        let (table, id) = self.place(holder.id());
        let mut of = id;
        let (row, written, held_by) = match holder {
            EmptyHolder::Principal { .. } => {
                (PRINCIPALS.new_row(id, &[])?, vec![id], "SELECT 0::bigint")
            }
            EmptyHolder::Role(role) => {
                // Who has it has the id of the role on a list.
                of = role.id().as_uuid();
                let (role, row) = self.emptied_role(role, change).await?;
                let update = sqlx::query_scalar(
                    "UPDATE access.roles \
                     SET name = $2, description = $3, built_in = $4, built_in_revision = $5 \
                     WHERE id = $1 RETURNING id",
                )
                .bind(role.id().as_uuid())
                .bind(role.name().as_str())
                .bind(role.description())
                .bind(role.is_built_in())
                .bind(revision_column(role.built_in_revision())?);
                let written = update.fetch_all(&mut *self.tx).await;
                (
                    row,
                    written.map_err(name_taken)?,
                    "SELECT (SELECT count(*) FROM access.role_assignments WHERE role_id = $1) \
                          + (SELECT count(*) FROM access.group_roles WHERE role_id = $1)",
                )
            }
            EmptyHolder::Group(group) => {
                let update = sqlx::query_scalar(
                    "UPDATE access.groups SET name = $2, description = $3 WHERE id = $1 \
                     RETURNING id",
                )
                .bind(group.id().as_uuid())
                .bind(group.name().as_str())
                .bind(group.description());
                let written = update.fetch_all(&mut *self.tx).await;
                (
                    group_row(group, self.tenant)?,
                    written.map_err(name_taken)?,
                    "SELECT count(*) FROM access.group_members WHERE group_id = $1",
                )
            }
        };
        if written != [id] {
            return Err(not_given(&table, id));
        }
        self.sign(&table, &[row]).await?;
        // It counts now, unless the database hid something that is on a list.
        let broken = self.keys.lock_broken(&mut self.tx, &table, id).await;
        if broken.map_err(unless_it_counts)?.is_some() {
            return Err(not_emptied(&table, id));
        }
        let held_by: i64 = sqlx::query_scalar(held_by)
            .bind(of)
            .fetch_one(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        u64::try_from(held_by).map_err(AppError::internal)
    }
}
