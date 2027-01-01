//! A small world of roles, groups, policies and people, and every change
//! that an admin or a start can make to it.

use access_domain::{
    GrantRepository, Group, GroupId, GroupName, GroupRepository, Policy, PolicyDocument, PolicyId,
    PolicyName, PolicyRepository, PolicySource, Role, RoleId, RoleName, RoleRepository,
};
use access_infrastructure::{PgAccessStore, SIGNED};
use kernel::{Action, Actor, AppError, Change, Clock, SystemClock, Timestamp};
use platform::{config::EncryptionMode, crypto::ModuleKeys, testing::module_keys};
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

/// Has the role `support`, is in the group `staff`, and has a policy of
/// their own.
pub const MALLORY: Uuid = Uuid::from_u128(1);
/// Has the role `admin`.
pub const ADA: Uuid = Uuid::from_u128(2);
/// Has nothing.
pub const BOB: Uuid = Uuid::from_u128(3);
/// Everyone, and whoever has not signed in.
pub const CALLERS: [Option<Uuid>; 4] = [Some(MALLORY), Some(ADA), Some(BOB), None];

/// All that has a name, which SQL here writes as `$admin`: its id.
const NAMES: [&str; 15] = [
    "Everything",
    "NoUploads",
    "Profile",
    "Spare",
    "Unused",
    "Reports",
    "authenticated",
    "admin",
    "support",
    "clerk",
    "staff",
    "night",
    "mallory",
    "ada",
    "bob",
];

/// The tables that hold the world, those that others point to first.
const TABLES: [&str; 11] = [
    "policies",
    "roles",
    "groups",
    "principals",
    "role_policies",
    "role_policies_taken_off",
    "group_roles",
    "group_policies",
    "role_assignments",
    "group_members",
    "principal_policies",
];

pub struct World {
    pub pool: PgPool,
    pub store: PgAccessStore,
    /// What SQL here writes as `$admin`, and its id.
    pub names: Vec<(String, Uuid)>,
}

/// The store of a server whose `APP_ENCRYPTION` is `mode`.
pub async fn store(pool: &PgPool, mode: EncryptionMode) -> PgAccessStore {
    PgAccessStore::new(pool.clone(), keys(pool, mode).await)
}

/// The module's keys, of such a server.
pub async fn keys(pool: &PgPool, mode: EncryptionMode) -> ModuleKeys {
    module_keys(pool, "access", SIGNED, mode).await
}

pub fn change() -> Change {
    Change::new(
        &Actor::system(),
        Action::new("access:Test"),
        "urn:bento::access:test/*",
        SystemClock.now(),
    )
}

pub fn role(name: &str) -> RoleName {
    RoleName::parse(name).expect("a role's name")
}

pub fn group(name: &str) -> GroupName {
    GroupName::parse(name).expect("a group's name")
}

pub fn policy(name: &str) -> PolicyName {
    PolicyName::parse(name).expect("a policy's name")
}

/// The id of what is called `name`: the same each time.
pub fn id(name: &str) -> Uuid {
    match name {
        "mallory" => MALLORY,
        "ada" => ADA,
        "bob" => BOB,
        "Reports" => shipped(name, 1).id().as_uuid(),
        "authenticated" => Role::built_in(RoleName::authenticated(), "", 1)
            .id()
            .as_uuid(),
        _ => {
            let mut bytes = [0; 16];
            bytes[..name.len()].copy_from_slice(name.as_bytes());
            Uuid::from_bytes(bytes)
        }
    }
}

pub fn document(effect: &str, action: &str) -> PolicyDocument {
    PolicyDocument::from_value(&json!({
        "Statement": { "Effect": effect, "Action": action, "Resource": "*" }
    }))
    .expect("a document")
}

fn at() -> Timestamp {
    Timestamp::from_timestamp(1_000_000_000, 0).expect("a time")
}

/// A policy that ships with the code.
pub fn shipped(name: &str, revision: u32) -> Policy {
    let document = document("Allow", "orders:GetOrder");
    Policy::built_in(policy(name), "", document, revision, at()).expect("a policy")
}

/// A policy that an admin wrote.
fn written(name: &str, document: PolicyDocument) -> Policy {
    let id = PolicyId::from_uuid(id(name));
    let (made, changed) = (at(), at());
    Policy::restore(
        id,
        policy(name),
        String::new(),
        document,
        false,
        None,
        made,
        changed,
    )
}

/// The role that an admin made, with another description.
fn described_role(name: &str, description: &str) -> Role {
    let description = description.to_owned();
    let id = RoleId::from_uuid(id(name));
    Role::restore(id, role(name), description, false, None, Vec::new())
}

fn described_group(name: &str, description: &str) -> Group {
    let description = description.to_owned();
    let id = GroupId::from_uuid(id(name));
    Group::restore(id, group(name), description, Vec::new(), Vec::new())
}

impl World {
    /// Makes the world in `pool`'s database, and keeps a copy for
    /// [`put_back`](Self::put_back).
    pub async fn new(pool: PgPool) -> Self {
        // It is made anew thousands of times, and no crash is to be survived.
        let options = (*pool.connect_options())
            .clone()
            .options([("synchronous_commit", "off")]);
        let pool = PgPoolOptions::new().connect_lazy_with(options);
        let store = store(&pool, EncryptionMode::On).await;
        let names = NAMES.map(|name| (name.to_owned(), id(name))).into();
        let world = Self { pool, store, names };
        world.make().await.expect("the world");
        world.keep_a_copy().await;
        world
    }

    /// For [`put_back`](Self::put_back).
    pub async fn keep_a_copy(&self) {
        self.run("CREATE SCHEMA world").await;
        for table in TABLES {
            let copy = format!("CREATE TABLE world.{table} AS TABLE access.{table}");
            self.run(&copy).await;
        }
    }

    async fn make(&self) -> Result<(), AppError> {
        let store = &self.store;
        for (name, effect, action) in [
            ("Everything", "Allow", "*"),
            ("NoUploads", "Deny", "files:UploadFile"),
            ("Profile", "Allow", "users:GetUser"),
            ("Spare", "Allow", "orders:ListOrders"),
            ("Unused", "Allow", "orders:PlaceOrder"),
        ] {
            let made = written(name, document(effect, action));
            PolicyRepository::save(store, &made, &change()).await?;
        }
        PolicyRepository::install(store, &shipped("Reports", 1), &[], &change()).await?;
        let everyone = Role::built_in(RoleName::authenticated(), "Everyone.", 1);
        RoleRepository::install(store, &everyone, &[policy("Profile")], &change()).await?;
        for name in ["admin", "support", "clerk"] {
            RoleRepository::save(store, &described_role(name, ""), &change()).await?;
        }
        for name in ["staff", "night"] {
            GroupRepository::save(store, &described_group(name, ""), &change()).await?;
        }
        let (admin, support, staff) = (role("admin"), role("support"), group("staff"));
        store
            .attach(&admin, &policy("Everything"), &change())
            .await?;
        for name in ["Reports", "Profile"] {
            store.attach(&support, &policy(name), &change()).await?;
        }
        store.assign_role(&staff, &support, &change()).await?;
        for name in ["NoUploads", "Reports"] {
            store
                .attach_policy(&staff, &policy(name), &change())
                .await?;
        }
        store.assign(ADA, &admin, &change()).await?;
        store.assign(MALLORY, &support, &change()).await?;
        store.add_member(&staff, MALLORY, &change()).await?;
        store
            .attach_to(MALLORY, &policy("Reports"), &change())
            .await?;
        Ok(())
    }

    /// Runs `sql`, as somebody would who has a login: one statement or
    /// several, in one transaction. `$admin` is the id of what is called so.
    pub async fn run(&self, sql: &str) {
        let mut full = sql.to_owned();
        for (name, id) in &self.names {
            full = full.replace(&format!("${name}"), &format!("'{id}'"));
        }
        sqlx::raw_sql(AssertSqlSafe(full))
            .execute(&self.pool)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
    }

    /// Makes the world what it was at first, signatures and all.
    pub async fn put_back(&self) {
        let mut sql = String::new();
        for table in TABLES.iter().rev() {
            sql += &format!("DELETE FROM access.{table};");
        }
        for table in TABLES {
            sql += &format!("INSERT INTO access.{table} SELECT * FROM world.{table};");
        }
        self.run(&sql).await;
    }

    /// Every row, whether it counts or not, with its signature.
    pub async fn stored(&self) -> Vec<String> {
        let rows: Vec<String> = TABLES
            .iter()
            .map(|table| format!("SELECT '{table} ' || stored::text FROM access.{table} AS stored"))
            .collect();
        let rows = AssertSqlSafe(format!("{} ORDER BY 1", rows.join(" UNION ALL ")));
        let rows = sqlx::query_scalar(rows).fetch_all(&self.pool).await;
        rows.expect("the rows")
    }

    /// The names of the policies that `caller` has, as each request asks.
    pub async fn policies_for(&self, caller: Option<Uuid>) -> Result<Vec<String>, AppError> {
        let implicit = if caller.is_some() {
            RoleName::authenticated()
        } else {
            RoleName::anonymous()
        };
        let found = self.store.policies_for(caller, &implicit).await?;
        let policies = found.policies.iter();
        Ok(policies
            .map(|policy| format!("{} {}", policy.name(), policy.document().to_value()))
            .collect())
    }

    /// What each of [`CALLERS`] may do, where nobody is refused.
    pub async fn allowed(&self) -> Vec<Vec<String>> {
        let mut allowed = Vec::new();
        for caller in CALLERS {
            allowed.push(self.policies_for(caller).await.expect("it counts"));
        }
        allowed
    }

    /// All that is stored, or an error if a row of it does not count.
    pub async fn all(&self) -> Result<String, AppError> {
        let store = &self.store;
        let (policies, roles, groups) = tokio::try_join!(
            PolicyRepository::list(store),
            RoleRepository::list(store),
            GroupRepository::list(store)
        )?;
        let of_policies: Vec<(&str, &str)> = policies
            .iter()
            .map(|policy| (policy.name().as_str(), policy.description()))
            .collect();
        let mut all = format!("{of_policies:?}\n{roles:?}\n{groups:?}\n");
        for principal in [MALLORY, BOB] {
            let (roles, groups, policies) = tokio::try_join!(
                store.roles_of(principal),
                store.groups_of(principal),
                store.policies_of(principal)
            )?;
            let roles: Vec<&RoleName> = roles.iter().map(Role::name).collect();
            let groups: Vec<&GroupName> = groups.iter().map(Group::name).collect();
            let policies: Vec<&PolicyName> = policies.iter().map(Policy::name).collect();
            all += &format!("{principal}: {roles:?} {groups:?} {policies:?}\n");
        }
        Ok(all)
    }
}

/// A change that an admin, the module that deletes a user, or a start makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Honest {
    Assign(Uuid, &'static str),
    Revoke(Uuid, &'static str),
    AttachTo(Uuid, &'static str),
    DetachFrom(Uuid, &'static str),
    AddMember(&'static str, Uuid),
    RemoveMember(&'static str, Uuid),
    Forget(Uuid),
    Attach(&'static str, &'static str),
    Detach(&'static str, &'static str),
    AssignRole(&'static str, &'static str),
    RevokeRole(&'static str, &'static str),
    AttachPolicy(&'static str, &'static str),
    DetachPolicy(&'static str, &'static str),
    DeleteRole(&'static str),
    DeleteGroup(&'static str),
    DeletePolicy(&'static str),
    WritePolicy(&'static str),
    Retire(&'static str),
    DescribeRole(&'static str),
    DescribeGroup(&'static str),
    Sync(&'static str),
    InstallPolicy(&'static str, &'static [&'static str]),
    InstallRole(&'static str, &'static [&'static str]),
}

/// One of each, and more of what is about several rows.
pub const HONEST: &[Honest] = &[
    Honest::Assign(MALLORY, "clerk"),
    Honest::Assign(BOB, "clerk"),
    Honest::Assign(BOB, "support"),
    Honest::Revoke(MALLORY, "support"),
    Honest::AttachTo(MALLORY, "Spare"),
    Honest::DetachFrom(MALLORY, "Reports"),
    Honest::AddMember("night", MALLORY),
    Honest::AddMember("staff", BOB),
    Honest::RemoveMember("staff", MALLORY),
    Honest::Forget(MALLORY),
    Honest::Attach("support", "Spare"),
    Honest::Attach("authenticated", "Spare"),
    Honest::Detach("support", "Reports"),
    Honest::AssignRole("staff", "clerk"),
    Honest::RevokeRole("staff", "support"),
    Honest::AttachPolicy("staff", "Spare"),
    Honest::DetachPolicy("staff", "Reports"),
    Honest::DeleteRole("support"),
    Honest::DeleteRole("clerk"),
    Honest::DeleteGroup("staff"),
    Honest::DeletePolicy("Spare"),
    Honest::WritePolicy("Profile"),
    Honest::Retire("Reports"),
    Honest::DescribeRole("support"),
    Honest::DescribeGroup("staff"),
    Honest::Sync("Reports"),
    Honest::InstallPolicy("Audit", &["clerk", "support"]),
    Honest::InstallRole("auditor", &["Reports", "Spare"]),
];

impl Honest {
    /// Makes the change. Whether it changed anything.
    pub async fn make(self, store: &PgAccessStore) -> Result<bool, AppError> {
        let change = &change();
        match self {
            Self::Assign(id, name) => store.assign(id, &role(name), change).await,
            Self::Revoke(id, name) => store.revoke(id, &role(name), change).await,
            Self::AttachTo(id, name) => store.attach_to(id, &policy(name), change).await,
            Self::DetachFrom(id, name) => store.detach_from(id, &policy(name), change).await,
            Self::AddMember(name, id) => store.add_member(&group(name), id, change).await,
            Self::RemoveMember(name, id) => store.remove_member(&group(name), id, change).await,
            Self::Forget(id) => store.forget(id, change).await,
            Self::Attach(to, name) => store.attach(&role(to), &policy(name), change).await,
            Self::Detach(from, name) => store.detach(&role(from), &policy(name), change).await,
            Self::AssignRole(to, name) => store.assign_role(&group(to), &role(name), change).await,
            Self::RevokeRole(from, name) => {
                store.revoke_role(&group(from), &role(name), change).await
            }
            Self::AttachPolicy(to, name) => {
                let (group, policy) = (group(to), policy(name));
                store.attach_policy(&group, &policy, change).await
            }
            Self::DetachPolicy(from, name) => {
                let (group, policy) = (group(from), policy(name));
                store.detach_policy(&group, &policy, change).await
            }
            Self::DeleteRole(name) => RoleRepository::delete(store, &role(name), change).await,
            Self::DeleteGroup(name) => GroupRepository::delete(store, &group(name), change).await,
            Self::DeletePolicy(name) => {
                PolicyRepository::delete(store, &policy(name), change).await
            }
            Self::WritePolicy(name) => {
                let another = written(name, document("Allow", "users:ListUsers"));
                let saved = PolicyRepository::save(store, &another, change).await;
                saved.map(|()| true)
            }
            Self::Retire(name) => store.retire(&policy(name), 1, change).await,
            Self::DescribeRole(name) => {
                let described = described_role(name, "Another.");
                let saved = RoleRepository::save(store, &described, change).await;
                saved.map(|()| true)
            }
            Self::DescribeGroup(name) => {
                let described = described_group(name, "Another.");
                let saved = GroupRepository::save(store, &described, change).await;
                saved.map(|()| true)
            }
            Self::Sync(name) => {
                let another = document("Allow", "orders:ListOrders");
                let another = Policy::built_in(policy(name), "", another, 1, at());
                let another = another.expect("a policy");
                let synced = PolicyRepository::sync(store, &another, change).await;
                synced.map(|()| true)
            }
            Self::InstallPolicy(name, roles) => {
                let roles: Vec<RoleName> = roles.iter().map(|name| role(name)).collect();
                let shipped = shipped(name, 1);
                let installed = PolicyRepository::install(store, &shipped, &roles, change).await;
                installed.map(|()| true)
            }
            Self::InstallRole(name, policies) => {
                let shipped = Role::built_in(role(name), "", 1);
                let policies: Vec<PolicyName> = policies.iter().map(|name| policy(name)).collect();
                let installed = RoleRepository::install(store, &shipped, &policies, change).await;
                installed.map(|()| true)
            }
        }
    }
}
