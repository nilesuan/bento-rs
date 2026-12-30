//! Puts right the row of a principal, a role or a group that does not count
//! (ADR 0182), for `clear-grants`: its lists are emptied, and what is left is
//! signed.
//!
//! All else that changes a row checks it first, and refuses one that does not
//! count. This is the one that does not, so it takes no other: of what the
//! database gives, it compares the ids with those that it asked for, as all
//! else does.

use access_domain::{
    AccessError, BrokenHolder, Emptied, EmptyHolder, GrantKind, HolderId, TakenAway,
};
use kernel::{AppError, Change};
use platform::{config::EncryptionMode, crypto::SignedTable};
use uuid::Uuid;

use super::{
    Edit, PgAccessStore, group_row, name_taken, revision_column, role_row,
    rows::{
        GROUPS, POLICIES, PRINCIPALS, ROLES, links_of_another, not_asked_for, not_emptied,
        not_given, unless_it_counts,
    },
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
                " AS named ON named.id = taken.id ORDER BY 4, 2"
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

/// The table that has the row of `holder`, and its id there.
fn place(holder: HolderId) -> (SignedTable, Uuid) {
    match holder {
        HolderId::Principal(id) => (PRINCIPALS, id),
        HolderId::Role(id) => (ROLES, id.as_uuid()),
        HolderId::Group(id) => (GROUPS, id.as_uuid()),
    }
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
    let held_by = edit.write_emptied(holder).await?;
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
    /// What the row of `holder` says, which stays as it is until this ends.
    /// Fails if it counts, or if there is none.
    async fn broken(&mut self, holder: HolderId) -> Result<BrokenHolder, AppError> {
        let (table, id) = place(holder);
        if matches!(holder, HolderId::Principal(_)) {
            self.add_row_of_owner(id).await?;
        }
        // It locks the row, so nobody else changes it from here on.
        let broken = self.keys.lock_broken(&mut self.tx, &table, id).await;
        let broken = broken.map_err(unless_it_counts)?;
        let named = match holder {
            HolderId::Principal(_) => "SELECT id, '', '' FROM access.principals WHERE id = $1",
            HolderId::Role(_) => "SELECT id, name, description FROM access.roles WHERE id = $1",
            HolderId::Group(_) => "SELECT id, name, description FROM access.groups WHERE id = $1",
        };
        let rows: Vec<(Uuid, String, String)> = sqlx::query_as(named)
            .bind(id)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        if let Some((other, ..)) = rows.iter().find(|(found, ..)| *found != id) {
            return Err(not_asked_for(&table, *other));
        }
        let (_, name, description) = rows.into_iter().next().ok_or(AccessError::NoSuchRow)?;
        if broken.is_none() {
            return Err(match self.keys.mode() {
                EncryptionMode::On => AccessError::RowCounts.into(),
                EncryptionMode::Both | EncryptionMode::Off => AccessError::EveryRowCounts.into(),
            });
        }
        Ok(match holder {
            HolderId::Principal(id) => BrokenHolder::Principal(id),
            HolderId::Role(id) => BrokenHolder::Role {
                id,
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
        let (lists, id) = match holder {
            HolderId::Principal(id) => (OF_A_PRINCIPAL, id),
            HolderId::Role(id) => (OF_A_ROLE, id.as_uuid()),
            HolderId::Group(id) => (OF_A_GROUP, id.as_uuid()),
        };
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
            for (owner, item, named, name) in taken {
                if owner != id {
                    return Err(links_of_another(owner, id));
                }
                if let Some(other) = named.filter(|named| *named != item) {
                    return Err(not_asked_for(items, other));
                }
                taken_away.push(TakenAway {
                    kind: *kind,
                    id: item,
                    name,
                });
            }
        }
        Ok(taken_away)
    }

    /// Writes the row of `holder`, whose lists are empty now, and signs it.
    /// How many have it on a list of theirs.
    async fn write_emptied(&mut self, holder: &EmptyHolder) -> Result<u64, AppError> {
        let (table, id) = place(holder.id());
        let (row, written, held_by) = match holder {
            EmptyHolder::Principal(id) => {
                (PRINCIPALS.new_row(*id, &[])?, vec![*id], "SELECT 0::bigint")
            }
            EmptyHolder::Role(role) => {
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
                    role_row(role)?,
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
                    group_row(group)?,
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
            .bind(id)
            .fetch_one(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        u64::try_from(held_by).map_err(AppError::internal)
    }
}
