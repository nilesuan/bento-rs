//! What is stored about who holds what, for an operator who looks at it,
//! whether it counts or not (ADR 0183).

use access_domain::{
    Holds, PolicyId, RoleId, Shipped, Standing, Stored, StoredGrants, StoredPolicy,
};
use async_trait::async_trait;
use kernel::{AppError, TenantId};
use platform::{
    config::EncryptionMode,
    crypto::{OfSignedTable, Opener, Signed, Unsigned},
};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{
    BUILT_INS, ONE_SNAPSHOT, PgAccessStore,
    rows::{
        AnyRow, GroupRow, Named, PolicyRow, PrincipalRow, RoleRow, group_rows, is_of, policy_rows,
        principal_rows, role_rows, row_in,
    },
};

/// The roles, groups and policies of whoever is asked about.
const ALL: &str = concat!(
    policy_rows!(""),
    " UNION ALL ",
    role_rows!(""),
    " UNION ALL ",
    group_rows!("")
);

#[async_trait]
impl StoredGrants for PgAccessStore {
    async fn all(&self) -> Result<Stored, AppError> {
        let tenant = self.tenant()?;
        let tx = self.db.writer().begin_with(ONE_SNAPSHOT).await;
        let mut tx = tx.map_err(AppError::internal)?;
        let rows = sqlx::query_as(ALL).fetch_all(&mut *tx).await;
        let rows = rows.map_err(AppError::internal)?;
        let mut looked = self.look(&mut tx, rows, tenant).await?;
        if let Some(tenant) = tenant {
            let deployments = self.db.of_the_deployment();
            let on = deployments.go_on_with(&mut tx).await;
            on.map_err(AppError::internal)?;
            let none: &[Uuid] = &[];
            let rows = sqlx::query_as(BUILT_INS).bind(none).bind(none);
            let rows = rows.fetch_all(&mut *tx).await.map_err(AppError::internal)?;
            let built_in = self.look(&mut tx, rows, None).await?;
            looked.add_built_ins(tenant, built_in, &self.shipped);
        }
        tx.commit().await.map_err(AppError::internal)?;
        Ok(looked.stored())
    }

    async fn holders(
        &self,
        roles: &[Uuid],
        groups: &[Uuid],
        policies: &[Uuid],
    ) -> Result<Vec<Holds>, AppError> {
        let tenant = self.tenant()?;
        let tx = self.db.writer().begin_with(ONE_SNAPSHOT).await;
        let mut tx = tx.map_err(AppError::internal)?;
        let rows: Vec<AnyRow> = sqlx::query_as(principal_rows!(
            "SELECT principal_id AS id FROM access.role_assignments WHERE role_id = ANY($1) \
             UNION SELECT principal_id FROM access.group_members WHERE group_id = ANY($2) \
             UNION SELECT principal_id FROM access.principal_policies WHERE policy_id = ANY($3)"
        ))
        .bind(roles)
        .bind(groups)
        .bind(policies)
        .fetch_all(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        let looked = self.look(&mut tx, rows, tenant).await?;
        tx.commit().await.map_err(AppError::internal)?;
        let holders = looked.principals.into_iter().map(|(row, standing)| Holds {
            // An id that nobody has, where a tenant's row does not say who it
            // is.
            id: row.who(tenant).unwrap_or(row.id),
            name: String::new(),
            roles: in_order(row.roles),
            groups: in_order(row.groups),
            policies: in_order(row.policies),
            standing,
        });
        let mut holders: Vec<_> = holders.collect();
        holders.sort_by_key(|holder| holder.id);
        Ok(holders)
    }
}

/// Rows, and how each stands.
#[derive(Default)]
struct Looked {
    policies: Vec<(PolicyRow, Standing)>,
    roles: Vec<(RoleRow, Standing)>,
    groups: Vec<(GroupRow, Standing)>,
    principals: Vec<(PrincipalRow, Standing)>,
}

impl PgAccessStore {
    /// How `rows` stand, which were asked for of `tenant`. A row that is
    /// somebody else's is left out: whoever turned tenants off again may see
    /// those, if the login owns the tables.
    async fn look(
        &self,
        conn: &mut PgConnection,
        rows: Vec<AnyRow>,
        tenant: Option<TenantId>,
    ) -> Result<Looked, AppError> {
        let versions = rows.iter().map(AnyRow::version);
        let opener = self.keys.to_read_on(conn, versions).await?;
        let mode = self.keys.mode();
        let mut looked = Looked::default();
        for row in rows {
            match row {
                AnyRow::Policy(row) => looked.policies.push(look_at(row, &opener, mode)?),
                AnyRow::Role(row) => looked.roles.push(look_at(row, &opener, mode)?),
                AnyRow::Group(row) => looked.groups.push(look_at(row, &opener, mode)?),
                AnyRow::Principal(row) => looked.principals.push(look_at(row, &opener, mode)?),
            }
        }
        looked
            .policies
            .retain(|(row, _)| is_of(row, tenant).is_ok());
        looked.roles.retain(|(row, _)| is_of(row, tenant).is_ok());
        looked.groups.retain(|(row, _)| is_of(row, tenant).is_ok());
        Ok(looked)
    }
}

impl Looked {
    /// Adds the built-in roles and policies of `deployments`, as they are in
    /// `tenant`, whose own these are. What the code ships counts there whatever
    /// the deployment's row of it does.
    fn add_built_ins(&mut self, tenant: TenantId, deployments: Self, shipped: &Shipped) {
        let roles = std::mem::take(&mut self.roles);
        let (changed, own): (Vec<_>, Vec<_>) = roles.into_iter().partition(|(row, _)| row.built_in);
        self.roles = own;
        for (role, standing) in deployments.roles {
            let its_row = row_in(Some(tenant), role.id());
            let changed = changed.iter().find(|(row, _)| row.id() == its_row);
            let ships = shipped
                .roles()
                .any(|(id, _)| id == RoleId::from_uuid(role.id()));
            let standing = match changed {
                Some((_, standing)) => standing.clone(),
                None if ships => Standing::Counts,
                None => standing,
            };
            let role = role.in_a_tenant(changed.map(|(row, _)| row), shipped);
            self.roles.push((role, standing));
        }
        for (policy, standing) in deployments.policies {
            let ships = shipped.policy(PolicyId::from_uuid(policy.id()));
            self.policies.push(match ships {
                Some(ships) => (PolicyRow::of_the_code(ships), Standing::Counts),
                None => (policy, standing),
            });
        }
    }

    fn stored(self) -> Stored {
        let policies = self.policies.into_iter();
        let policies = policies.map(|(policy, standing)| StoredPolicy {
            id: policy.id,
            document: policy.document(),
            name: policy.name,
            standing,
        });
        let roles = self.roles.into_iter().map(|(role, standing)| Holds {
            id: role.id,
            name: role.name,
            roles: Vec::new(),
            groups: Vec::new(),
            policies: in_order(role.policies),
            standing,
        });
        let groups = self.groups.into_iter().map(|(group, standing)| Holds {
            id: group.id,
            name: group.name,
            roles: in_order(group.roles),
            groups: Vec::new(),
            policies: in_order(group.policies),
            standing,
        });
        let mut stored = Stored {
            policies: policies.collect(),
            roles: roles.collect(),
            groups: groups.collect(),
        };
        stored.policies.sort_by(|a, b| a.name.cmp(&b.name));
        stored.roles.sort_by(|a, b| a.name.cmp(&b.name));
        stored.groups.sort_by(|a, b| a.name.cmp(&b.name));
        stored
    }
}

fn look_at<T: OfSignedTable>(
    row: Signed<T>,
    opener: &Opener,
    mode: EncryptionMode,
) -> Result<(T, Standing), AppError> {
    let (row, unsigned) = opener.look(row)?;
    Ok((row, standing(unsigned, mode)))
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
