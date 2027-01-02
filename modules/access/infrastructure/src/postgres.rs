mod clear;
mod rows;
mod stored;

use std::{collections::BTreeSet, error::Error, sync::Arc};

use access_domain::{
    AccessError, BrokenHolder, CallerPolicies, ChangeLog, DoesNotCount, Emptied, EmptyHolder,
    GrantRepository, Group, GroupName, GroupRepository, HolderId, Layers, Member, Policy, PolicyId,
    PolicyName, PolicyRepository, PolicySource, Role, RoleId, RoleName, RoleRepository, Shipped,
    authorization::{self, PUTS},
};
use async_trait::async_trait;
use futures_util::future::join;
use kernel::{
    AppError, Author, Change, ChangeFilter, Page, PageRequest, TenantId, TimeAndId, Timestamp,
};
use platform::{
    config::EncryptionMode,
    crypto::{ModuleKeys, Sealer, Signature, Signed, SignedList, SignedRow, SignedTable, Unsigned},
    database::{CommonRead, Database, PgTimestamp, list_changes, push_page, record_change},
    tenants::Table,
};
use sqlx::{
    PgConnection, Postgres, QueryBuilder, Transaction, postgres::PgArguments, query::QueryAs,
};
use uuid::Uuid;

pub use rows::SIGNED;
use rows::{
    AnyRow, Checked, GROUP_MEMBERS, GROUP_POLICIES, GROUP_ROLES, GROUPS, GroupRow, Named, POLICIES,
    PRINCIPAL_POLICIES, PRINCIPALS, PolicyRow, ROLE_ASSIGNMENTS, ROLE_POLICIES,
    ROLE_POLICIES_TAKEN_OFF, ROLES, RoleRow, called, column_of, does_not_count, group_rows,
    groups_found, is_of, links_of_another, listed, not_asked_for, not_given, policy_name,
    policy_rows, principal_rows, role_name, role_rows, roles_found, row_in, sorted,
    unless_it_counts,
};

/// The access ports backed by Postgres: [`PolicyRepository`],
/// [`RoleRepository`], [`GroupRepository`], [`PolicySource`],
/// [`StoredGrants`](access_domain::StoredGrants) and [`ChangeLog`] over the
/// tables of the `access` schema.
///
/// Each write runs in a transaction that also saves its [`Change`] in
/// `access.changes`, when it changed anything (ADR 0041).
///
/// Each role, policy, group and principal has one row, whose signature covers
/// it and the lists that hang on it (ADR 0182). What a query reads counts once
/// that has been checked, and once it is what the query asked for: names and
/// ids are compared here again ([`called`]). A change locks the row whose list
/// or columns it is about, checks it, changes it, and signs what it made of
/// it.
///
/// Each role, policy and group has a UUID primary key, and the tables that
/// link them hold those ids (ADR 0028). The ports name them, as admins and
/// policies do: each change finds the ids of the names it is given.
///
/// Names sort byte by byte, in Rust, so the order does not depend on the
/// database's locale.
#[derive(Debug, Clone)]
pub struct PgAccessStore {
    db: Database,
    keys: ModuleKeys,
    /// What holds in each tenant by the code.
    shipped: Arc<Shipped>,
    /// What each request asks about its caller.
    callers: CommonRead,
    /// What each one in a tenant asks besides.
    callers_in_tenants: CommonRead,
}

impl PgAccessStore {
    /// The store in `db`, whose rows `keys` sign: the module's own, for the
    /// tables of [`SIGNED`].
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        Self {
            db: db.into(),
            keys,
            shipped: Arc::default(),
            callers: CommonRead::new("what callers may do"),
            callers_in_tenants: CommonRead::new("what callers may do in a tenant"),
        }
    }

    /// The same, for a deployment with tenants, in each of which the built-in
    /// roles have the policies that `shipped` has with them (ADR 0221).
    #[must_use]
    pub fn with_tenants(mut self, shipped: Arc<Shipped>) -> Self {
        self.shipped = shipped;
        self
    }

    /// The tenant whose roles, groups and policies these are. None for the
    /// deployment.
    fn tenant(&self) -> Result<Option<TenantId>, AppError> {
        Ok(TenantId::from_uuid(self.db.tenant_id()?))
    }

    async fn begin(&self) -> Result<Edit, AppError> {
        // First, since it may take a connection of its own.
        let key = self.keys.to_write().await?;
        let tenant = self.tenant()?;
        let tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        Ok(Edit {
            db: self.db.clone(),
            keys: self.keys.clone(),
            key,
            tx,
            tenant,
            of: tenant,
            shipped: Arc::clone(&self.shipped),
        })
    }

    /// What `query` reads, once every row of it has checked out. In a tenant,
    /// with the roles and policies that are built in.
    async fn read(&self, by: By<'_>, query: &'static str) -> Result<Checked, AppError> {
        let query = by.ask(query);
        let Some(tenant) = self.tenant()? else {
            let rows = query.fetch_all(self.db.writer()).await;
            return self.checked(rows.map_err(AppError::internal)?, None).await;
        };
        self.read_in(tenant, query).await
    }

    /// What `query` reads of `tenant`'s, with the roles and policies that are
    /// built in, each role as it is there. All in one snapshot: a list is never
    /// read before somebody took something off it, and what it names after.
    async fn read_in(
        &self,
        tenant: TenantId,
        query: QueryAs<'_, Postgres, AnyRow, PgArguments>,
    ) -> Result<Checked, AppError> {
        let db = self.db.of_tenant(tenant);
        let tx = db.writer().begin_with(ONE_SNAPSHOT).await;
        let mut tx = tx.map_err(AppError::internal)?;
        let mut rows = query
            .fetch_all(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        let changed = sqlx::query_as(CHANGED_ROLES).fetch_all(&mut *tx).await;
        rows.extend(changed.map_err(AppError::internal)?);
        let mut found = self.checked_on(&mut tx, rows, Some(tenant)).await?;
        let (roles, policies) = found.not_here();
        let deployments = self.db.of_the_deployment();
        let on = deployments.go_on_with(&mut tx).await;
        on.map_err(AppError::internal)?;
        let rows = sqlx::query_as(BUILT_INS).bind(roles).bind(policies);
        let rows = rows.fetch_all(&mut *tx).await.map_err(AppError::internal)?;
        let built_in = self.checked_on(&mut tx, rows, None).await?;
        tx.commit().await.map_err(AppError::internal)?;
        found.add_built_ins(built_in, &self.shipped);
        Ok(found)
    }

    async fn checked(
        &self,
        rows: Vec<AnyRow>,
        tenant: Option<TenantId>,
    ) -> Result<Checked, AppError> {
        let opener = self.keys.to_read(rows.iter().map(AnyRow::version)).await?;
        Checked::read(&opener, rows, tenant)
    }

    /// As [`checked`](Self::checked), within a transaction.
    async fn checked_on(
        &self,
        conn: &mut PgConnection,
        rows: Vec<AnyRow>,
        tenant: Option<TenantId>,
    ) -> Result<Checked, AppError> {
        let versions = rows.iter().map(AnyRow::version);
        let opener = self.keys.to_read_on(conn, versions).await?;
        Checked::read(&opener, rows, tenant)
    }

    /// The policy called `name` among those of `tenant`, which are what `db`
    /// has. The database is asked for that one alone: any other that it gave
    /// would be one that nobody asked for.
    async fn policy_called(
        &self,
        name: &str,
        db: &Database,
        tenant: Option<TenantId>,
    ) -> Result<Option<PolicyRow>, AppError> {
        let query = By::Name(name).ask(policy_rows!("WHERE p.name = $1"));
        let rows = query.fetch_all(db.writer()).await;
        let rows = rows.map_err(AppError::internal)?;
        let mut found = self.checked(rows, tenant).await?;
        let id = found.find(name, &found.policies)?.map(Named::id);
        id.map(|id| found.take_policy(id)).transpose()
    }

    /// What applies to `principal_id`, and to everyone who holds `implicit`
    /// without being given it, of the deployment's, once every row of it has
    /// checked out. Whomever the task works for: a visitor in a tenant holds
    /// the deployment's alone.
    async fn read_caller(
        &self,
        principal_id: Option<Uuid>,
        implicit: &RoleName,
    ) -> Result<(Checked, Option<Uuid>), AppError> {
        let query = sqlx::query_as(CALLER)
            .bind(principal_id)
            .bind(implicit.as_str());
        let deployments = self.db.of_the_deployment();
        let rows = self.callers.fetch_all(deployments.writer(), query).await?;
        let found = self.checked(rows, None).await?.of(principal_id)?;
        let mut roles = found.roles.values();
        let implicit = roles.find(|role| role.name == implicit.as_str());
        let implicit = implicit.map(|role| role.id);
        Ok((found, implicit))
    }

    /// Whether the role `implicit`, which is not there, is gone: whether a
    /// start ever made it. No signature can tell that. The records can, and
    /// are asked in that one case, so that it costs the other requests nothing.
    async fn is_lost(&self, implicit: &RoleName) -> Result<bool, AppError> {
        if self.keys.mode() != EncryptionMode::On {
            return Ok(false);
        }
        let role = authorization::role(implicit.as_str());
        self.was_ever_installed(&role).await
    }

    /// What `tenant` gives the principal, and everyone who holds `implicit`.
    ///
    /// One query, of the tenant's rows alone, since each request in a tenant
    /// runs it. What is built in, the code knows, and a tenant's list names
    /// something that it does not know only while servers of two releases run,
    /// or once a role has left the code. Then the deployment's rows say what
    /// that is.
    async fn held_in(
        &self,
        tenant: TenantId,
        principal_id: Uuid,
        implicit: &RoleName,
    ) -> Result<CallerPolicies, AppError> {
        let db = self.db.of_tenant(tenant);
        let caller = row_in(Some(tenant), principal_id);
        let its_id = Role::built_in_id(implicit).as_uuid();
        let (built_in, changed): (Vec<Uuid>, Vec<Uuid>) = (self.shipped.roles())
            .map(|(id, _)| (id.as_uuid(), row_in(Some(tenant), id.as_uuid())))
            .unzip();
        let query = || {
            sqlx::query_as(CALLER_IN_A_TENANT)
                .bind(caller)
                .bind(its_id)
                .bind(&built_in)
                .bind(&changed)
        };
        let rows = self.callers_in_tenants.fetch_all(db.writer(), query());
        let mut found = self.checked(rows.await?, Some(tenant)).await?;
        found.add_built_in_roles(&self.shipped);
        if found.not_here() != (Vec::new(), Vec::new()) {
            found = self.read_in(tenant, query()).await?;
        }
        let its_id = found.roles.contains_key(&its_id).then_some(its_id);
        found
            .of(Some(caller))?
            .held(Some(caller), (implicit, its_id))
    }
}

/// Begins a transaction whose statements all see the same.
const ONE_SNAPSHOT: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY";

/// What a query is asked for, as its `$1`.
#[derive(Clone, Copy)]
enum By<'a> {
    Nothing,
    Name(&'a str),
    /// The id of a principal's row ([`row_in`]).
    Row(Uuid),
}

impl<'a> By<'a> {
    fn ask(self, query: &'static str) -> QueryAs<'a, Postgres, AnyRow, PgArguments> {
        let query = sqlx::query_as(query);
        match self {
            Self::Nothing => query,
            Self::Name(name) => query.bind(name),
            Self::Row(id) => query.bind(id),
        }
    }
}

/// Whose rows the module's tables hold (ADR 0220). Most are looked up across
/// tenants too: the module's key signs them all, and what leaves the code goes
/// from the lists of every tenant's.
pub const TABLES: &[Table] = &[
    Table::of_tenants("access.policies")
        .looked_up_across()
        .without_once_on("policies_name_key"),
    Table::of_tenants("access.roles")
        .looked_up_across()
        .without_once_on("roles_name_key"),
    Table::of_tenants("access.role_policies").looked_up_across(),
    Table::of_tenants("access.role_policies_taken_off").looked_up_across(),
    Table::of_tenants("access.groups")
        .looked_up_across()
        .without_once_on("groups_name_key"),
    Table::of_tenants("access.group_roles").looked_up_across(),
    Table::of_tenants("access.group_policies").looked_up_across(),
    Table::of_tenants("access.principals").looked_up_across(),
    Table::of_tenants("access.role_assignments").looked_up_across(),
    Table::of_tenants("access.group_members").looked_up_across(),
    Table::of_tenants("access.principal_policies").looked_up_across(),
    Table::of_tenants("access.changes"),
    Table::of_the_deployment("access.data_keys", "one key signs the rows of all tenants"),
];

/// Where the module records its changes.
const CHANGES: &str = "access.changes";

/// One of the lists that a signature covers, and what changes it.
struct Link {
    /// The table of the rows whose list it is.
    table: SignedTable,
    list: SignedList,
    /// Puts `$2` on the list of `$1`, at the time `$3`.
    insert: &'static str,
    /// Takes `$2` off the list of `$1`.
    delete: &'static str,
    /// Selects the rows that have `$1` on their list, in the order of their
    /// ids.
    owners: &'static str,
}

macro_rules! link {
    ($table:expr, $list:expr, $name:literal ($owner:literal, $item:literal, $time:literal)) => {
        Link {
            table: $table,
            list: $list,
            // A server of an earlier release may have linked them just now:
            // it locks nothing.
            insert: concat!(
                "INSERT INTO access.",
                $name,
                " (",
                $owner,
                ", ",
                $item,
                ", ",
                $time,
                ") VALUES ($1, $2, $3) ON CONFLICT DO NOTHING"
            ),
            delete: concat!(
                "DELETE FROM access.",
                $name,
                " WHERE ",
                $owner,
                " = $1 AND ",
                $item,
                " = $2"
            ),
            owners: concat!(
                "SELECT ",
                $owner,
                " FROM access.",
                $name,
                " WHERE ",
                $item,
                " = $1 ORDER BY ",
                $owner
            ),
        }
    };
}

const POLICY_OF_ROLE: Link = link!(
    ROLES,
    ROLE_POLICIES,
    "role_policies"("role_id", "policy_id", "attached_at")
);
const POLICY_TAKEN_OFF_ROLE: Link = link!(
    ROLES,
    ROLE_POLICIES_TAKEN_OFF,
    "role_policies_taken_off"("role_id", "policy_id", "taken_off_at")
);
const ROLE_OF_GROUP: Link = link!(
    GROUPS,
    GROUP_ROLES,
    "group_roles"("group_id", "role_id", "assigned_at")
);
const POLICY_OF_GROUP: Link = link!(
    GROUPS,
    GROUP_POLICIES,
    "group_policies"("group_id", "policy_id", "attached_at")
);
const ROLE_OF_PRINCIPAL: Link = link!(
    PRINCIPALS,
    ROLE_ASSIGNMENTS,
    "role_assignments"("principal_id", "role_id", "assigned_at")
);
const GROUP_OF_PRINCIPAL: Link = link!(
    PRINCIPALS,
    GROUP_MEMBERS,
    "group_members"("principal_id", "group_id", "added_at")
);
const POLICY_OF_PRINCIPAL: Link = link!(
    PRINCIPALS,
    PRINCIPAL_POLICIES,
    "principal_policies"("principal_id", "policy_id", "attached_at")
);

/// How many rows are locked, checked and signed at a time, where a change
/// may be about any number.
const AT_ONCE: usize = 500;

/// A change to who may do what: its transaction, and the key that signs what
/// it writes. It signs nothing once it went by a row that does not
/// [check out](Self::check).
///
/// So that no two wait for each other, each locks rows in the order policies,
/// roles, groups, principals, and those of one table in the order of their
/// ids: first what goes on a list or off it, then the row whose list it is. A
/// built-in role goes before the tenants' rows of it.
struct Edit {
    db: Database,
    keys: ModuleKeys,
    key: Sealer,
    tx: Transaction<'static, Postgres>,
    /// Whose roles, groups and policies it is about: a tenant's, or, where
    /// there is none, the deployment's.
    tenant: Option<TenantId>,
    /// Whose rows `tx` gives now. It goes on with the deployment's for what is
    /// built in ([`turn_to`](Self::turn_to)).
    of: Option<TenantId>,
    shipped: Arc<Shipped>,
}

/// How long a row stays as it is while a change that found it by its name
/// goes on.
#[derive(Clone, Copy)]
enum Hold {
    /// It keeps its name, and is not deleted. Others may change the rest of
    /// it, and put it on lists.
    ToUse,
    /// Nobody else changes it, or puts it on a list.
    ToDelete,
}

impl Hold {
    fn lock(self) -> &'static str {
        match self {
            Self::ToUse => "KEY SHARE",
            Self::ToDelete => "UPDATE",
        }
    }
}

impl Edit {
    /// Has what follows read and write the rows of `tenant`, or those of the
    /// deployment.
    async fn turn_to(&mut self, tenant: Option<TenantId>) -> Result<(), AppError> {
        let db = match tenant {
            Some(tenant) => self.db.of_tenant(tenant),
            None => self.db.of_the_deployment(),
        };
        let on = db.go_on_with(&mut self.tx).await;
        on.map_err(AppError::internal)?;
        self.of = tenant;
        Ok(())
    }

    /// Has what follows read and write everybody's rows, for what goes from
    /// every tenant. [`turn_to`](Self::turn_to) ends it.
    async fn turn_to_everybody(&mut self) -> Result<(), AppError> {
        let on = self.db.across_tenants().go_on_with(&mut self.tx).await;
        on.map_err(AppError::internal)
    }

    /// The ids of the rows of `T`'s table that are called one of `names`, as
    /// the database says, which it holds, in the order of their ids. In a
    /// tenant, those of its own, and, while this has turned to the deployment,
    /// those that are built in.
    async fn hold<T: Named>(&mut self, names: &[&str], hold: Hold) -> Result<Vec<Uuid>, AppError> {
        let which = match (T::SOME_ARE_BUILT_IN, self.tenant, self.of) {
            // A tenant's row of a built-in role is none of its own.
            (true, Some(_), Some(_)) => " AND NOT built_in",
            (true, Some(_), None) => " AND built_in",
            _ => "",
        };
        // ast-grep-ignore: no-formatted-sql (the name and the lock are from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT id FROM {} WHERE name = ANY($1){which} ORDER BY id FOR {}",
            T::TABLE.name(),
            hold.lock()
        ));
        query
            .build_query_scalar()
            .bind(names)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(AppError::internal)
    }

    /// The ids of what is called one of `names`, which goes on a list, or
    /// off it, in their order. There are fewer where one is missing. In a
    /// tenant, a name that none of its own has is that of a built-in one.
    ///
    /// Each is checked too, name and all. Else whoever swaps the names of two
    /// roles just before an admin gives somebody the one, and swaps them back
    /// after, would have had the admin give the other, and signed.
    async fn linked<T: Named>(&mut self, names: &[&str]) -> Result<Vec<Uuid>, AppError> {
        let mut asked: BTreeSet<&str> = names.iter().copied().collect();
        let mut ids = self.named::<T>(&mut asked).await?;
        if T::SOME_ARE_BUILT_IN && self.tenant.is_some() && !asked.is_empty() {
            self.turn_to(None).await?;
            ids.extend(self.named::<T>(&mut asked).await?);
            self.turn_to(self.tenant).await?;
        }
        Ok(sorted(ids))
    }

    /// The ids of what is called one of `asked` among the rows that it gives
    /// now. Leaves those that it did not find.
    async fn named<T: Named>(&mut self, asked: &mut BTreeSet<&str>) -> Result<Vec<Uuid>, AppError> {
        let names: Vec<&str> = asked.iter().copied().collect();
        let ids = self.hold::<T>(&names, Hold::ToUse).await?;
        let rows = self.held::<T>(&ids).await?;
        for row in &rows {
            if !asked.remove(row.name()) {
                return Err(not_asked_for(&T::TABLE, row.id()));
            }
        }
        Ok(ids)
    }

    /// The rows with these `ids`, which it holds, so that all are there.
    /// Fails if one of them does not count.
    async fn held<T: Named>(&mut self, ids: &[Uuid]) -> Result<Vec<T>, AppError> {
        let rows = self.check::<T>(ids).await?;
        match ids
            .iter()
            .find(|id| rows.iter().all(|row| row.id() != **id))
        {
            Some(id) => Err(not_given(&T::TABLE, *id)),
            None => Ok(rows),
        }
    }

    /// Those with these `ids` that are there. Fails if one of them does not
    /// count. In a statement of its own, which sees each as it is now with
    /// its lists: one that also locked it could see the row after a change,
    /// and the lists before.
    ///
    /// While `APP_ENCRYPTION` is `both`, one counts that does not check out.
    /// Somebody may have given it the name by which the change found it, and
    /// give it back its own later. So nothing that the change writes is signed
    /// then: with `on`, it would have been refused.
    async fn check<T: Named>(&mut self, ids: &[Uuid]) -> Result<Vec<T>, AppError> {
        let rows: Vec<Signed<T>> = sqlx::query_as(T::BY_ID)
            .bind(ids)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        let versions = rows.iter().map(Signed::version);
        let opener = self.keys.to_read_on(&mut self.tx, versions).await?;
        let mut checked = Vec::new();
        for row in rows {
            if !opener.checks_out(&row) {
                self.key.sign_nothing();
            }
            let row = opener.signed(row).map_err(unless_it_counts)?;
            if !ids.contains(&row.id()) {
                return Err(not_asked_for(&T::TABLE, row.id()));
            }
            is_of(&row, self.of)?;
            checked.push(row);
        }
        Ok(checked)
    }

    /// What is called `name`, to change it or one of its lists, or to delete
    /// it. None if there is none.
    async fn own<T: Named>(
        &mut self,
        name: &str,
        hold: Hold,
    ) -> Result<Option<SignedRow>, AppError> {
        let ids = self.hold::<T>(&[name], hold).await?;
        let Some(id) = ids.first() else {
            return Ok(None);
        };
        let row = self.lock(&T::TABLE, *id).await?;
        let row = row.ok_or_else(|| not_given(&T::TABLE, *id))?;
        // That one says nothing of its name.
        called(name, &self.held::<T>(&ids).await?)?;
        Ok(Some(row))
    }

    async fn lock(&mut self, table: &SignedTable, id: Uuid) -> Result<Option<SignedRow>, AppError> {
        self.lock_all(table, &[id]).await?.pop().transpose()
    }

    async fn lock_all(
        &mut self,
        table: &SignedTable,
        ids: &[Uuid],
    ) -> Result<Vec<Result<SignedRow, AppError>>, AppError> {
        let rows = self.keys.lock_all(&mut self.tx, table, ids).await;
        let rows = rows.map_err(unless_it_counts)?;
        let asked: BTreeSet<Uuid> = ids.iter().copied().collect();
        rows.into_iter()
            .map(|row| match row {
                Ok(row) if !asked.contains(&row.id()) => Err(not_asked_for(table, row.id())),
                row => Ok(row.map_err(does_not_count)),
            })
            .collect()
    }

    /// The row of a principal, made if it has none. That of a tenant's says
    /// who it is as well, for its lists of members.
    async fn principal(&mut self, principal_id: Uuid) -> Result<SignedRow, AppError> {
        let id = row_in(self.tenant, principal_id);
        let row = self.key.lock_or_make(&mut self.tx, &PRINCIPALS, id).await;
        let row = row.map_err(unless_it_counts)?;
        if row.id() != id {
            return Err(not_asked_for(&PRINCIPALS, row.id()));
        }
        if self.tenant.is_some() {
            sqlx::query(
                "UPDATE access.principals SET principal_id = $2 \
                 WHERE id = $1 AND principal_id IS DISTINCT FROM $2",
            )
            .bind(id)
            .bind(principal_id)
            .execute(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        }
        Ok(row)
    }

    /// The row of the role called `name`, to change its policies, and, in a
    /// tenant, the built-in role that the row is of. None if there is no such
    /// role.
    async fn role_to_change(
        &mut self,
        name: &str,
    ) -> Result<Option<(SignedRow, Option<RoleId>)>, AppError> {
        if let Some(own) = self.own::<RoleRow>(name, Hold::ToUse).await? {
            return Ok(Some((own, None)));
        }
        if self.tenant.is_none() {
            return Ok(None);
        }
        let Some(built_in) = self.linked::<RoleRow>(&[name]).await?.pop() else {
            return Ok(None);
        };
        // The tenant's row of it, which the first change makes.
        let role = tenants_row_of(self.tenant, RoleId::from_uuid(built_in), name)?;
        let id = role.id().as_uuid();
        let row = role_row(&role, self.tenant)?;
        let row = if self.add_role(&role, &row).await? {
            row
        } else {
            let row = self.lock(&ROLES, id).await?;
            let row = row.ok_or(AccessError::ChangedConcurrently)?;
            called(name, &self.held::<RoleRow>(&[id]).await?)?;
            row
        };
        Ok(Some((row, Some(RoleId::from_uuid(built_in)))))
    }

    /// Whether the code ships `policy` with the role that `built_in` is, where
    /// the row to change is a tenant's of it.
    fn ships(&self, built_in: Option<RoleId>, policy: Uuid) -> bool {
        let policy = PolicyId::from_uuid(policy);
        built_in.is_some_and(|role| self.shipped.attaches(role, policy))
    }

    /// Attaches `policy` to the role of [`role_to_change`](Self::role_to_change),
    /// unless it has it. In a tenant, one that ships with the role comes back
    /// where it was taken off, and needs no link of its own.
    async fn attach(
        mut self,
        (mut role, built_in): (SignedRow, Option<RoleId>),
        policy: Uuid,
        change: &Change,
    ) -> Result<bool, AppError> {
        let ships = self.ships(built_in, policy);
        let comes_back = role.remove(&ROLE_POLICIES_TAKEN_OFF, policy);
        if comes_back {
            self.remove(&POLICY_TAKEN_OFF_ROLE, role.id(), policy)
                .await?;
        }
        let is_new = !ships && role.add(&ROLE_POLICIES, policy);
        if is_new {
            self.insert(&POLICY_OF_ROLE, role.id(), policy, change)
                .await?;
        }
        if !(comes_back || is_new) {
            return self.leave().await;
        }
        self.sign(&ROLES, &[role]).await?;
        self.save(change).await
    }

    /// Takes `policy` off the role, unless it does not have it. In a tenant, it
    /// is kept of one that ships with the role that it is off.
    async fn detach(
        mut self,
        (mut role, built_in): (SignedRow, Option<RoleId>),
        policy: Uuid,
        change: &Change,
    ) -> Result<bool, AppError> {
        let had = role.remove(&ROLE_POLICIES, policy);
        if had {
            self.remove(&POLICY_OF_ROLE, role.id(), policy).await?;
        }
        let taken_off = self.ships(built_in, policy) && role.add(&ROLE_POLICIES_TAKEN_OFF, policy);
        if taken_off {
            self.insert(&POLICY_TAKEN_OFF_ROLE, role.id(), policy, change)
                .await?;
        }
        if !(had || taken_off) {
            return self.leave().await;
        }
        self.sign(&ROLES, &[role]).await?;
        self.save(change).await
    }

    async fn sign(&mut self, table: &SignedTable, rows: &[SignedRow]) -> Result<(), AppError> {
        self.key.save_signatures(&mut self.tx, table, rows).await
    }

    /// Puts `item` on the list of `owner`, unless it is there.
    async fn put_on(
        mut self,
        link: &Link,
        mut owner: SignedRow,
        item: Uuid,
        change: &Change,
    ) -> Result<bool, AppError> {
        if !owner.add(&link.list, item) {
            return self.leave().await;
        }
        self.insert(link, owner.id(), item, change).await?;
        self.sign(&link.table, &[owner]).await?;
        self.save(change).await
    }

    async fn insert(
        &mut self,
        link: &Link,
        owner: Uuid,
        item: Uuid,
        change: &Change,
    ) -> Result<(), AppError> {
        sqlx::query(link.insert)
            .bind(owner)
            .bind(item)
            .bind(PgTimestamp::from(change.at))
            .execute(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    /// Takes `item` off the list of `owner`, unless it is not there.
    async fn take_off(
        mut self,
        link: &Link,
        mut owner: SignedRow,
        item: Uuid,
        change: &Change,
    ) -> Result<bool, AppError> {
        if !owner.remove(&link.list, item) {
            return self.leave().await;
        }
        self.remove(link, owner.id(), item).await?;
        self.sign(&link.table, &[owner]).await?;
        self.save(change).await
    }

    async fn remove(&mut self, link: &Link, owner: Uuid, item: Uuid) -> Result<(), AppError> {
        sqlx::query(link.delete)
            .bind(owner)
            .bind(item)
            .execute(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    /// Takes `item`, which is about to be deleted, off the list of every row
    /// that has it there. The links themselves go with it. A row that does
    /// not count is not signed, so it goes on not counting.
    async fn take_off_all(&mut self, link: &Link, item: Uuid) -> Result<(), AppError> {
        // Nobody adds one meanwhile: that takes a lock on `item`.
        let owners: Vec<Uuid> = sqlx::query_scalar(link.owners)
            .bind(item)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        for owners in owners.chunks(AT_ONCE) {
            let mut signed = Vec::new();
            for owner in self.lock_all(&link.table, owners).await? {
                match owner {
                    Ok(mut owner) => {
                        owner.remove(&link.list, item);
                        signed.push(owner);
                    }
                    Err(err) => tracing::error!(
                        error = &err as &dyn Error,
                        table = link.table.name(),
                        "a row that does not count was left as it is, though what it holds is \
                         deleted: nothing shows that Bento wrote it"
                    ),
                }
            }
            self.sign(&link.table, &signed).await?;
        }
        Ok(())
    }

    /// Deletes the row `id` of `table`, which it holds. What hangs on a role
    /// or a group goes with it (ON DELETE CASCADE). What a policy is attached
    /// to keeps it from going.
    async fn delete(&mut self, table: &SignedTable, id: Uuid) -> Result<(), AppError> {
        // ast-grep-ignore: no-formatted-sql (the name is from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "DELETE FROM {} WHERE id = $1 RETURNING id",
            table.name()
        ));
        let deleted: Vec<Uuid> = query
            .build_query_scalar()
            .bind(id)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(|err| {
                let in_use = err
                    .as_database_error()
                    .is_some_and(|db| db.is_foreign_key_violation());
                if in_use {
                    AccessError::PolicyInUse.into()
                } else {
                    AppError::internal(err)
                }
            })?;
        if deleted == [id] {
            Ok(())
        } else {
            Err(not_given(table, id))
        }
    }

    /// Runs `statement`, which deletes the links of `id`, and gives that id
    /// for each. How many there were.
    async fn delete_links(&mut self, statement: &'static str, id: Uuid) -> Result<usize, AppError> {
        let deleted: Vec<Uuid> = sqlx::query_scalar(statement)
            .bind(id)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        match deleted.iter().find(|deleted| **deleted != id) {
            Some(other) => Err(links_of_another(*other, id)),
            None => Ok(deleted.len()),
        }
    }

    /// Fails where `name`, which a new role of a tenant's has, is that of a
    /// built-in role that has left the code (`RETIRED_ROLES`). Tenants' lists may
    /// still name that one, until an admin of the deployment deletes it. Then
    /// whoever had it would seem to have the new one, and get it once a release
    /// ships the role again.
    async fn refuse_what_left_the_code(&mut self, name: &RoleName) -> Result<(), AppError> {
        if self.tenant.is_none() {
            return Ok(());
        }
        self.turn_to(None).await?;
        let role = Role::built_in_id(name).as_uuid();
        let there: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM access.roles WHERE id = $1 FOR KEY SHARE")
                .bind(role)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(AppError::internal)?;
        self.turn_to(self.tenant).await?;
        match there {
            Some(_) => Err(AccessError::NameTaken.into()),
            None => Ok(()),
        }
    }

    /// Where the role `id` of the deployment's, which it holds, was built in
    /// once: deletes what tenants made of it, and has what follows read and
    /// write the rows of every tenant, some of whose lists may name it.
    async fn delete_from_tenants(&mut self, name: &RoleName, id: Uuid) -> Result<(), AppError> {
        let was_built_in = id == Role::built_in_id(name).as_uuid();
        if self.tenant.is_some() || !was_built_in || !self.db.has_tenants() {
            return Ok(());
        }
        self.turn_to_everybody().await?;
        // Each with its lists, which nobody else's name.
        sqlx::query("DELETE FROM access.roles WHERE name = $1 AND built_in AND tenant_id <> $2")
            .bind(name.as_str())
            .bind(Uuid::nil())
            .execute(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    /// Saves the change with its record: both, or neither.
    async fn save(mut self, change: &Change) -> Result<bool, AppError> {
        record_change(&mut self.tx, CHANGES, change).await?;
        self.tx.commit().await.map_err(AppError::internal)?;
        Ok(true)
    }

    /// Ends a change that has nothing to change.
    async fn leave(self) -> Result<bool, AppError> {
        self.tx.rollback().await.map_err(AppError::internal)?;
        Ok(false)
    }
}

/// Why the foundation says that a row does not count, if that is why it
/// failed.
fn unsigned(err: &AppError) -> Option<Unsigned> {
    err.source()?.downcast_ref::<Unsigned>().cloned()
}

/// A member's place in a group's list: when it was added, then its id.
pub(crate) fn member_sort_key(member: &Member) -> TimeAndId {
    TimeAndId::new(member.added_at, member.principal_id)
}

#[derive(sqlx::FromRow)]
struct MemberRow {
    /// Of their row in `access.principals`.
    row_id: Uuid,
    /// As that row says it.
    principal_id: Option<Uuid>,
    #[sqlx(try_from = "PgTimestamp")]
    added_at: Timestamp,
}

/// A revision of the built-ins, as a row stores it.
fn revision_column(revision: Option<u32>) -> Result<Option<i32>, AppError> {
    revision
        .map(|revision| i32::try_from(revision).map_err(AppError::internal))
        .transpose()
}

/// What saving or syncing a role, a policy or a group did. Nothing, when it
/// is no longer as the change found it: a later revision of the built-ins
/// wrote it, or, for a sync, it is an ordinary one now.
fn saved(rows: u64) -> Result<(), AppError> {
    if rows == 0 {
        Err(AccessError::ChangedConcurrently.into())
    } else {
        Ok(())
    }
}

/// The row of a policy, a role or a group was to get a name that another has.
fn name_taken(err: sqlx::Error) -> AppError {
    match err.as_database_error() {
        Some(db) if db.is_unique_violation() => AccessError::NameTaken.into(),
        _ => AppError::internal(err),
    }
}

/// Which stored roles an update changes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Of {
    Any,
    /// Those that are built in still.
    BuiltIns,
}

/// All that `policy`'s row holds, for one that the code or an admin makes.
fn policy_row(policy: &Policy, tenant: Option<TenantId>) -> Result<SignedRow, AppError> {
    POLICIES.new_row(
        policy.id().as_uuid(),
        &[
            ("name", &policy.name().as_str()),
            ("description", &policy.description()),
            ("document", &policy.document().to_value().to_string()),
            ("built_in", &policy.is_built_in()),
            (
                "built_in_revision",
                &revision_column(policy.built_in_revision())?,
            ),
            ("created_at", &PgTimestamp::from(policy.created_at())),
            ("updated_at", &PgTimestamp::from(policy.updated_at())),
            ("tenant_id", &column_of(tenant)),
        ],
    )
}

fn role_row(role: &Role, tenant: Option<TenantId>) -> Result<SignedRow, AppError> {
    ROLES.new_row(
        role.id().as_uuid(),
        &[
            ("name", &role.name().as_str()),
            ("description", &role.description()),
            ("built_in", &role.is_built_in()),
            (
                "built_in_revision",
                &revision_column(role.built_in_revision())?,
            ),
            ("tenant_id", &column_of(tenant)),
        ],
    )
}

fn group_row(group: &Group, tenant: Option<TenantId>) -> Result<SignedRow, AppError> {
    GROUPS.new_row(
        group.id().as_uuid(),
        &[
            ("name", &group.name().as_str()),
            ("description", &group.description()),
            ("tenant_id", &column_of(tenant)),
        ],
    )
}

/// What the row of the built-in role `id`, called `name`, holds in `tenant`
/// but for its lists, which say what its admin made of it. What else there is
/// to say of the role, the deployment's row does.
fn tenants_row_of(tenant: Option<TenantId>, id: RoleId, name: &str) -> Result<Role, AppError> {
    Ok(Role::restore(
        RoleId::from_uuid(row_in(tenant, id.as_uuid())),
        role_name(name)?,
        String::new(),
        true,
        None,
        Vec::new(),
    ))
}

/// What writes the rows of policies, roles and groups.
impl Edit {
    /// Adds `policy`, unless its name or its id is taken. No index is named,
    /// so that a conflict on any of them counts, once the transaction that
    /// holds the row has ended: another server that creates the same built-in
    /// takes its id as well as its name, and Postgres may meet either first.
    async fn add_policy(&mut self, policy: &Policy) -> Result<bool, AppError> {
        let row = policy_row(policy, self.tenant)?;
        let Signature { version, code } = self.key.sign(&row)?;
        let added = sqlx::query(
            "INSERT INTO access.policies \
                 (id, name, description, document, built_in, built_in_revision, created_at, \
                  updated_at, key_version, signature, tenant_id) \
             VALUES ($1, $2, $3, $4::json, $5, $6, $7, $8, $9, $10, $11) \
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
        .bind(version)
        .bind(code)
        .bind(column_of(self.tenant))
        .execute(&mut *self.tx)
        .await
        .map_err(AppError::internal)?;
        Ok(added.rows_affected() > 0)
    }

    /// Brings the policy whose row is `stored`, which is locked, in step with
    /// `policy`: all but the time of its creation.
    async fn update_policy(
        &mut self,
        mut stored: SignedRow,
        policy: &Policy,
    ) -> Result<(), AppError> {
        let document = policy.document().to_value().to_string();
        let revision = revision_column(policy.built_in_revision())?;
        let updated_at = PgTimestamp::from(policy.updated_at());
        stored.set("description", &policy.description())?;
        stored.set("document", &document)?;
        stored.set("built_in", &policy.is_built_in())?;
        stored.set("built_in_revision", &revision)?;
        stored.set("updated_at", &updated_at)?;
        let updated = sqlx::query(
            "UPDATE access.policies \
             SET description = $3, document = $4::json, built_in = $5, built_in_revision = $6, \
                 updated_at = $7 \
             WHERE id = $1 AND name = $2 \
                 AND COALESCE(built_in_revision, -1) <= COALESCE($6, -1)",
        )
        .bind(policy.id().as_uuid())
        .bind(policy.name().as_str())
        .bind(policy.description())
        .bind(document)
        .bind(policy.is_built_in())
        .bind(revision)
        .bind(updated_at)
        .execute(&mut *self.tx)
        .await
        .map_err(AppError::internal)?;
        saved(updated.rows_affected())?;
        self.sign(&POLICIES, &[stored]).await
    }

    /// Writes all of `policy`, a built-in one, over the row with its id, which
    /// is locked, and signs it. The code knows all that such a policy says, so
    /// nothing that somebody else put there is left to be signed with it, also
    /// while `APP_ENCRYPTION` is `both`, where such a row counts.
    ///
    /// One that `counts` keeps the time of its creation. It is left as it is
    /// once it is no built-in of this name any more, or a later revision wrote
    /// it. Fails with `access.name_taken` where another row has the name.
    async fn write_built_in(&mut self, policy: &Policy, counts: bool) -> Result<(), AppError> {
        let id = policy.id().as_uuid();
        let written: Vec<(Uuid, PgTimestamp)> = sqlx::query_as(
            "UPDATE access.policies \
             SET name = $2, description = $3, document = $4::json, built_in = $5, \
                 built_in_revision = $6, updated_at = $7, \
                 created_at = CASE WHEN $9 THEN created_at ELSE $8 END \
             WHERE id = $1 \
                 AND (NOT $9 OR (name = $2 AND built_in \
                                 AND COALESCE(built_in_revision, -1) <= COALESCE($6, -1))) \
             RETURNING id, created_at",
        )
        .bind(id)
        .bind(policy.name().as_str())
        .bind(policy.description())
        .bind(policy.document().to_value().to_string())
        .bind(policy.is_built_in())
        .bind(revision_column(policy.built_in_revision())?)
        .bind(PgTimestamp::from(policy.updated_at()))
        .bind(PgTimestamp::from(policy.created_at()))
        .bind(counts)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(name_taken)?;
        if let Some((other, _)) = written.iter().find(|(written, _)| *written != id) {
            return Err(not_asked_for(&POLICIES, *other));
        }
        let (_, created_at) = written
            .into_iter()
            .next()
            .ok_or(AccessError::ChangedConcurrently)?;
        let mut row = policy_row(policy, self.tenant)?;
        row.set("created_at", &created_at)?;
        self.sign(&POLICIES, &[row]).await
    }

    /// As [`add_policy`](Self::add_policy), with `row`, which has its lists.
    async fn add_role(&mut self, role: &Role, row: &SignedRow) -> Result<bool, AppError> {
        let Signature { version, code } = self.key.sign(row)?;
        let added = sqlx::query(
            "INSERT INTO access.roles \
                 (id, name, description, built_in, built_in_revision, key_version, signature, \
                  tenant_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT DO NOTHING",
        )
        .bind(role.id().as_uuid())
        .bind(role.name().as_str())
        .bind(role.description())
        .bind(role.is_built_in())
        .bind(revision_column(role.built_in_revision())?)
        .bind(version)
        .bind(code)
        .bind(column_of(self.tenant))
        .execute(&mut *self.tx)
        .await
        .map_err(AppError::internal)?;
        Ok(added.rows_affected() > 0)
    }

    /// As [`update_policy`](Self::update_policy).
    async fn update_role(
        &mut self,
        mut stored: SignedRow,
        role: &Role,
        of: Of,
    ) -> Result<(), AppError> {
        let revision = revision_column(role.built_in_revision())?;
        stored.set("description", &role.description())?;
        stored.set("built_in", &role.is_built_in())?;
        stored.set("built_in_revision", &revision)?;
        let updated = sqlx::query(
            "UPDATE access.roles \
             SET description = $3, built_in = $4, built_in_revision = $5 \
             WHERE id = $1 AND name = $2 AND (built_in OR NOT $6) \
                 AND COALESCE(built_in_revision, -1) <= COALESCE($5, -1)",
        )
        .bind(role.id().as_uuid())
        .bind(role.name().as_str())
        .bind(role.description())
        .bind(role.is_built_in())
        .bind(revision)
        .bind(of == Of::BuiltIns)
        .execute(&mut *self.tx)
        .await
        .map_err(AppError::internal)?;
        saved(updated.rows_affected())?;
        self.sign(&ROLES, &[stored]).await
    }

    /// Why a built-in could not be added: its name or its id is taken. Mostly
    /// by another server, which came first, and then the start reads it
    /// again. A row that does not count would be there each time, so that is
    /// an error of its own.
    async fn taken<T: Named>(&mut self, id: Uuid, name: &str) -> Result<AppError, AppError> {
        // ast-grep-ignore: no-formatted-sql (the name is from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT id FROM {} WHERE id = $1 OR name = $2",
            T::TABLE.name()
        ));
        let taken: Vec<Uuid> = query
            .build_query_scalar()
            .bind(id)
            .bind(name)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(AppError::internal)?;
        self.check::<T>(&taken).await?;
        Ok(AccessError::ChangedConcurrently.into())
    }
}

#[async_trait]
impl PolicyRepository for PgAccessStore {
    async fn list(&self) -> Result<Vec<Policy>, AppError> {
        let mut found = self.read(By::Nothing, policy_rows!("")).await?;
        let seen: Vec<Uuid> = found.seen(found.policies.values()).map(Named::id).collect();
        let rows = seen.into_iter().map(|id| found.take_policy(id));
        policies(rows.collect::<Result<Vec<_>, _>>()?)
    }

    async fn list_what_counts(&self) -> Result<Vec<Policy>, AppError> {
        let rows = sqlx::query_as(policy_rows!(""))
            .fetch_all(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        policies(self.keys.only_signed(rows).await?)
    }

    async fn find(&self, name: &PolicyName) -> Result<Option<Policy>, AppError> {
        let (name, tenant) = (name.as_str(), self.tenant()?);
        let mut found = self.policy_called(name, &self.db, tenant).await?;
        if found.is_none() && tenant.is_some() {
            let deployments = self.db.of_the_deployment();
            let built_in = self.policy_called(name, &deployments, None).await?;
            found = built_in.filter(|policy| policy.built_in);
        }
        found.map(PolicyRow::into_policy).transpose()
    }

    async fn save(&self, policy: &Policy, change: &Change) -> Result<(), AppError> {
        // For what admins write: a start uses `install` and `sync`. Even so,
        // an earlier revision of the built-ins never overwrites what a later
        // one wrote.
        let mut edit = self.begin().await?;
        if !edit.add_policy(policy).await? {
            // Another id has the name when this one is not there.
            let stored = edit.lock(&POLICIES, policy.id().as_uuid()).await?;
            let stored = stored.ok_or(AccessError::ChangedConcurrently)?;
            edit.update_policy(stored, policy).await?;
        }
        edit.save(change).await.map(drop)
    }

    async fn install(
        &self,
        policy: &Policy,
        roles: &[RoleName],
        change: &Change,
    ) -> Result<(), AppError> {
        let id = policy.id().as_uuid();
        let mut edit = self.begin().await?;
        if !edit.add_policy(policy).await? {
            return Err(edit.taken::<PolicyRow>(id, policy.name().as_str()).await?);
        }
        let names = sorted(roles.iter().map(RoleName::as_str));
        let held = edit.linked::<RoleRow>(&names).await?;
        if held.len() < names.len() {
            return Err(AccessError::UnknownRole.into());
        }
        let mut holders = Vec::new();
        for role in edit.lock_all(&ROLES, &held).await? {
            let mut role = role?;
            role.add(&ROLE_POLICIES, id);
            edit.insert(&POLICY_OF_ROLE, role.id(), id, change).await?;
            holders.push(role);
        }
        edit.sign(&ROLES, &holders).await?;
        edit.save(change).await.map(drop)
    }

    async fn sync(&self, policy: &Policy, change: &Change) -> Result<(), AppError> {
        // An update, not an upsert: another server may have retired the
        // policy since it was read, and an insert would bring it back
        // without its attachments.
        if !policy.has_built_in_id() {
            return Err(AccessError::NameTaken.into());
        }
        let mut edit = self.begin().await?;
        let mut stored = edit.lock_all(&POLICIES, &[policy.id().as_uuid()]).await?;
        let stored = stored.pop().ok_or(AccessError::ChangedConcurrently)?;
        edit.write_built_in(policy, stored.is_ok()).await?;
        edit.save(change).await.map(drop)
    }

    async fn delete(&self, name: &PolicyName, change: &Change) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let policy = edit
            .own::<PolicyRow>(name.as_str(), Hold::ToDelete)
            .await?
            .ok_or(AccessError::ChangedConcurrently)?;
        // On nobody's list, so nothing else is to be signed.
        edit.delete(&POLICIES, policy.id()).await?;
        edit.save(change).await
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
        let mut edit = self.begin().await?;
        let id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM access.policies \
             WHERE name = $1 AND built_in AND COALESCE(built_in_revision, -1) <= $2 \
             FOR UPDATE",
        )
        .bind(name.as_str())
        // As a `bigint`, which holds a revision later than the column can.
        .bind(i64::from(revision))
        .fetch_optional(&mut *edit.tx)
        .await
        .map_err(AppError::internal)?;
        let Some(id) = id.filter(|id| *id == Policy::built_in_id(name).as_uuid()) else {
            return edit.leave().await;
        };
        let held = edit.held::<PolicyRow>(&[id]).await?;
        let policy = called(name.as_str(), &held)?;
        if !policy.is_some_and(|policy| policy.is_built_in_by(revision)) {
            return Err(not_asked_for(&POLICIES, id));
        }
        // It goes from the lists of every tenant's too.
        edit.turn_to_everybody().await?;
        for link in [
            &POLICY_OF_ROLE,
            &POLICY_TAKEN_OFF_ROLE,
            &POLICY_OF_GROUP,
            &POLICY_OF_PRINCIPAL,
        ] {
            edit.take_off_all(link, id).await?;
        }
        for statement in [
            "DELETE FROM access.role_policies WHERE policy_id = $1 RETURNING policy_id",
            "DELETE FROM access.role_policies_taken_off WHERE policy_id = $1 RETURNING policy_id",
            "DELETE FROM access.group_policies WHERE policy_id = $1 RETURNING policy_id",
            "DELETE FROM access.principal_policies WHERE policy_id = $1 RETURNING policy_id",
        ] {
            edit.delete_links(statement, id).await?;
        }
        edit.delete(&POLICIES, id).await?;
        edit.turn_to(edit.tenant).await?;
        edit.save(change).await
    }

    async fn policies_of(&self, principal_id: Uuid) -> Result<Vec<Policy>, AppError> {
        let query = concat!(
            principal_rows!("SELECT $1::uuid AS id"),
            " UNION ALL ",
            policy_rows!(
                "WHERE p.id IN (SELECT policy_id FROM access.principal_policies \
                                WHERE principal_id = $1)"
            )
        );
        let id = row_in(self.tenant()?, principal_id);
        let mut found = self.read(By::Row(id), query).await?.of(Some(id))?;
        let held = found.principals.remove(&id);
        let held = held.map(|principal| principal.policies).unwrap_or_default();
        let rows: Vec<PolicyRow> = held
            .into_iter()
            .map(|id| found.take_policy(id))
            .collect::<Result<_, _>>()?;
        policies(rows)
    }

    async fn attach_to(
        &self,
        principal_id: Uuid,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let policy = edit.linked::<PolicyRow>(&[policy.as_str()]).await?.pop();
        let policy = policy.ok_or(AccessError::UnknownPolicy)?;
        let principal = edit.principal(principal_id).await?;
        edit.put_on(&POLICY_OF_PRINCIPAL, principal, policy, change)
            .await
    }

    async fn detach_from(
        &self,
        principal_id: Uuid,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let policy = edit.linked::<PolicyRow>(&[policy.as_str()]).await?.pop();
        let policy = policy.ok_or(AccessError::ChangedConcurrently)?;
        let principal = edit.principal(principal_id).await?;
        edit.take_off(&POLICY_OF_PRINCIPAL, principal, policy, change)
            .await
    }
}

/// What `rows` hold, by name.
fn policies(rows: impl IntoIterator<Item = PolicyRow>) -> Result<Vec<Policy>, AppError> {
    let mut policies: Vec<Policy> = rows
        .into_iter()
        .map(PolicyRow::into_policy)
        .collect::<Result<_, _>>()?;
    policies.sort_by(|one, other| one.name().cmp(other.name()));
    Ok(policies)
}

#[async_trait]
impl RoleRepository for PgAccessStore {
    async fn list(&self) -> Result<Vec<Role>, AppError> {
        let found = self.read(By::Nothing, ALL_ROLES).await?;
        roles(
            found
                .seen(found.roles.values())
                .map(|role| found.role(role)),
        )
    }

    async fn list_what_counts(&self) -> Result<Vec<Role>, AppError> {
        let rows: Vec<AnyRow> = sqlx::query_as(ALL_ROLES)
            .fetch_all(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        let (mut stored, mut attached) = (Vec::new(), Vec::new());
        for row in rows {
            match row {
                AnyRow::Role(role) => stored.push(role),
                AnyRow::Policy(policy) => attached.push(policy),
                AnyRow::Group(_) | AnyRow::Principal(_) => {}
            }
        }
        let attached = self.keys.only_signed(attached).await?;
        let stored = self.keys.only_signed(stored).await?;
        roles(stored.iter().map(|role| {
            let its = |policy: &&PolicyRow| role.policies.contains(&policy.id);
            let names = attached.iter().filter(its);
            role.role(
                names
                    .map(|policy| policy_name(&policy.name))
                    .collect::<Result<_, _>>()?,
            )
        }))
    }

    async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError> {
        let query = concat!(
            "WITH found AS (SELECT id FROM access.roles WHERE name = $1) ",
            roles_found!()
        );
        let found = self.read(By::Name(name.as_str()), query).await?;
        let role = found.find(name.as_str(), &found.roles)?;
        role.map(|role| found.role(role)).transpose()
    }

    async fn save(&self, role: &Role, change: &Change) -> Result<(), AppError> {
        let mut edit = self.begin().await?;
        let row = role_row(role, edit.tenant)?;
        if edit.add_role(role, &row).await? {
            edit.refuse_what_left_the_code(role.name()).await?;
        } else if let Some(stored) = edit.lock(&ROLES, row.id()).await? {
            edit.update_role(stored, role, Of::Any).await?;
        } else {
            // Another has the name: the tenant's row of such a role, or one
            // that was made just now.
            edit.refuse_what_left_the_code(role.name()).await?;
            return Err(AccessError::ChangedConcurrently.into());
        }
        edit.save(change).await.map(drop)
    }

    async fn install(
        &self,
        role: &Role,
        policies: &[PolicyName],
        change: &Change,
    ) -> Result<(), AppError> {
        let id = role.id().as_uuid();
        let names = sorted(policies.iter().map(PolicyName::as_str));
        let mut edit = self.begin().await?;
        let attached = edit.linked::<PolicyRow>(&names).await?;
        let mut row = role_row(role, edit.tenant)?;
        for policy in &attached {
            row.add(&ROLE_POLICIES, *policy);
        }
        if !edit.add_role(role, &row).await? {
            return Err(edit.taken::<RoleRow>(id, role.name().as_str()).await?);
        }
        if attached.len() < names.len() {
            return Err(AccessError::UnknownPolicy.into());
        }
        for policy in attached {
            edit.insert(&POLICY_OF_ROLE, id, policy, change).await?;
        }
        edit.save(change).await.map(drop)
    }

    async fn sync(&self, role: &Role, change: &Change) -> Result<(), AppError> {
        // As for a policy: an update, which brings nothing back. An admin may
        // have deleted a role once another server had retired it.
        if !role.has_built_in_id() {
            return Err(AccessError::NameTaken.into());
        }
        let mut edit = self.begin().await?;
        let stored = edit.lock(&ROLES, role.id().as_uuid()).await?;
        let stored = stored.ok_or(AccessError::ChangedConcurrently)?;
        edit.update_role(stored, role, Of::BuiltIns).await?;
        edit.save(change).await.map(drop)
    }

    async fn delete(&self, name: &RoleName, change: &Change) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let role = edit
            .own::<RoleRow>(name.as_str(), Hold::ToDelete)
            .await?
            .ok_or(AccessError::ChangedConcurrently)?;
        // One that left the code goes from every tenant with the deployment's.
        edit.delete_from_tenants(name, role.id()).await?;
        for link in [&ROLE_OF_GROUP, &ROLE_OF_PRINCIPAL] {
            edit.take_off_all(link, role.id()).await?;
        }
        // Attachments and assignments, to principals and groups, go with it.
        edit.delete(&ROLES, role.id()).await?;
        edit.turn_to(edit.tenant).await?;
        edit.save(change).await
    }

    async fn attach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let policy = edit.linked::<PolicyRow>(&[policy.as_str()]).await?.pop();
        let role = edit.role_to_change(role.as_str()).await?;
        let role = role.ok_or(AccessError::UnknownRole)?;
        let policy = policy.ok_or(AccessError::UnknownPolicy)?;
        edit.attach(role, policy, change).await
    }

    async fn detach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let policy = edit.linked::<PolicyRow>(&[policy.as_str()]).await?.pop();
        let role = edit.role_to_change(role.as_str()).await?;
        let (Some(role), Some(policy)) = (role, policy) else {
            return Err(AccessError::ChangedConcurrently.into());
        };
        edit.detach(role, policy, change).await
    }

    async fn roles_of(&self, principal_id: Uuid) -> Result<Vec<Role>, AppError> {
        let query = concat!(
            "WITH found AS (SELECT role_id AS id FROM access.role_assignments \
                            WHERE principal_id = $1) ",
            principal_rows!("SELECT $1::uuid AS id"),
            " UNION ALL ",
            roles_found!()
        );
        let id = row_in(self.tenant()?, principal_id);
        let found = self.read(By::Row(id), query).await?.of(Some(id))?;
        let held = found.principal(id);
        let held = held.map(|principal| principal.roles.as_slice());
        roles(
            held.unwrap_or_default()
                .iter()
                .map(|id| found.role(listed(&found.roles, *id)?)),
        )
    }

    async fn assign(
        &self,
        principal_id: Uuid,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let role = edit.linked::<RoleRow>(&[role.as_str()]).await?.pop();
        let role = role.ok_or(AccessError::UnknownRole)?;
        let principal = edit.principal(principal_id).await?;
        edit.put_on(&ROLE_OF_PRINCIPAL, principal, role, change)
            .await
    }

    async fn revoke(
        &self,
        principal_id: Uuid,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let role = edit.linked::<RoleRow>(&[role.as_str()]).await?.pop();
        let role = role.ok_or(AccessError::ChangedConcurrently)?;
        let principal = edit.principal(principal_id).await?;
        edit.take_off(&ROLE_OF_PRINCIPAL, principal, role, change)
            .await
    }
}

const ALL_ROLES: &str = concat!(
    "WITH found AS (SELECT id FROM access.roles) ",
    roles_found!()
);

/// `found`, by name.
fn roles(found: impl IntoIterator<Item = Result<Role, AppError>>) -> Result<Vec<Role>, AppError> {
    let mut roles: Vec<Role> = found.into_iter().collect::<Result<_, _>>()?;
    roles.sort_by(|one, other| one.name().cmp(other.name()));
    Ok(roles)
}

#[async_trait]
impl GroupRepository for PgAccessStore {
    async fn list(&self) -> Result<Vec<Group>, AppError> {
        let query = concat!(
            "WITH found AS (SELECT id FROM access.groups) ",
            groups_found!()
        );
        let found = self.read(By::Nothing, query).await?;
        groups(found.groups.values().map(|group| found.group(group)))
    }

    async fn find(&self, name: &GroupName) -> Result<Option<Group>, AppError> {
        let query = concat!(
            "WITH found AS (SELECT id FROM access.groups WHERE name = $1) ",
            groups_found!()
        );
        let found = self.read(By::Name(name.as_str()), query).await?;
        let group = found.find(name.as_str(), &found.groups)?;
        group.map(|group| found.group(group)).transpose()
    }

    async fn save(&self, group: &Group, change: &Change) -> Result<(), AppError> {
        let id = group.id().as_uuid();
        let mut edit = self.begin().await?;
        let row = group_row(group, edit.tenant)?;
        let Signature { version, code } = edit.key.sign(&row)?;
        let added = sqlx::query(
            "INSERT INTO access.groups \
                 (id, name, description, key_version, signature, tenant_id) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(group.name().as_str())
        .bind(group.description())
        .bind(version)
        .bind(code)
        .bind(column_of(edit.tenant))
        .execute(&mut *edit.tx)
        .await
        .map_err(AppError::internal)?;
        if added.rows_affected() == 0 {
            // As for a policy.
            let stored = edit.lock(&GROUPS, id).await?;
            let mut stored = stored.ok_or(AccessError::ChangedConcurrently)?;
            stored.set("description", &group.description())?;
            let updated = sqlx::query(
                "UPDATE access.groups SET description = $3 WHERE id = $1 AND name = $2",
            )
            .bind(id)
            .bind(group.name().as_str())
            .bind(group.description())
            .execute(&mut *edit.tx)
            .await
            .map_err(AppError::internal)?;
            saved(updated.rows_affected())?;
            edit.sign(&GROUPS, &[stored]).await?;
        }
        edit.save(change).await.map(drop)
    }

    async fn delete(&self, name: &GroupName, change: &Change) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let group = edit
            .own::<GroupRow>(name.as_str(), Hold::ToDelete)
            .await?
            .ok_or(AccessError::ChangedConcurrently)?;
        edit.take_off_all(&GROUP_OF_PRINCIPAL, group.id()).await?;
        // Members, roles and policies go with it.
        edit.delete(&GROUPS, group.id()).await?;
        edit.save(change).await
    }

    async fn assign_role(
        &self,
        group: &GroupName,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let role = edit.linked::<RoleRow>(&[role.as_str()]).await?.pop();
        let group = edit.own::<GroupRow>(group.as_str(), Hold::ToUse).await?;
        let group = group.ok_or(AccessError::UnknownGroup)?;
        let role = role.ok_or(AccessError::UnknownRole)?;
        edit.put_on(&ROLE_OF_GROUP, group, role, change).await
    }

    async fn revoke_role(
        &self,
        group: &GroupName,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let role = edit.linked::<RoleRow>(&[role.as_str()]).await?.pop();
        let group = edit.own::<GroupRow>(group.as_str(), Hold::ToUse).await?;
        let (Some(group), Some(role)) = (group, role) else {
            return Err(AccessError::ChangedConcurrently.into());
        };
        edit.take_off(&ROLE_OF_GROUP, group, role, change).await
    }

    async fn attach_policy(
        &self,
        group: &GroupName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let policy = edit.linked::<PolicyRow>(&[policy.as_str()]).await?.pop();
        let group = edit.own::<GroupRow>(group.as_str(), Hold::ToUse).await?;
        let group = group.ok_or(AccessError::UnknownGroup)?;
        let policy = policy.ok_or(AccessError::UnknownPolicy)?;
        edit.put_on(&POLICY_OF_GROUP, group, policy, change).await
    }

    async fn detach_policy(
        &self,
        group: &GroupName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let policy = edit.linked::<PolicyRow>(&[policy.as_str()]).await?.pop();
        let group = edit.own::<GroupRow>(group.as_str(), Hold::ToUse).await?;
        let (Some(group), Some(policy)) = (group, policy) else {
            return Err(AccessError::ChangedConcurrently.into());
        };
        edit.take_off(&POLICY_OF_GROUP, group, policy, change).await
    }

    async fn add_member(
        &self,
        group: &GroupName,
        principal_id: Uuid,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let group = edit.linked::<GroupRow>(&[group.as_str()]).await?.pop();
        let group = group.ok_or(AccessError::UnknownGroup)?;
        let principal = edit.principal(principal_id).await?;
        edit.put_on(&GROUP_OF_PRINCIPAL, principal, group, change)
            .await
    }

    async fn remove_member(
        &self,
        group: &GroupName,
        principal_id: Uuid,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let group = edit.linked::<GroupRow>(&[group.as_str()]).await?.pop();
        let group = group.ok_or(AccessError::ChangedConcurrently)?;
        let principal = edit.principal(principal_id).await?;
        edit.take_off(&GROUP_OF_PRINCIPAL, principal, group, change)
            .await
    }

    // From the reader: a list may lag a moment behind the writes. All in one
    // snapshot, so that each list fits its signature.
    async fn members(
        &self,
        group: &GroupName,
        page: PageRequest,
    ) -> Result<Page<Member>, AppError> {
        let tenant = self.tenant()?;
        // A tenant's list goes by the id of a member's row there, which says
        // who that is.
        let (members, id) = match tenant {
            None => (
                "SELECT m.principal_id AS row_id, m.principal_id, m.added_at \
                 FROM access.group_members m \
                 WHERE m.group_id = (SELECT id FROM access.groups WHERE name = ",
                "m.principal_id",
            ),
            Some(_) => (
                "SELECT m.principal_id AS row_id, s.principal_id, m.added_at \
                 FROM access.group_members m \
                 LEFT JOIN access.principals s ON s.id = m.principal_id \
                 WHERE m.group_id = (SELECT id FROM access.groups WHERE name = ",
                "s.principal_id",
            ),
        };
        let mut query = QueryBuilder::new(members);
        query.push_bind(group.as_str()).push(")");
        push_page(&mut query, &page, ("m.added_at", id), true)?;
        let mut tx = self
            .db
            .reader()
            .begin_with(ONE_SNAPSHOT)
            .await
            .map_err(AppError::internal)?;
        let members: Vec<MemberRow> = query
            .build_query_as()
            .fetch_all(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        // Whether the group is the one of this name, and whether each has it
        // on its list.
        let ids: Vec<Uuid> = members.iter().map(|member| member.row_id).collect();
        let rows = sqlx::query_as(concat!(
            group_rows!("WHERE g.name = $1"),
            " UNION ALL ",
            principal_rows!("SELECT unnest($2::uuid[]) AS id")
        ))
        .bind(group.as_str())
        .bind(ids)
        .fetch_all(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)?;
        let found = self.checked(rows, tenant).await?;
        let group = called(group.as_str(), found.groups.values())?;
        let members = members.into_iter().map(|member| {
            let id = member.row_id;
            let is_in = |group: &GroupRow| {
                let its_groups = found.principal(id).map(|principal| &principal.groups);
                its_groups.is_some_and(|groups| groups.contains(&group.id))
            };
            let principal_id = (member.principal_id)
                .filter(|who| row_in(tenant, *who) == id && group.is_some_and(is_in));
            Ok(Member {
                principal_id: principal_id.ok_or_else(|| not_asked_for(&PRINCIPALS, id))?,
                added_at: member.added_at,
            })
        });
        let members = members.collect::<Result<_, AppError>>()?;
        Ok(page.page(members, member_sort_key))
    }

    async fn groups_of(&self, principal_id: Uuid) -> Result<Vec<Group>, AppError> {
        let query = concat!(
            "WITH found AS (SELECT group_id AS id FROM access.group_members \
                            WHERE principal_id = $1) ",
            principal_rows!("SELECT $1::uuid AS id"),
            " UNION ALL ",
            groups_found!()
        );
        let id = row_in(self.tenant()?, principal_id);
        let found = self.read(By::Row(id), query).await?.of(Some(id))?;
        let held = found.principal(id);
        let held = held.map(|principal| principal.groups.as_slice());
        groups(
            held.unwrap_or_default()
                .iter()
                .map(|id| found.group(listed(&found.groups, *id)?)),
        )
    }
}

/// `found`, by name.
fn groups(
    found: impl IntoIterator<Item = Result<Group, AppError>>,
) -> Result<Vec<Group>, AppError> {
    let mut groups: Vec<Group> = found.into_iter().collect::<Result<_, _>>()?;
    groups.sort_by(|one, other| one.name().cmp(other.name()));
    Ok(groups)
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

    async fn was_ever_installed(&self, resource: &str) -> Result<bool, AppError> {
        let actions = PUTS.map(|action| action.name());
        let system = Author::System.kind();
        // The oldest first: what made a built-in is among the first records
        // of it.
        let first: Option<(Uuid, String, String, String)> = sqlx::query_as(
            "SELECT id, resource, action, actor_kind FROM access.changes \
             WHERE resource = $1 AND action = ANY($2) AND actor_kind = $3 \
             ORDER BY changed_at, id LIMIT 1",
        )
        .bind(resource)
        .bind(actions.as_slice())
        .bind(system)
        .fetch_optional(self.db.of_the_deployment().writer())
        .await
        .map_err(AppError::internal)?;
        let Some((id, of, action, by)) = first else {
            return Ok(false);
        };
        if of != resource || !actions.contains(&action.as_str()) || by != system {
            let why = format!(
                "the database gave the record {id} when it was asked whether a start ever made \
                 {resource}: somebody changed how it compares them"
            );
            return Err(DoesNotCount::new(why).into());
        }
        Ok(true)
    }
}

#[async_trait]
impl GrantRepository for PgAccessStore {
    async fn forget(&self, principal_id: Uuid, change: &Change) -> Result<bool, AppError> {
        let mut edit = self.begin().await?;
        let id = row_in(edit.tenant, principal_id);
        // Its row first, made if there is none, and locked either way.
        // Whoever gives it something locks that too: what was given just
        // before goes as well, and what is given after waits for the end.
        sqlx::query(
            "INSERT INTO access.principals (id) VALUES ($1) \
             ON CONFLICT (id) DO UPDATE SET id = EXCLUDED.id",
        )
        .bind(id)
        .execute(&mut *edit.tx)
        .await
        .map_err(AppError::internal)?;
        let mut removed = 0;
        for statement in [
            "DELETE FROM access.role_assignments WHERE principal_id = $1 RETURNING principal_id",
            "DELETE FROM access.group_members WHERE principal_id = $1 RETURNING principal_id",
            "DELETE FROM access.principal_policies WHERE principal_id = $1 RETURNING principal_id",
        ] {
            removed += edit.delete_links(statement, id).await?;
        }
        edit.delete(&PRINCIPALS, id).await?;
        if removed > 0 {
            return edit.save(change).await;
        }
        // It may have had a row all the same, with nothing left on its lists.
        edit.tx.commit().await.map_err(AppError::internal)?;
        Ok(false)
    }

    async fn tenant_of(&self, holder: HolderId) -> Result<Option<TenantId>, AppError> {
        clear::tenant_of(self, holder).await
    }

    async fn find_broken(&self, holder: HolderId) -> Result<BrokenHolder, AppError> {
        clear::find_broken(self, holder).await
    }

    async fn clear(&self, holder: &EmptyHolder, change: &Change) -> Result<Emptied, AppError> {
        clear::clear(self, holder, change).await
    }
}

/// What applies to the principal `$1`, which is null for an anonymous caller,
/// and to everyone who holds the role called `$2` without being given it.
const CALLER: &str = concat!(
    "WITH caller_groups AS ( \
         SELECT group_id AS id FROM access.group_members WHERE principal_id = $1 \
     ), caller_roles AS ( \
         SELECT role_id AS id FROM access.role_assignments WHERE principal_id = $1 \
         UNION \
         SELECT gr.role_id FROM access.group_roles gr \
         JOIN caller_groups g ON g.id = gr.group_id \
         UNION \
         SELECT id FROM access.roles WHERE name = $2 \
     ), caller_policies AS ( \
         SELECT policy_id AS id FROM access.principal_policies WHERE principal_id = $1 \
         UNION \
         SELECT gp.policy_id FROM access.group_policies gp \
         JOIN caller_groups g ON g.id = gp.group_id \
         UNION \
         SELECT rp.policy_id FROM access.role_policies rp \
         JOIN caller_roles r ON r.id = rp.role_id \
     ) ",
    principal_rows!("SELECT $1::uuid AS id"),
    " UNION ALL ",
    group_rows!("JOIN caller_groups c ON c.id = g.id"),
    " UNION ALL ",
    role_rows!("JOIN caller_roles c ON c.id = r.id"),
    " UNION ALL ",
    policy_rows!("JOIN caller_policies c ON c.id = p.id")
);

/// As [`CALLER`], in a tenant, for the principal whose row is `$1`, and with the
/// id of the role that everyone holds as `$2`. Of a built-in role, the tenant
/// has a row if its admin changed it: `$3` are the ids of the built-in roles,
/// and `$4` those of the tenant's rows of them.
const CALLER_IN_A_TENANT: &str = concat!(
    "WITH caller_groups AS ( \
         SELECT group_id AS id FROM access.group_members WHERE principal_id = $1 \
     ), caller_roles AS ( \
         SELECT role_id AS id FROM access.role_assignments WHERE principal_id = $1 \
         UNION \
         SELECT gr.role_id FROM access.group_roles gr \
         JOIN caller_groups g ON g.id = gr.group_id \
         UNION \
         SELECT $2::uuid \
     ), role_row_ids AS ( \
         SELECT id FROM caller_roles \
         UNION \
         SELECT changed.row_id \
         FROM unnest($3::uuid[], $4::uuid[]) AS changed (role_id, row_id) \
         JOIN caller_roles r ON r.id = changed.role_id \
     ), caller_policies AS ( \
         SELECT policy_id AS id FROM access.principal_policies WHERE principal_id = $1 \
         UNION \
         SELECT gp.policy_id FROM access.group_policies gp \
         JOIN caller_groups g ON g.id = gp.group_id \
         UNION \
         SELECT rp.policy_id FROM access.role_policies rp \
         JOIN role_row_ids r ON r.id = rp.role_id \
     ) ",
    principal_rows!("SELECT $1::uuid AS id"),
    " UNION ALL ",
    group_rows!("JOIN caller_groups c ON c.id = g.id"),
    " UNION ALL ",
    role_rows!("JOIN role_row_ids c ON c.id = r.id"),
    " UNION ALL ",
    policy_rows!("JOIN caller_policies c ON c.id = p.id")
);

/// A tenant's rows of built-in roles, and the policies of its own that its
/// admin attached to one.
const CHANGED_ROLES: &str = concat!(
    "WITH found AS (SELECT id FROM access.roles WHERE built_in) ",
    roles_found!()
);

/// Of the deployment's rows, for a tenant: the built-in roles and policies, and
/// the roles `$1` and the policies `$2`, which the tenant's lists name.
const BUILT_INS: &str = concat!(
    role_rows!("WHERE r.built_in OR r.id = ANY($1)"),
    " UNION ALL ",
    policy_rows!("WHERE p.built_in OR p.id = ANY($2)")
);

#[async_trait]
impl PolicySource for PgAccessStore {
    /// One query, since the authorizer runs it on every request, and so one
    /// snapshot.
    async fn policies_for(
        &self,
        principal_id: Option<Uuid>,
        implicit: &RoleName,
    ) -> Result<CallerPolicies, AppError> {
        let (mut found, mut its_id) = self.read_caller(principal_id, implicit).await?;
        if its_id.is_none() && self.is_lost(implicit).await? {
            // Another server may have made it since the first look.
            (found, its_id) = self.read_caller(principal_id, implicit).await?;
            if its_id.is_none() {
                let why = format!(
                    "the role {implicit}, which nobody has to be given, is gone, and no record \
                     says that Bento deleted it"
                );
                return Err(DoesNotCount::new(why).into());
            }
        }
        found.held(principal_id, (implicit, its_id))
    }

    /// Two queries at the same moment, one for each layer, so that Postgres
    /// hides everything else from either (ADR 0223).
    async fn policies_in(
        &self,
        tenant: TenantId,
        principal_id: Uuid,
        implicit: &RoleName,
    ) -> Result<Layers, AppError> {
        // Neither is dropped where the other fails: it may be the one that
        // tries whether a lock is gone, and nobody else would for a while.
        let (deployments, tenants) = join(
            self.policies_for(Some(principal_id), implicit),
            self.held_in(tenant, principal_id, implicit),
        )
        .await;
        Ok(Layers {
            deployments: deployments?,
            tenants: tenants?,
        })
    }
}
