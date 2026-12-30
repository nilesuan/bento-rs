//! What the tables of the `access` schema hold, as the module wrote it
//! (ADR 0182). Whoever can change the database could otherwise make
//! themselves an admin, so nothing here counts before its signature has been
//! checked.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
};

use access_domain::{
    DoesNotCount, Group, GroupId, GroupName, Policy, PolicyDocument, PolicyId, PolicyName, Role,
    RoleId, RoleName,
};
use kernel::{AppError, Timestamp};
use platform::{
    crypto::{KeysError, ModuleKeys, OfSignedTable, Signed, SignedList, SignedTable, Unsigned},
    database::PgTimestamp,
};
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
    ],
);

pub(crate) const ROLES: SignedTable = SignedTable::new(
    "access.roles",
    &["name", "description", "built_in", "built_in_revision"],
)
.with_lists(&[ROLE_POLICIES]);

/// A group's members are signed with each of them, as one of [`PRINCIPALS`]:
/// a request asks which groups its caller is in, never who else is.
pub(crate) const GROUPS: SignedTable = SignedTable::new("access.groups", &["name", "description"])
    .with_lists(&[GROUP_ROLES, GROUP_POLICIES]);

/// The users and service accounts that were given something.
pub(crate) const PRINCIPALS: SignedTable = SignedTable::new("access.principals", &[])
    .with_lists(&[ROLE_ASSIGNMENTS, GROUP_MEMBERS, PRINCIPAL_POLICIES]);

pub(crate) const ROLE_POLICIES: SignedList =
    SignedList::new("access.role_policies", "role_id", "policy_id");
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
                 p.updated_at, NULL::uuid[] AS \"access.role_policies\", \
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
                 ARRAY(SELECT policy_id FROM access.role_policies WHERE role_id = r.id) \
                     AS \"access.role_policies\", \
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
                 NULL::uuid[] AS \"access.role_policies\", \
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
                 NULL::uuid[] AS \"access.role_policies\", \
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

    fn id(&self) -> Uuid;

    fn name(&self) -> &str;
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
    built_in: bool,
    built_in_revision: Option<i32>,
    // Read once the row has checked out: somebody else may have put a time
    // there that no `Timestamp` holds, and that row alone must fail, not the
    // query that also read others.
    created_at: sqlx::Result<Timestamp>,
    updated_at: sqlx::Result<Timestamp>,
}

impl OfSignedTable for PolicyRow {
    const TABLE: SignedTable = POLICIES;
    /// Which table it is from, and what is null for a row of this one.
    const UNSIGNED: &'static [&'static str] = &[
        "kind",
        ROLE_POLICIES.table(),
        GROUP_ROLES.table(),
        GROUP_POLICIES.table(),
        ROLE_ASSIGNMENTS.table(),
        GROUP_MEMBERS.table(),
        PRINCIPAL_POLICIES.table(),
    ];
}

impl Named for PolicyRow {
    const BY_ID: &'static str = policy_rows!("WHERE p.id = ANY($1)");

    fn id(&self) -> Uuid {
        self.id
    }

    fn name(&self) -> &str {
        &self.name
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
        })
    }
}

impl PolicyRow {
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
    built_in: bool,
    built_in_revision: Option<i32>,
    #[sqlx(rename = "access.role_policies")]
    pub(crate) policies: Vec<Uuid>,
}

impl OfSignedTable for RoleRow {
    const TABLE: SignedTable = ROLES;
    /// Which table it is from, and what is null for a row of this one.
    const UNSIGNED: &'static [&'static str] = &[
        "kind",
        "document",
        "created_at",
        "updated_at",
        GROUP_ROLES.table(),
        GROUP_POLICIES.table(),
        ROLE_ASSIGNMENTS.table(),
        GROUP_MEMBERS.table(),
        PRINCIPAL_POLICIES.table(),
    ];
}

impl Named for RoleRow {
    const BY_ID: &'static str = role_rows!("WHERE r.id = ANY($1)");

    fn id(&self) -> Uuid {
        self.id
    }

    fn name(&self) -> &str {
        &self.name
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
}

#[derive(FromRow)]
pub(crate) struct GroupRow {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    description: String,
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
        ROLE_POLICIES.table(),
        ROLE_ASSIGNMENTS.table(),
        GROUP_MEMBERS.table(),
        PRINCIPAL_POLICIES.table(),
    ];
}

impl Named for GroupRow {
    const BY_ID: &'static str = group_rows!("WHERE g.id = ANY($1)");

    fn id(&self) -> Uuid {
        self.id
    }

    fn name(&self) -> &str {
        &self.name
    }
}

#[derive(FromRow)]
pub(crate) struct PrincipalRow {
    pub(crate) id: Uuid,
    #[sqlx(rename = "access.role_assignments")]
    pub(crate) roles: Vec<Uuid>,
    #[sqlx(rename = "access.group_members")]
    pub(crate) groups: Vec<Uuid>,
    #[sqlx(rename = "access.principal_policies")]
    pub(crate) policies: Vec<Uuid>,
}

impl OfSignedTable for PrincipalRow {
    const TABLE: SignedTable = PRINCIPALS;
    /// Which table it is from, and what is null for a row of this one.
    const UNSIGNED: &'static [&'static str] = &[
        "kind",
        "name",
        "description",
        "document",
        "built_in",
        "built_in_revision",
        "created_at",
        "updated_at",
        ROLE_POLICIES.table(),
        GROUP_ROLES.table(),
        GROUP_POLICIES.table(),
    ];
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

/// What one query read, by id, once every row of it has checked out.
#[derive(Default)]
pub(crate) struct Checked {
    pub(crate) policies: BTreeMap<Uuid, PolicyRow>,
    pub(crate) roles: BTreeMap<Uuid, RoleRow>,
    pub(crate) groups: BTreeMap<Uuid, GroupRow>,
    pub(crate) principals: BTreeMap<Uuid, PrincipalRow>,
}

impl Checked {
    /// What `rows` hold, or an error that names one that does not count.
    pub(crate) async fn read(keys: &ModuleKeys, rows: Vec<AnyRow>) -> Result<Self, AppError> {
        let opener = keys.to_read(rows.iter().map(AnyRow::version)).await?;
        let mut checked = Self::default();
        for row in rows {
            match row {
                AnyRow::Policy(row) => {
                    let policy = opener.signed(row).map_err(unless_it_counts)?;
                    checked.policies.insert(policy.id, policy);
                }
                AnyRow::Role(row) => {
                    let role = opener.signed(row).map_err(unless_it_counts)?;
                    checked.roles.insert(role.id, role);
                }
                AnyRow::Group(row) => {
                    let group = opener.signed(row).map_err(unless_it_counts)?;
                    checked.groups.insert(group.id, group);
                }
                AnyRow::Principal(row) => {
                    let principal = opener.signed(row).map_err(unless_it_counts)?;
                    checked.principals.insert(principal.id, principal);
                }
            }
        }
        Ok(checked)
    }

    /// The same, once it holds no principal but `asked`: with the lists of
    /// another, somebody would hold what that one was given.
    pub(crate) fn of(self, asked: Option<Uuid>) -> Result<Self, AppError> {
        match self.principals.keys().find(|id| Some(**id) != asked) {
            Some(other) => Err(not_asked_for(&PRINCIPALS, *other)),
            None => Ok(self),
        }
    }

    /// What `principal_id` holds; none if it was given nothing.
    pub(crate) fn principal(&self, principal_id: Uuid) -> Option<&PrincipalRow> {
        self.principals.get(&principal_id)
    }

    /// The id of the role called `name`.
    pub(crate) fn role_called(&self, name: &RoleName) -> Option<Uuid> {
        let role = self.roles.values().find(|role| role.name == name.as_str());
        role.map(|role| role.id)
    }

    /// The policy `id`, which is on a list.
    pub(crate) fn take_policy(&mut self, id: Uuid) -> Result<PolicyRow, AppError> {
        let policy = self.policies.remove(&id);
        policy.ok_or_else(|| missing(&POLICIES, id))
    }

    /// The names of the policies with these `ids`, which are on a list.
    fn policy_names(&self, ids: &[Uuid]) -> Result<Vec<PolicyName>, AppError> {
        let name = |id: &Uuid| policy_name(&listed(&self.policies, *id)?.name);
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
