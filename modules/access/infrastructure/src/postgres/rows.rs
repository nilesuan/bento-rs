//! What the tables of the `access` schema hold, as the module wrote it
//! (ADR 0182). Whoever can change the database could otherwise make
//! themselves an admin, so nothing here counts before its signature has been
//! checked.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    mem,
    sync::Arc,
};

use access_domain::{
    CallerPolicies, DoesNotCount, Group, GroupId, GroupName, Policy, PolicyDocument, PolicyId,
    PolicyName, Role, RoleId, RoleName, Shipped,
};
use kernel::{AppError, TenantId, Timestamp};
use platform::{
    crypto::{KeysError, OfSignedTable, Opener, Signed, SignedList, SignedTable, Unsigned},
    database::PgTimestamp,
};
use sha2::{Digest as _, Sha256};
use sqlx::{FromRow, Row, postgres::PgRow};
use uuid::Uuid;

/// The tables whose rows the module signs, in the order in which a change
/// locks them: two changes that lock rows of several never wait for each
/// other.
pub const SIGNED: &[SignedTable] = &[POLICIES, ROLES, GROUPS, PRINCIPALS];

pub(crate) const POLICIES: SignedTable = SignedTable::new(
    "access.policies",
    &[
        "name",
        "description",
        "document",
        "built_in",
        "built_in_revision",
        "created_at",
        "updated_at",
        "tenant_id",
    ],
);

/// A tenant's row of a built-in role has the policies that its admin attached
/// to it, and those that they took off it (ADR 0221).
pub(crate) const ROLES: SignedTable = SignedTable::new(
    "access.roles",
    &[
        "name",
        "description",
        "built_in",
        "built_in_revision",
        "tenant_id",
    ],
)
.with_lists(&[ROLE_POLICIES, ROLE_POLICIES_TAKEN_OFF]);

/// A group's members are signed with each of them, as one of [`PRINCIPALS`]:
/// a request asks which groups its caller is in, never who else is.
pub(crate) const GROUPS: SignedTable =
    SignedTable::new("access.groups", &["name", "description", "tenant_id"])
        .with_lists(&[GROUP_ROLES, GROUP_POLICIES]);

/// The users and service accounts that were given something. The id of the row
/// says in which tenant ([`row_in`]).
pub(crate) const PRINCIPALS: SignedTable = SignedTable::new("access.principals", &[])
    .with_lists(&[ROLE_ASSIGNMENTS, GROUP_MEMBERS, PRINCIPAL_POLICIES]);

pub(crate) const ROLE_POLICIES: SignedList =
    SignedList::new("access.role_policies", "role_id", "policy_id");
pub(crate) const ROLE_POLICIES_TAKEN_OFF: SignedList =
    SignedList::new("access.role_policies_taken_off", "role_id", "policy_id");
pub(crate) const GROUP_ROLES: SignedList =
    SignedList::new("access.group_roles", "group_id", "role_id").items_taken_off_first();
pub(crate) const GROUP_POLICIES: SignedList =
    SignedList::new("access.group_policies", "group_id", "policy_id");
pub(crate) const ROLE_ASSIGNMENTS: SignedList =
    SignedList::new("access.role_assignments", "principal_id", "role_id").items_taken_off_first();
pub(crate) const GROUP_MEMBERS: SignedList =
    SignedList::new("access.group_members", "principal_id", "group_id").items_taken_off_first();
pub(crate) const PRINCIPAL_POLICIES: SignedList =
    SignedList::new("access.principal_policies", "principal_id", "policy_id");

/// The id of the row that says what somebody has in `tenant`, or what its
/// admin made of a built-in role there, by their `id`. The deployment's is the
/// id itself. That of a tenant's comes from both, so that a request finds it by
/// its primary key, and nothing that is on the lists of one tenant's row is
/// ever taken for another's (ADR 0223). The first 16 bytes of a SHA-256 hash,
/// as a version 8 UUID.
pub(crate) fn row_in(tenant: Option<TenantId>, id: Uuid) -> Uuid {
    let Some(tenant) = tenant else {
        return id;
    };
    let mut hash = Sha256::new();
    hash.update(b"access/in-tenant/v1\0");
    hash.update(tenant.as_uuid().as_bytes());
    hash.update(id.as_bytes());
    let digest = hash.finalize();
    let bytes = digest
        .first_chunk()
        .expect("a SHA-256 digest is 32 bytes long");
    uuid::Builder::from_custom_bytes(*bytes).into_uuid()
}

/// Whose a row is, as the column `tenant_id` says it.
pub(crate) fn column_of(tenant: Option<TenantId>) -> Uuid {
    tenant.map_or_else(Uuid::nil, TenantId::as_uuid)
}

// Each of these selects rows of one table for `AnyRow`, all with the same
// columns, so that one query can read several tables with `UNION ALL`, and so
// in one snapshot: a list always fits its signature, whatever is being
// changed. Every column that a signature covers has its own name, and each
// list that of its table. Macros, so that `concat!` keeps every query a
// literal. What follows says which rows.

macro_rules! policy_rows {
    ($which:expr) => {
        concat!(
            "SELECT 'policy' AS kind, p.id, p.key_version, p.signature, p.name, p.description, \
                 p.document::text AS document, p.built_in, p.built_in_revision, p.created_at, \
                 p.updated_at, p.tenant_id, NULL::uuid AS principal_id, \
                 NULL::uuid[] AS \"access.role_policies\", \
                 NULL::uuid[] AS \"access.role_policies_taken_off\", \
                 NULL::uuid[] AS \"access.group_roles\", \
                 NULL::uuid[] AS \"access.group_policies\", \
                 NULL::uuid[] AS \"access.role_assignments\", \
                 NULL::uuid[] AS \"access.group_members\", \
                 NULL::uuid[] AS \"access.principal_policies\" \
             FROM access.policies p ",
            $which
        )
    };
}

macro_rules! role_rows {
    ($which:expr) => {
        concat!(
            "SELECT 'role' AS kind, r.id, r.key_version, r.signature, r.name, r.description, \
                 NULL::text AS document, r.built_in, r.built_in_revision, \
                 NULL::timestamptz AS created_at, NULL::timestamptz AS updated_at, \
                 r.tenant_id, NULL::uuid AS principal_id, \
                 ARRAY(SELECT policy_id FROM access.role_policies WHERE role_id = r.id) \
                     AS \"access.role_policies\", \
                 ARRAY(SELECT policy_id FROM access.role_policies_taken_off \
                       WHERE role_id = r.id) AS \"access.role_policies_taken_off\", \
                 NULL::uuid[] AS \"access.group_roles\", \
                 NULL::uuid[] AS \"access.group_policies\", \
                 NULL::uuid[] AS \"access.role_assignments\", \
                 NULL::uuid[] AS \"access.group_members\", \
                 NULL::uuid[] AS \"access.principal_policies\" \
             FROM access.roles r ",
            $which
        )
    };
}

macro_rules! group_rows {
    ($which:expr) => {
        concat!(
            "SELECT 'group' AS kind, g.id, g.key_version, g.signature, g.name, g.description, \
                 NULL::text AS document, NULL::boolean AS built_in, \
                 NULL::integer AS built_in_revision, \
                 NULL::timestamptz AS created_at, NULL::timestamptz AS updated_at, \
                 g.tenant_id, NULL::uuid AS principal_id, \
                 NULL::uuid[] AS \"access.role_policies\", \
                 NULL::uuid[] AS \"access.role_policies_taken_off\", \
                 ARRAY(SELECT role_id FROM access.group_roles WHERE group_id = g.id) \
                     AS \"access.group_roles\", \
                 ARRAY(SELECT policy_id FROM access.group_policies WHERE group_id = g.id) \
                     AS \"access.group_policies\", \
                 NULL::uuid[] AS \"access.role_assignments\", \
                 NULL::uuid[] AS \"access.group_members\", \
                 NULL::uuid[] AS \"access.principal_policies\" \
             FROM access.groups g ",
            $which
        )
    };
}

/// Of `$ids`, a subquery that gives each principal's `id`. One that holds
/// something and has no row in `access.principals` comes too, without a
/// signature: a release from before this table gave it that, or somebody
/// else did. One with neither does not.
macro_rules! principal_rows {
    ($ids:expr) => {
        concat!(
            "SELECT 'principal' AS kind, c.id, s.key_version, s.signature, NULL::text AS name, \
                 NULL::text AS description, NULL::text AS document, NULL::boolean AS built_in, \
                 NULL::integer AS built_in_revision, \
                 NULL::timestamptz AS created_at, NULL::timestamptz AS updated_at, \
                 NULL::uuid AS tenant_id, s.principal_id, \
                 NULL::uuid[] AS \"access.role_policies\", \
                 NULL::uuid[] AS \"access.role_policies_taken_off\", \
                 NULL::uuid[] AS \"access.group_roles\", \
                 NULL::uuid[] AS \"access.group_policies\", \
                 ARRAY(SELECT role_id FROM access.role_assignments WHERE principal_id = c.id) \
                     AS \"access.role_assignments\", \
                 ARRAY(SELECT group_id FROM access.group_members WHERE principal_id = c.id) \
                     AS \"access.group_members\", \
                 ARRAY(SELECT policy_id FROM access.principal_policies \
                       WHERE principal_id = c.id) AS \"access.principal_policies\" \
             FROM (",
            $ids,
            ") AS c LEFT JOIN access.principals s ON s.id = c.id \
             WHERE s.id IS NOT NULL \
                 OR EXISTS (SELECT 1 FROM access.role_assignments WHERE principal_id = c.id) \
                 OR EXISTS (SELECT 1 FROM access.group_members WHERE principal_id = c.id) \
                 OR EXISTS (SELECT 1 FROM access.principal_policies WHERE principal_id = c.id)"
        )
    };
}

/// The roles whose `id` is in `found`, which a `WITH` in front of it names,
/// and the policies on their lists.
macro_rules! roles_found {
    () => {
        concat!(
            role_rows!("WHERE r.id IN (SELECT id FROM found)"),
            " UNION ALL ",
            policy_rows!(
                "WHERE p.id IN (SELECT policy_id FROM access.role_policies \
                                WHERE role_id IN (SELECT id FROM found))"
            )
        )
    };
}

/// The groups whose `id` is in `found`, and the roles and policies on their
/// lists.
macro_rules! groups_found {
    () => {
        concat!(
            group_rows!("WHERE g.id IN (SELECT id FROM found)"),
            " UNION ALL ",
            role_rows!(
                "WHERE r.id IN (SELECT role_id FROM access.group_roles \
                                WHERE group_id IN (SELECT id FROM found))"
            ),
            " UNION ALL ",
            policy_rows!(
                "WHERE p.id IN (SELECT policy_id FROM access.group_policies \
                                WHERE group_id IN (SELECT id FROM found))"
            )
        )
    };
}

pub(crate) use {group_rows, groups_found, policy_rows, principal_rows, role_rows, roles_found};

/// A row that has a name, by which admins say which one they mean.
pub(crate) trait Named: OfSignedTable + for<'r> FromRow<'r, PgRow> + Send + Unpin {
    /// Selects the rows with the ids bound as `$1`.
    const BY_ID: &'static str;

    /// Whether some ship with the code, as the column `built_in` then says. A
    /// tenant has those of the deployment's.
    const SOME_ARE_BUILT_IN: bool;

    fn id(&self) -> Uuid;

    fn name(&self) -> &str;

    /// Whose it is: all zeros for the deployment's.
    fn tenant_id(&self) -> Uuid;
}

/// The one of `rows`, which were asked for by `name`, that has it. It is an
/// error if the database gave another as well, or in its place.
///
/// Whoever owns the database can make it say of any two texts, or ids, that
/// they are the same: with an operator of their own, in a schema that they
/// have every session look in first, or with a view in the place of a table.
/// What a row holds is signed, and that it is the one that was asked for is
/// not. So nothing that a query finds by a name or an id is taken before the
/// two have been compared here (ADR 0182).
pub(crate) fn called<'r, T: Named + 'r>(
    name: &str,
    rows: impl IntoIterator<Item = &'r T>,
) -> Result<Option<&'r T>, AppError> {
    let mut found = None;
    for row in rows {
        if row.name() != name || found.replace(row).is_some() {
            return Err(not_asked_for(&T::TABLE, row.id()));
        }
    }
    Ok(found)
}

/// The database gave the row `id` of `table` when it was asked for another.
pub(crate) fn not_asked_for(table: &SignedTable, id: Uuid) -> AppError {
    let table = table.name();
    let why = format!(
        "the database gave the row {id} of {table} when it was asked for another one: somebody \
         changed how it compares them"
    );
    DoesNotCount::new(why).into()
}

/// The database gave what is on a list of `other` when it was asked for what
/// is on that of `id`.
pub(crate) fn links_of_another(other: Uuid, id: Uuid) -> AppError {
    let why = format!("the database gave the links of {other} for those of {id}");
    DoesNotCount::new(why).into()
}

/// The row `id` of `table` does not count, though its lists were emptied and
/// it was signed.
pub(crate) fn not_emptied(table: &SignedTable, id: Uuid) -> AppError {
    let table = table.name();
    let why = format!(
        "the row {id} of {table} does not count yet: the database did not give all that is on \
         its lists"
    );
    DoesNotCount::new(why).into()
}

/// The database does not give the row `id` of `table`, which it has locked
/// for this transaction, so that nobody deletes it.
pub(crate) fn not_given(table: &SignedTable, id: Uuid) -> AppError {
    let table = table.name();
    let why = format!("the database locked the row {id} of {table}, and then did not give it");
    DoesNotCount::new(why).into()
}

pub(crate) struct PolicyRow {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    description: String,
    document: String,
    pub(crate) built_in: bool,
    built_in_revision: Option<i32>,
    // Read once the row has checked out: somebody else may have put a time
    // there that no `Timestamp` holds, and that row alone must fail, not the
    // query that also read others.
    created_at: sqlx::Result<Timestamp>,
    updated_at: sqlx::Result<Timestamp>,
    tenant_id: Uuid,
}

impl OfSignedTable for PolicyRow {
    const TABLE: SignedTable = POLICIES;
    /// Which table it is from, and what is null for a row of this one.
    const UNSIGNED: &'static [&'static str] = &[
        "kind",
        "principal_id",
        ROLE_POLICIES.table(),
        ROLE_POLICIES_TAKEN_OFF.table(),
        GROUP_ROLES.table(),
        GROUP_POLICIES.table(),
        ROLE_ASSIGNMENTS.table(),
        GROUP_MEMBERS.table(),
        PRINCIPAL_POLICIES.table(),
    ];
}

impl Named for PolicyRow {
    const BY_ID: &'static str = policy_rows!("WHERE p.id = ANY($1)");
    const SOME_ARE_BUILT_IN: bool = true;

    fn id(&self) -> Uuid {
        self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn tenant_id(&self) -> Uuid {
        self.tenant_id
    }
}

impl FromRow<'_, PgRow> for PolicyRow {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let time = |column| row.try_get::<PgTimestamp, _>(column).map(Timestamp::from);
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            document: row.try_get("document")?,
            built_in: row.try_get("built_in")?,
            built_in_revision: row.try_get("built_in_revision")?,
            created_at: time("created_at"),
            updated_at: time("updated_at"),
            tenant_id: row.try_get("tenant_id")?,
        })
    }
}

impl PolicyRow {
    /// What the deployment's row of `policy`, which the code ships, is to hold.
    pub(crate) fn of_the_code(policy: &Policy) -> Self {
        Self {
            id: policy.id().as_uuid(),
            name: policy.name().to_string(),
            description: policy.description().to_owned(),
            document: policy.document().to_value().to_string(),
            built_in: true,
            built_in_revision: None,
            created_at: Ok(policy.created_at()),
            updated_at: Ok(policy.updated_at()),
            tenant_id: Uuid::nil(),
        }
    }

    /// Its document, if it is one.
    pub(crate) fn document(&self) -> Option<PolicyDocument> {
        PolicyDocument::parse(&self.document).ok()
    }

    /// Whether it is a built-in one that `revision`, or an earlier one, wrote.
    pub(crate) fn is_built_in_by(&self, revision: u32) -> bool {
        let written = self.built_in_revision.map_or(-1, i64::from);
        self.built_in && written <= i64::from(revision)
    }

    pub(crate) fn into_policy(self) -> Result<Policy, AppError> {
        let name = policy_name(&self.name)?;
        let document = PolicyDocument::parse(&self.document)
            .map_err(|err| corrupt(format!("the stored policy {name}: {err}")))?;
        Ok(Policy::restore(
            PolicyId::from_uuid(self.id),
            name,
            self.description,
            document,
            self.built_in,
            revision(self.built_in_revision)?,
            self.created_at.map_err(AppError::internal)?,
            self.updated_at.map_err(AppError::internal)?,
        ))
    }
}

#[derive(FromRow)]
pub(crate) struct RoleRow {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    description: String,
    /// In a tenant, that it says what its admin made of a built-in role.
    pub(crate) built_in: bool,
    built_in_revision: Option<i32>,
    tenant_id: Uuid,
    #[sqlx(rename = "access.role_policies")]
    pub(crate) policies: Vec<Uuid>,
    /// Those that ship with the built-in role and that the tenant's admin took
    /// off it.
    #[sqlx(rename = "access.role_policies_taken_off")]
    pub(crate) taken_off: Vec<Uuid>,
}

impl OfSignedTable for RoleRow {
    const TABLE: SignedTable = ROLES;
    /// Which table it is from, and what is null for a row of this one.
    const UNSIGNED: &'static [&'static str] = &[
        "kind",
        "document",
        "created_at",
        "updated_at",
        "principal_id",
        GROUP_ROLES.table(),
        GROUP_POLICIES.table(),
        ROLE_ASSIGNMENTS.table(),
        GROUP_MEMBERS.table(),
        PRINCIPAL_POLICIES.table(),
    ];
}

impl Named for RoleRow {
    const BY_ID: &'static str = role_rows!("WHERE r.id = ANY($1)");
    const SOME_ARE_BUILT_IN: bool = true;

    fn id(&self) -> Uuid {
        self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn tenant_id(&self) -> Uuid {
        self.tenant_id
    }
}

impl RoleRow {
    /// The role, with the policies that `names` has names for.
    pub(crate) fn role(&self, names: Vec<PolicyName>) -> Result<Role, AppError> {
        Ok(Role::restore(
            RoleId::from_uuid(self.id),
            role_name(&self.name)?,
            self.description.clone(),
            self.built_in,
            revision(self.built_in_revision)?,
            names,
        ))
    }

    /// The built-in role `id` of the code's, with no policy.
    fn of_the_code(id: Uuid, name: &RoleName) -> Self {
        Self {
            id,
            name: name.to_string(),
            description: String::new(),
            built_in: true,
            built_in_revision: None,
            tenant_id: Uuid::nil(),
            policies: Vec::new(),
            taken_off: Vec::new(),
        }
    }

    /// This built-in role as it is in a tenant: with the policies that the code
    /// ships with it, but for those that are taken off it in `changed`, the
    /// tenant's row of it, and with those that are attached to it there. What
    /// admins made of it for the deployment is not the tenant's.
    pub(crate) fn in_a_tenant(mut self, changed: Option<&Self>, shipped: &Shipped) -> Self {
        let (attached, taken_off) = changed.map_or((&[][..], &[][..]), |changed| {
            (&changed.policies, &changed.taken_off)
        });
        let ships = shipped.with_role(RoleId::from_uuid(self.id));
        let ships = ships.map(PolicyId::as_uuid);
        self.policies = sorted(
            ships
                .filter(|policy| !taken_off.contains(policy))
                .chain(attached.iter().copied()),
        );
        self
    }
}

#[derive(FromRow)]
pub(crate) struct GroupRow {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    description: String,
    tenant_id: Uuid,
    #[sqlx(rename = "access.group_roles")]
    pub(crate) roles: Vec<Uuid>,
    #[sqlx(rename = "access.group_policies")]
    pub(crate) policies: Vec<Uuid>,
}

impl OfSignedTable for GroupRow {
    const TABLE: SignedTable = GROUPS;
    /// Which table it is from, and what is null for a row of this one.
    const UNSIGNED: &'static [&'static str] = &[
        "kind",
        "document",
        "built_in",
        "built_in_revision",
        "created_at",
        "updated_at",
        "principal_id",
        ROLE_POLICIES.table(),
        ROLE_POLICIES_TAKEN_OFF.table(),
        ROLE_ASSIGNMENTS.table(),
        GROUP_MEMBERS.table(),
        PRINCIPAL_POLICIES.table(),
    ];
}

impl Named for GroupRow {
    const BY_ID: &'static str = group_rows!("WHERE g.id = ANY($1)");
    const SOME_ARE_BUILT_IN: bool = false;

    fn id(&self) -> Uuid {
        self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn tenant_id(&self) -> Uuid {
        self.tenant_id
    }
}

#[derive(FromRow)]
pub(crate) struct PrincipalRow {
    pub(crate) id: Uuid,
    /// Who it says it is, in a tenant.
    principal_id: Option<Uuid>,
    #[sqlx(rename = "access.role_assignments")]
    pub(crate) roles: Vec<Uuid>,
    #[sqlx(rename = "access.group_members")]
    pub(crate) groups: Vec<Uuid>,
    #[sqlx(rename = "access.principal_policies")]
    pub(crate) policies: Vec<Uuid>,
}

impl OfSignedTable for PrincipalRow {
    const TABLE: SignedTable = PRINCIPALS;
    /// Which table it is from, what is null for a row of this one, and who it
    /// says it is, which [`PrincipalRow::who`] compares with its id.
    const UNSIGNED: &'static [&'static str] = &[
        "kind",
        "name",
        "description",
        "document",
        "built_in",
        "built_in_revision",
        "created_at",
        "updated_at",
        "tenant_id",
        "principal_id",
        ROLE_POLICIES.table(),
        ROLE_POLICIES_TAKEN_OFF.table(),
        GROUP_ROLES.table(),
        GROUP_POLICIES.table(),
    ];
}

impl PrincipalRow {
    /// Whose row it is in `tenant`. None where it does not say, or where that
    /// is not whom its id comes from: nothing signs who it says it is.
    pub(crate) fn who(&self, tenant: Option<TenantId>) -> Option<Uuid> {
        who_has_the_row(self.id, tenant, self.principal_id)
    }
}

/// Whose the row `id` of a principal is in `tenant`, where it `says` who.
pub(crate) fn who_has_the_row(
    id: Uuid,
    tenant: Option<TenantId>,
    says: Option<Uuid>,
) -> Option<Uuid> {
    let who = if tenant.is_some() { says } else { Some(id) };
    who.filter(|who| row_in(tenant, *who) == id)
}

/// A row of one of the four tables, as a query read it.
pub(crate) enum AnyRow {
    Policy(Signed<PolicyRow>),
    Role(Signed<RoleRow>),
    Group(Signed<GroupRow>),
    Principal(Signed<PrincipalRow>),
}

impl FromRow<'_, PgRow> for AnyRow {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(match row.try_get("kind")? {
            "principal" => Self::Principal(Signed::from_row(row)?),
            "group" => Self::Group(Signed::from_row(row)?),
            "role" => Self::Role(Signed::from_row(row)?),
            _ => Self::Policy(Signed::from_row(row)?),
        })
    }
}

impl AnyRow {
    /// The version of the module's key that its signature names.
    pub(crate) fn version(&self) -> Option<i32> {
        match self {
            Self::Policy(row) => row.version(),
            Self::Role(row) => row.version(),
            Self::Group(row) => row.version(),
            Self::Principal(row) => row.version(),
        }
    }
}

/// What was read for somebody, by id, once every row of it has checked out.
///
/// What a tenant has is its own, and what is built in
/// ([`add_built_in_roles`](Self::add_built_in_roles),
/// [`add_built_ins`](Self::add_built_ins)).
#[derive(Default)]
pub(crate) struct Checked {
    pub(crate) policies: BTreeMap<Uuid, PolicyRow>,
    pub(crate) roles: BTreeMap<Uuid, RoleRow>,
    pub(crate) groups: BTreeMap<Uuid, GroupRow>,
    pub(crate) principals: BTreeMap<Uuid, PrincipalRow>,
    /// For whom it was read.
    tenant: Option<TenantId>,
    /// What a tenant has by the code, without a row. Nothing for the
    /// deployment: what a list of its names has to be there.
    shipped: Arc<Shipped>,
}

impl Checked {
    /// What `rows` hold, which were asked for of `tenant`, or an error that
    /// names one that does not count, or that is somebody else's.
    pub(crate) fn read(
        opener: &Opener,
        rows: Vec<AnyRow>,
        tenant: Option<TenantId>,
    ) -> Result<Self, AppError> {
        fn add<T: Named>(
            rows: &mut BTreeMap<Uuid, T>,
            row: T,
            tenant: Option<TenantId>,
        ) -> Result<(), AppError> {
            is_of(&row, tenant)?;
            rows.insert(row.id(), row);
            Ok(())
        }

        let mut checked = Self {
            tenant,
            ..Self::default()
        };
        for row in rows {
            match row {
                AnyRow::Policy(row) => {
                    let policy = opener.signed(row).map_err(unless_it_counts)?;
                    add(&mut checked.policies, policy, tenant)?;
                }
                AnyRow::Role(row) => {
                    let role = opener.signed(row).map_err(unless_it_counts)?;
                    add(&mut checked.roles, role, tenant)?;
                }
                AnyRow::Group(row) => {
                    let group = opener.signed(row).map_err(unless_it_counts)?;
                    add(&mut checked.groups, group, tenant)?;
                }
                AnyRow::Principal(row) => {
                    let principal = opener.signed(row).map_err(unless_it_counts)?;
                    checked.principals.insert(principal.id, principal);
                }
            }
        }
        Ok(checked)
    }

    /// The same, once it holds no principal but the one whose row is `asked`:
    /// with the lists of another, somebody would hold what that one was given.
    pub(crate) fn of(self, asked: Option<Uuid>) -> Result<Self, AppError> {
        match self.principals.keys().find(|id| Some(**id) != asked) {
            Some(other) => Err(not_asked_for(&PRINCIPALS, *other)),
            None => Ok(self),
        }
    }

    /// The tenant's rows of built-in roles, by their ids, which say what its
    /// admin made of each. What is left are roles of its own.
    fn take_changed_roles(&mut self) -> BTreeMap<Uuid, RoleRow> {
        let roles = mem::take(&mut self.roles);
        let (changed, own) = roles.into_iter().partition(|(_, role)| role.built_in);
        self.roles = own;
        changed
    }

    /// Adds the built-in roles that the code knows, as they are in the tenant
    /// that this was read for.
    pub(crate) fn add_built_in_roles(&mut self, shipped: &Arc<Shipped>) {
        let changed = self.take_changed_roles();
        for (id, name) in shipped.roles() {
            let id = id.as_uuid();
            let role = RoleRow::of_the_code(id, name);
            let changed = changed.get(&row_in(self.tenant, id));
            self.roles.insert(id, role.in_a_tenant(changed, shipped));
        }
        self.shipped = Arc::clone(shipped);
    }

    /// Adds the built-in roles and policies of `deployments`, each role as it
    /// is in the tenant that this was read for.
    ///
    /// A role there that is not built in any more has left the code, and every
    /// tenant with it: it comes off the lists that name it.
    pub(crate) fn add_built_ins(&mut self, deployments: Self, shipped: &Arc<Shipped>) {
        let changed = self.take_changed_roles();
        let mut left = BTreeSet::new();
        for (id, role) in deployments.roles {
            if role.built_in {
                let changed = changed.get(&row_in(self.tenant, id));
                self.roles.insert(id, role.in_a_tenant(changed, shipped));
            } else {
                left.insert(id);
            }
        }
        let policies = deployments.policies.into_iter();
        self.policies
            .extend(policies.filter(|(_, policy)| policy.built_in));
        for principal in self.principals.values_mut() {
            principal.roles.retain(|role| !left.contains(role));
        }
        for group in self.groups.values_mut() {
            group.roles.retain(|role| !left.contains(role));
        }
        self.shipped = Arc::clone(shipped);
    }

    /// The roles and the policies that are on lists here, and are neither here
    /// nor in the code.
    pub(crate) fn not_here(&self) -> (Vec<Uuid>, Vec<Uuid>) {
        let principals = self.principals.values();
        let roles = principals.flat_map(|principal| &principal.roles);
        let roles = roles.chain(self.groups.values().flat_map(|group| &group.roles));
        let roles = roles.filter(|id| !self.roles.contains_key(id));
        let principals = self.principals.values();
        let policies = principals.flat_map(|principal| &principal.policies);
        let policies = policies
            .chain(self.groups.values().flat_map(|group| &group.policies))
            .chain(self.roles.values().flat_map(|role| &role.policies));
        let policies = policies.filter(|id| {
            !self.policies.contains_key(id)
                && self.shipped.policy(PolicyId::from_uuid(**id)).is_none()
        });
        (sorted(roles.copied()), sorted(policies.copied()))
    }

    /// What the one whose row is `id` holds; none if they were given nothing.
    pub(crate) fn principal(&self, id: Uuid) -> Option<&PrincipalRow> {
        self.principals.get(&id)
    }

    /// The policy `id`, which is on a list.
    pub(crate) fn take_policy(&mut self, id: Uuid) -> Result<PolicyRow, AppError> {
        let policy = self.policies.remove(&id);
        policy.ok_or_else(|| missing(&POLICIES, id))
    }

    /// The policy `id`, which is on a list, as it applies: in a tenant, one
    /// that is built in says what the code does.
    fn applied(&mut self, id: Uuid) -> Result<Arc<Policy>, AppError> {
        match self.shipped.policy(PolicyId::from_uuid(id)) {
            Some(shipped) => Ok(Arc::clone(shipped)),
            None => self.take_policy(id)?.into_policy().map(Arc::new),
        }
    }

    /// The names of the policies with these `ids`, which are on a list.
    fn policy_names(&self, ids: &[Uuid]) -> Result<Vec<PolicyName>, AppError> {
        let name = |id: &Uuid| match self.policies.get(id) {
            Some(policy) => policy_name(&policy.name),
            // In a tenant, the code may be ahead of the deployment's rows, or
            // behind them, while servers of two releases run.
            None => match self.shipped.policy(PolicyId::from_uuid(*id)) {
                Some(shipped) => Ok(shipped.name().clone()),
                None => Err(missing(&POLICIES, *id)),
            },
        };
        ids.iter().map(name).collect()
    }

    pub(crate) fn role(&self, role: &RoleRow) -> Result<Role, AppError> {
        role.role(self.policy_names(&role.policies)?)
    }

    pub(crate) fn group(&self, group: &GroupRow) -> Result<Group, AppError> {
        let role = |id: &Uuid| role_name(&listed(&self.roles, *id)?.name);
        Ok(Group::restore(
            GroupId::from_uuid(group.id),
            group_name(&group.name)?,
            group.description.clone(),
            group.roles.iter().map(role).collect::<Result<_, _>>()?,
            self.policy_names(&group.policies)?,
        ))
    }

    /// What applies to the one whose row is `caller`, and to everybody who
    /// holds the role `implicit`, whose id comes with it if it is here,
    /// without being given it.
    pub(crate) fn held(
        mut self,
        caller: Option<Uuid>,
        (implicit, its_id): (&RoleName, Option<Uuid>),
    ) -> Result<CallerPolicies, AppError> {
        let mut held = CallerPolicies::default();
        // It applies by its name where it is not installed yet.
        let mut role_names = BTreeSet::from([implicit.clone()]);
        let mut roles: BTreeSet<Uuid> = its_id.into_iter().collect();
        let mut policies = BTreeSet::new();
        // From each list to what it names, which has to be there: a row that
        // is gone may have said what the caller may not do.
        if let Some(caller) = caller.and_then(|id| self.principal(id)) {
            roles.extend(&caller.roles);
            policies.extend(&caller.policies);
            for group in &caller.groups {
                let group = listed(&self.groups, *group)?;
                roles.extend(&group.roles);
                policies.extend(&group.policies);
                held.groups.push(group_name(&group.name)?);
            }
        }
        for role in roles {
            let role = listed(&self.roles, role)?;
            policies.extend(&role.policies);
            role_names.insert(role_name(&role.name)?);
        }
        held.groups.sort();
        held.roles = role_names.into_iter().collect();
        held.policies = policies
            .into_iter()
            .map(|id| self.applied(id))
            .collect::<Result<_, _>>()?;
        // One of a tenant's own may have the name of a built-in one.
        held.policies
            .sort_by(|one, other| (one.name(), one.id()).cmp(&(other.name(), other.id())));
        Ok(held)
    }

    /// The one of `rows`, which are of this, that is called `name`, as
    /// [`called`] finds it among those of whoever this was read for. A tenant
    /// has a built-in one where it has none of its own.
    pub(crate) fn find<'r, T: Named>(
        &self,
        name: &str,
        rows: &'r BTreeMap<Uuid, T>,
    ) -> Result<Option<&'r T>, AppError> {
        let is_own = |row: &&T| row.tenant_id() == column_of(self.tenant);
        let own = called(name, rows.values().filter(is_own))?;
        let mut built_in = rows.values().filter(|row| !is_own(row));
        Ok(own.or_else(|| built_in.find(|row| row.name() == name)))
    }

    /// Those of `rows`, which are of this, that whoever it was read for sees: a
    /// tenant's own, and the built-in ones but for those whose names its own
    /// have.
    pub(crate) fn seen<'r, T: Named + 'r>(
        &self,
        rows: impl IntoIterator<Item = &'r T, IntoIter: Clone>,
    ) -> impl Iterator<Item = &'r T> {
        let own = column_of(self.tenant);
        let rows = rows.into_iter();
        let is_own = move |row: &&T| row.tenant_id() == own;
        let names: BTreeSet<&str> = rows.clone().filter(is_own).map(Named::name).collect();
        rows.filter(move |row| is_own(row) || !names.contains(row.name()))
    }
}

/// Fails unless `row`, which was asked for of `tenant`, is theirs. Postgres
/// hides the others', as long as nobody changed that.
pub(crate) fn is_of<T: Named>(row: &T, tenant: Option<TenantId>) -> Result<(), AppError> {
    if row.tenant_id() == column_of(tenant) {
        Ok(())
    } else {
        Err(not_asked_for(&T::TABLE, row.id()))
    }
}

/// The row `id` of `rows`, which the list of a row that checked out names. It
/// is an error if it is not there: it may say what somebody may not do.
pub(crate) fn listed<T: OfSignedTable>(rows: &BTreeMap<Uuid, T>, id: Uuid) -> Result<&T, AppError> {
    rows.get(&id).ok_or_else(|| missing(&T::TABLE, id))
}

fn missing(table: &SignedTable, id: Uuid) -> AppError {
    let table = table.name();
    let why = format!("{table} has no row {id}, which is on a list that was signed");
    DoesNotCount::new(why).into()
}

/// `err`, as [`does_not_count`] says it where it is that a row does not, or
/// that the database gave the foundation another one than it asked for.
pub(crate) fn unless_it_counts(err: AppError) -> AppError {
    if let Some(unsigned) = super::unsigned(&err) {
        return does_not_count(unsigned);
    }
    match err.source().and_then(|source| source.downcast_ref()) {
        Some(another @ KeysError::AnotherRow { .. }) => DoesNotCount::new(another.clone()).into(),
        _ => err,
    }
}

/// An internal error that names the row.
pub(crate) fn does_not_count(unsigned: Unsigned) -> AppError {
    DoesNotCount::new(unsigned).into()
}

pub(crate) fn role_name(name: &str) -> Result<RoleName, AppError> {
    RoleName::parse(name).map_err(|_| corrupt(format!("access has the invalid role name {name:?}")))
}

pub(crate) fn policy_name(name: &str) -> Result<PolicyName, AppError> {
    PolicyName::parse(name)
        .map_err(|_| corrupt(format!("access has the invalid policy name {name:?}")))
}

pub(crate) fn group_name(name: &str) -> Result<GroupName, AppError> {
    GroupName::parse(name)
        .map_err(|_| corrupt(format!("access has the invalid group name {name:?}")))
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

/// `names`, each once and in their order.
pub(crate) fn sorted<T: Ord>(names: impl IntoIterator<Item = T>) -> Vec<T> {
    let names: BTreeSet<T> = names.into_iter().collect();
    names.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows are there under these ids. With another way to make them, all
    /// that anybody holds in a tenant would be gone.
    #[test]
    fn the_id_of_a_row_in_a_tenant_never_changes() {
        let [tenant, id, row] = [
            "018f0000-0000-7000-8000-000000000001",
            "018f0000-0000-7000-8000-000000000002",
            "4f12c5cf-fffb-8ffc-a317-ae5547991f22",
        ]
        .map(|id| Uuid::parse_str(id).unwrap());
        assert_eq!(row_in(TenantId::from_uuid(tenant), id), row);
        assert_eq!(row_in(None, id), id, "the deployment's is the id itself");
    }
}
