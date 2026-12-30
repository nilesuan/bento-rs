//! What is stored about who holds what, for an operator who looks at it,
//! whether it counts or not (ADR 0183).

use access_domain::{Holds, Standing, Stored, StoredGrants, StoredPolicy};
use async_trait::async_trait;
use kernel::AppError;
use platform::{
    config::EncryptionMode,
    crypto::{Opener, Unsigned},
};
use uuid::Uuid;

use super::{
    PgAccessStore,
    rows::{AnyRow, group_rows, policy_rows, principal_rows, role_rows},
};

#[async_trait]
impl StoredGrants for PgAccessStore {
    async fn all(&self) -> Result<Stored, AppError> {
        let rows: Vec<AnyRow> = sqlx::query_as(concat!(
            policy_rows!(""),
            " UNION ALL ",
            role_rows!(""),
            " UNION ALL ",
            group_rows!("")
        ))
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        let mut stored = Stored::default();
        let looked = self.look(rows).await?;
        for row in looked {
            match row {
                Looked::Policy(policy) => stored.policies.push(policy),
                Looked::Role(role) => stored.roles.push(role),
                Looked::Group(group) => stored.groups.push(group),
                Looked::Principal(_) => {}
            }
        }
        stored.policies.sort_by(|a, b| a.name.cmp(&b.name));
        stored.roles.sort_by(|a, b| a.name.cmp(&b.name));
        stored.groups.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(stored)
    }

    async fn holders(
        &self,
        roles: &[Uuid],
        groups: &[Uuid],
        policies: &[Uuid],
    ) -> Result<Vec<Holds>, AppError> {
        let rows: Vec<AnyRow> = sqlx::query_as(principal_rows!(
            "SELECT principal_id AS id FROM access.role_assignments WHERE role_id = ANY($1) \
             UNION SELECT principal_id FROM access.group_members WHERE group_id = ANY($2) \
             UNION SELECT principal_id FROM access.principal_policies WHERE policy_id = ANY($3)"
        ))
        .bind(roles)
        .bind(groups)
        .bind(policies)
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        let mut holders: Vec<_> = self
            .look(rows)
            .await?
            .into_iter()
            .filter_map(|row| match row {
                Looked::Principal(principal) => Some(principal),
                Looked::Policy(_) | Looked::Role(_) | Looked::Group(_) => None,
            })
            .collect();
        holders.sort_by_key(|holder| holder.id);
        Ok(holders)
    }
}

/// A row, and how it stands.
enum Looked {
    Policy(StoredPolicy),
    Role(Holds),
    Group(Holds),
    Principal(Holds),
}

impl PgAccessStore {
    async fn look(&self, rows: Vec<AnyRow>) -> Result<Vec<Looked>, AppError> {
        let opener = self.keys.to_read(rows.iter().map(AnyRow::version)).await?;
        let mode = self.keys.mode();
        rows.into_iter()
            .map(|row| look_at(row, &opener, mode))
            .collect()
    }
}

fn look_at(row: AnyRow, opener: &Opener, mode: EncryptionMode) -> Result<Looked, AppError> {
    Ok(match row {
        AnyRow::Policy(row) => {
            let (policy, unsigned) = opener.look(row)?;
            Looked::Policy(StoredPolicy {
                id: policy.id,
                document: policy.document(),
                name: policy.name,
                standing: standing(unsigned, mode),
            })
        }
        AnyRow::Role(row) => {
            let (role, unsigned) = opener.look(row)?;
            Looked::Role(Holds {
                id: role.id,
                name: role.name,
                roles: Vec::new(),
                groups: Vec::new(),
                policies: in_order(role.policies),
                standing: standing(unsigned, mode),
            })
        }
        AnyRow::Group(row) => {
            let (group, unsigned) = opener.look(row)?;
            Looked::Group(Holds {
                id: group.id,
                name: group.name,
                roles: in_order(group.roles),
                groups: Vec::new(),
                policies: in_order(group.policies),
                standing: standing(unsigned, mode),
            })
        }
        AnyRow::Principal(row) => {
            let (principal, unsigned) = opener.look(row)?;
            Looked::Principal(Holds {
                id: principal.id,
                name: String::new(),
                roles: in_order(principal.roles),
                groups: in_order(principal.groups),
                policies: in_order(principal.policies),
                standing: standing(unsigned, mode),
            })
        }
    })
}

fn in_order(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort_unstable();
    ids
}

/// With `APP_ENCRYPTION` set to `off`, nothing is signed, and nothing needs
/// to be.
fn standing(unsigned: Option<Unsigned>, mode: EncryptionMode) -> Standing {
    match (unsigned, mode) {
        (None, _) | (Some(_), EncryptionMode::Off) => Standing::Counts,
        (Some(why), EncryptionMode::Both) => Standing::NotSigned(why.to_string()),
        (Some(why), EncryptionMode::On) => Standing::DoesNotCount(why.to_string()),
    }
}
