//! Signatures in a deployment with tenants (ADR 0221, ADR 0223). Whoever can
//! change the database, and has nothing else, gets nothing in a tenant: not
//! from what it has, from what another has, or from what ships with the code.
//! `clear-grants` puts right what they changed, in that tenant alone.

use std::sync::Arc;

use access_domain::{
    BrokenHolder, Catalog, DoesNotCount, Emptied, EmptyHolder, GrantKind, GrantRepository, Group,
    GroupId, GroupRepository, HolderId, Layers, Policy, PolicyId, PolicyRepository, PolicySource,
    Role, RoleId, RoleName, RoleRepository, Shipped, StoredGrants, authorization::BUILT_IN_ROLES,
};
use access_infrastructure::{PgAccessStore, TABLES};
use kernel::{AppError, BuiltInPolicy, ModuleAccess, PageRequest, TenantId};
use platform::{config::EncryptionMode, tenants::working_for, testing::with_tenants};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::world::{ADA, BOB, Honest, MALLORY, World, change, document, group, keys, policy, role};

/// Ada is the boss there, and an admin. Mallory is a clerk, and on the staff,
/// who have the role `support`.
const ACME: Uuid = Uuid::from_u128(0xACE);
/// Mallory is the boss there, and an admin. Ada is a clerk, and on the staff.
const GLOBEX: Uuid = Uuid::from_u128(0xB0B);

const EVERYONE: [Uuid; 3] = [MALLORY, ADA, BOB];

const READER: BuiltInPolicy = BuiltInPolicy {
    name: "ReportsReader",
    description: "Reads reports.",
    document: r#"{ "Statement": { "Effect": "Allow", "Action": "*", "Resource": "*" } }"#,
    attach_to: &["support"],
};

const REPORTS: ModuleAccess = ModuleAccess {
    module: "reports",
    actions: &[],
    resource_types: &[],
    condition_keys: &[],
    policies: &[
        READER,
        BuiltInPolicy {
            name: "ReportsShared",
            attach_to: &["authenticated"],
            ..READER
        },
    ],
    revision: 1,
    retired_policies: &[],
};

fn tenant(id: Uuid) -> TenantId {
    TenantId::from_uuid(id).expect("not the deployment")
}

/// The id of the row that says what somebody holds in a tenant, or what its
/// admin made of a built-in role, as whoever reads the code works it out.
fn row_in(tenant: Uuid, id: Uuid) -> Uuid {
    let mut hash = Sha256::new();
    hash.update(b"access/in-tenant/v1\0");
    hash.update(tenant.as_bytes());
    hash.update(id.as_bytes());
    let bytes = *hash.finalize().first_chunk().expect("32 bytes");
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

/// Two tenants of one deployment, each with the same names for what is its own.
async fn two_tenants(pool: PgPool) -> World {
    let catalog = Catalog::new([REPORTS]).expect("a catalog");
    let shipped = Arc::new(Shipped::new(&catalog).expect("what it ships"));
    let db = with_tenants(&pool, TABLES).await;
    let keys = keys(&pool, EncryptionMode::On).await;
    let store = PgAccessStore::new(db, keys).with_tenants(shipped);
    working_for(None, start(&store)).await.expect("a start");
    for (whose, boss, clerk) in [(ACME, ADA, MALLORY), (GLOBEX, MALLORY, ADA)] {
        let made = make(&store, boss, clerk);
        working_for(tenant(whose), made).await.expect("a tenant");
    }
    let names = names(&pool).await;
    let world = World { pool, store, names };
    world.keep_a_copy().await;
    world
}

/// Installs what ships, for the deployment.
async fn start(store: &PgAccessStore) -> Result<(), AppError> {
    for built_in in BUILT_IN_ROLES {
        let built_in = Role::built_in(role(built_in.name), "", 1);
        RoleRepository::install(store, &built_in, &[], &change()).await?;
    }
    for ships in REPORTS.policies {
        let document = ships.document.parse().expect("JSON");
        let document = access_domain::PolicyDocument::from_value(&document)?;
        let made = Policy::built_in(policy(ships.name), "", document, 1, change().at)?;
        let roles: Vec<RoleName> = ships.attach_to.iter().map(|name| role(name)).collect();
        PolicyRepository::install(store, &made, &roles, &change()).await?;
    }
    Ok(())
}

/// Makes a tenant's own roles, groups and policies, and what its admin made of
/// two built-in roles.
async fn make(store: &PgAccessStore, boss: Uuid, clerk: Uuid) -> Result<(), AppError> {
    for (name, effect, action) in [
        ("Everything", "Allow", "*"),
        ("NoUploads", "Deny", "files:UploadFile"),
    ] {
        let made = Policy::create(policy(name), "", document(effect, action), change().at)?;
        PolicyRepository::save(store, &made, &change()).await?;
    }
    for name in ["boss", "clerk"] {
        RoleRepository::save(store, &Role::create(role(name), "")?, &change()).await?;
    }
    GroupRepository::save(store, &Group::create(group("staff"), "")?, &change()).await?;
    let (everything, no_uploads) = (policy("Everything"), policy("NoUploads"));
    let (support, everyone, staff) = (role("support"), RoleName::authenticated(), group("staff"));
    store.attach(&role("boss"), &everything, &change()).await?;
    store.attach(&role("clerk"), &no_uploads, &change()).await?;
    for (name, off) in [(&support, "ReportsReader"), (&everyone, "ReportsShared")] {
        store.detach(name, &policy(off), &change()).await?;
    }
    store.attach(&support, &no_uploads, &change()).await?;
    store.assign_role(&staff, &support, &change()).await?;
    store.attach_policy(&staff, &no_uploads, &change()).await?;
    for name in ["boss", "admin"] {
        store.assign(boss, &role(name), &change()).await?;
    }
    store.assign(clerk, &role("clerk"), &change()).await?;
    store.add_member(&staff, clerk, &change()).await?;
    store.attach_to(clerk, &no_uploads, &change()).await?;
    Ok(())
}

/// What SQL writes as `$acme_boss`, `$globex_support` or `$acme_mallory`: the
/// id of a tenant's row. Those of built-in roles that nobody changed there, and
/// of somebody who holds nothing, are names too.
async fn names(pool: &PgPool) -> Vec<(String, Uuid)> {
    let mut names = vec![("bob".to_owned(), BOB), ("ada".to_owned(), ADA)];
    for (called, whose) in [("acme", ACME), ("globex", GLOBEX)] {
        let rows: Vec<(String, Uuid)> = sqlx::query_as(
            "SELECT name, id FROM access.policies WHERE tenant_id = $1
             UNION ALL SELECT name, id FROM access.groups WHERE tenant_id = $1
             UNION ALL SELECT name, id FROM access.roles WHERE tenant_id = $1 AND NOT built_in",
        )
        .bind(whose)
        .fetch_all(pool)
        .await
        .expect("the tenant's own");
        names.extend(
            rows.into_iter()
                .map(|(name, id)| (format!("{called}_{name}"), id)),
        );
        for name in ["admin", "support", "authenticated"] {
            let id = Role::built_in(role(name), "", 1).id().as_uuid();
            names.push((format!("{called}_{name}"), row_in(whose, id)));
        }
        for (name, who) in [("mallory", MALLORY), ("ada", ADA), ("bob", BOB)] {
            names.push((format!("{called}_{name}"), row_in(whose, who)));
        }
        names.push((called.to_owned(), whose));
    }
    // So that no name is taken for the beginning of another.
    names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    names
}

/// The names of the roles, and of the policies with what they say.
fn named(layers: &Layers) -> Vec<String> {
    let of = |layer: &access_domain::CallerPolicies| {
        let roles = layer.roles.iter().map(ToString::to_string);
        let policies = layer.policies.iter();
        let policies =
            policies.map(|policy| format!("{} {}", policy.name(), policy.document().to_value()));
        roles.chain(policies).collect::<Vec<_>>().join(", ")
    };
    vec![of(&layers.deployments), of(&layers.tenants)]
}

type Found = Result<Vec<String>, AppError>;

impl World {
    /// What everybody holds in a tenant, or that they are refused.
    async fn all_in(&self, whose: Uuid) -> Vec<Found> {
        let (mut all, everyone) = (Vec::new(), RoleName::authenticated());
        for who in EVERYONE {
            let held = self.store.policies_in(tenant(whose), who, &everyone);
            all.push(held.await.map(|layers| named(&layers)));
        }
        all
    }

    /// The same, where nobody is refused.
    async fn right_in(&self, whose: Uuid) -> Vec<Vec<String>> {
        let all = self.all_in(whose).await.into_iter();
        all.map(|found| found.expect("each row counts")).collect()
    }

    /// The id that SQL here writes as `$name`.
    fn the(&self, name: &str) -> Uuid {
        let named = self.names.iter().find(|(called, _)| called == name);
        named.unwrap_or_else(|| panic!("{name}")).1
    }

    /// How many changes are recorded, in each tenant and outside of them.
    async fn records_of(&self, whose: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM access.changes WHERE tenant_id = $1")
            .bind(whose)
            .fetch_one(&self.pool)
            .await
            .expect("the records")
    }
}

/// One thing that somebody does with SQL, to have more in `ACME`.
struct Way {
    sql: &'static str,
    /// What the error says: the table of a row, and the name of its id here.
    names: (&'static str, &'static str),
    /// Whose requests there are refused, until somebody puts it right.
    refused: &'static [Uuid],
}

macro_rules! ways {
    ($($sql:literal => $table:literal $name:literal, $refused:expr;)*) => {
        &[$(Way { sql: $sql, names: (concat!("access.", $table), $name), refused: $refused }),*]
    };
}

const WAYS: &[Way] = ways! {
    // They take the role of the boss,
    "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at, tenant_id)
     VALUES ($acme_mallory, $acme_boss, now(), $acme)"
        => "principals" "acme_mallory", &[MALLORY];
    "INSERT INTO access.principals (id, tenant_id, principal_id) VALUES ($acme_bob, $acme, $bob);
     INSERT INTO access.role_assignments (principal_id, role_id, assigned_at, tenant_id)
     VALUES ($acme_bob, $acme_boss, now(), $acme)"
        => "principals" "acme_bob", &[BOB];
    // with what they hold elsewhere, signature and all,
    "DELETE FROM access.role_assignments WHERE principal_id = $acme_mallory;
     DELETE FROM access.group_members WHERE principal_id = $acme_mallory;
     DELETE FROM access.principal_policies WHERE principal_id = $acme_mallory;
     INSERT INTO access.role_assignments (principal_id, role_id, assigned_at, tenant_id)
     SELECT $acme_mallory, role_id, assigned_at, $acme FROM access.role_assignments
     WHERE principal_id = $globex_mallory;
     UPDATE access.principals AS mine
     SET key_version = theirs.key_version, signature = theirs.signature
     FROM access.principals AS theirs
     WHERE mine.id = $acme_mallory AND theirs.id = $globex_mallory"
        => "principals" "acme_mallory", &[MALLORY];
    // or with what the boss does,
    "INSERT INTO access.principals (id, tenant_id, principal_id, key_version, signature)
     SELECT $acme_bob, $acme, $bob, key_version, signature FROM access.principals
     WHERE id = $acme_ada;
     INSERT INTO access.role_assignments (principal_id, role_id, assigned_at, tenant_id)
     SELECT $acme_bob, role_id, assigned_at, $acme FROM access.role_assignments
     WHERE principal_id = $acme_ada"
        => "principals" "acme_bob", &[BOB];
    // give more to what they have,
    "INSERT INTO access.role_policies (role_id, policy_id, attached_at, tenant_id)
     VALUES ($acme_clerk, $acme_Everything, now(), $acme)"
        => "roles" "acme_clerk", &[MALLORY];
    "INSERT INTO access.group_policies (group_id, policy_id, attached_at, tenant_id)
     VALUES ($acme_staff, $acme_Everything, now(), $acme)"
        => "groups" "acme_staff", &[MALLORY];
    "INSERT INTO access.group_roles (group_id, role_id, assigned_at, tenant_id)
     VALUES ($acme_staff, $acme_boss, now(), $acme)"
        => "groups" "acme_staff", &[MALLORY];
    "INSERT INTO access.principal_policies (principal_id, policy_id, attached_at, tenant_id)
     VALUES ($acme_mallory, $acme_Everything, now(), $acme)"
        => "principals" "acme_mallory", &[MALLORY];
    // or to what ships, whether its admin changed it or not,
    "INSERT INTO access.role_policies (role_id, policy_id, attached_at, tenant_id)
     VALUES ($acme_support, $acme_Everything, now(), $acme)"
        => "roles" "acme_support", &[MALLORY];
    "INSERT INTO access.role_policies (role_id, policy_id, attached_at, tenant_id)
     VALUES ($acme_authenticated, $acme_Everything, now(), $acme)"
        => "roles" "acme_authenticated", &EVERYONE;
    "INSERT INTO access.roles (id, name, description, built_in, tenant_id)
     VALUES ($acme_admin, 'admin', '', true, $acme);
     INSERT INTO access.role_policies (role_id, policy_id, attached_at, tenant_id)
     VALUES ($acme_admin, $acme_Everything, now(), $acme)"
        => "roles" "acme_admin", &[ADA];
    "UPDATE access.roles SET built_in = false, name = 'ours' WHERE id = $acme_support"
        => "roles" "acme_support", &[MALLORY];
    // put back what its admin took off,
    "DELETE FROM access.role_policies_taken_off WHERE role_id = $acme_support"
        => "roles" "acme_support", &[MALLORY];
    "DELETE FROM access.role_policies_taken_off WHERE role_id = $acme_authenticated"
        => "roles" "acme_authenticated", &EVERYONE;
    "UPDATE access.role_policies_taken_off SET tenant_id = $globex WHERE role_id = $acme_support"
        => "roles" "acme_support", &[MALLORY];
    // or write that something was, which takes a denial away as it does here,
    "INSERT INTO access.role_policies_taken_off (role_id, policy_id, taken_off_at, tenant_id)
     VALUES ($acme_clerk, $acme_NoUploads, now(), $acme)"
        => "roles" "acme_clerk", &[MALLORY];
    // rewrite what denies them something,
    r#"UPDATE access.policies
       SET document = '{"Statement":{"Effect":"Allow","Action":"*","Resource":"*"}}'
       WHERE id = $acme_NoUploads"#
        => "policies" "acme_NoUploads", &[MALLORY];
    // or move it to another tenant, where Postgres hides it from this one.
    "UPDATE access.policies SET tenant_id = $globex, name = 'Moved' WHERE id = $acme_NoUploads"
        => "policies" "acme_NoUploads", &[MALLORY];
    "UPDATE access.roles SET tenant_id = $globex, name = 'moved' WHERE id = $acme_clerk"
        => "roles" "acme_clerk", &[MALLORY];
    "UPDATE access.groups SET tenant_id = $globex, name = 'moved' WHERE id = $acme_staff"
        => "groups" "acme_staff", &[MALLORY];
    "UPDATE access.role_policies SET tenant_id = $globex WHERE role_id = $acme_clerk"
        => "roles" "acme_clerk", &[MALLORY];
    "UPDATE access.group_policies SET tenant_id = $globex WHERE group_id = $acme_staff"
        => "groups" "acme_staff", &[MALLORY];
    "UPDATE access.group_members SET tenant_id = $globex WHERE principal_id = $acme_mallory"
        => "principals" "acme_mallory", &[MALLORY];
    "UPDATE access.principals SET tenant_id = $globex WHERE id = $acme_mallory"
        => "principals" "acme_mallory", &[MALLORY];
};

/// What the admin of a tenant does, one of each.
const HONEST: &[Honest] = &[
    Honest::Assign(MALLORY, "support"),
    Honest::Assign(BOB, "clerk"),
    Honest::Revoke(MALLORY, "clerk"),
    Honest::AttachTo(MALLORY, "ReportsReader"),
    Honest::DetachFrom(MALLORY, "NoUploads"),
    Honest::AddMember("staff", BOB),
    Honest::RemoveMember("staff", MALLORY),
    Honest::Forget(MALLORY),
    Honest::Attach("support", "ReportsReader"),
    Honest::Attach("support", "ReportsShared"),
    Honest::Attach("authenticated", "ReportsShared"),
    Honest::Attach("admin", "NoUploads"),
    Honest::Detach("support", "NoUploads"),
    Honest::Detach("clerk", "NoUploads"),
    Honest::AssignRole("staff", "clerk"),
    Honest::RevokeRole("staff", "support"),
    Honest::AttachPolicy("staff", "ReportsReader"),
    Honest::DetachPolicy("staff", "NoUploads"),
    Honest::DeleteRole("clerk"),
    Honest::DeleteGroup("staff"),
];

/// The tests that need Postgres, by the name that CI selects them by.
mod postgres {
    use super::*;

    /// Each request in that tenant which a changed row is about is refused, and
    /// the log names the row. Everybody else's goes on, and every request in
    /// the other tenant.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_somebody_else_changed_in_a_tenant_does_not_count(pool: PgPool) {
        let world = two_tenants(pool).await;
        let before = world.right_in(ACME).await;
        let others = world.right_in(GLOBEX).await;
        for way in WAYS {
            world.put_back().await;
            world.run(way.sql).await;
            let found = world.all_in(ACME).await;
            for ((who, found), before) in EVERYONE.iter().zip(found).zip(&before) {
                let refused = way.refused.contains(who);
                match found {
                    Ok(found) => {
                        assert!(!refused, "{who} is refused after {}: {found:?}", way.sql);
                        assert_eq!(&found, before, "{who} after {}", way.sql);
                    }
                    Err(err) => {
                        assert!(refused, "{who} after {}: {err:?}", way.sql);
                        assert!(DoesNotCount::caused(&err), "{err:?}");
                        let (log, (table, name)) = (format!("{err:?}"), way.names);
                        let id = world.the(name).to_string();
                        assert!(
                            log.contains(table) && log.contains(&id),
                            "{}: {name} is {id}: {log}",
                            way.sql
                        );
                    }
                }
            }
            assert_eq!(world.right_in(GLOBEX).await, others, "{}", way.sql);
        }
        world.put_back().await;
        assert_eq!(world.right_in(ACME).await, before);
    }

    /// Whatever its admin does next does not sign what somebody else put
    /// there: whoever is there is refused, or has what the change alone gives.
    async fn no_honest_change_signs(pool: PgPool, ways: &[Way]) {
        let world = two_tenants(pool).await;
        let before = world.right_in(ACME).await;
        let mut after = Vec::new();
        for &honest in HONEST {
            world.put_back().await;
            let made = working_for(tenant(ACME), honest.make(&world.store)).await;
            assert!(made.expect("an honest change"), "{honest:?}");
            after.push((honest, world.right_in(ACME).await));
        }
        for way in ways {
            for (honest, after) in &after {
                world.put_back().await;
                world.run(way.sql).await;
                let made = working_for(tenant(ACME), honest.make(&world.store)).await;
                let forgotten = matches!(honest, Honest::Forget(_)) && made.is_ok();
                let expected = if forgotten || made.unwrap_or(false) {
                    after
                } else {
                    &before
                };
                let found = world.all_in(ACME).await;
                for ((who, found), expected) in EVERYONE.iter().zip(found).zip(expected) {
                    match found {
                        Ok(found) => {
                            assert_eq!(&found, expected, "{who} after {} and {honest:?}", way.sql)
                        }
                        Err(err) => assert!(DoesNotCount::caused(&err), "{err:?}"),
                    }
                }
            }
        }
    }

    // In two halves, which run beside each other.

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_change_in_a_tenant_signs_what_somebody_else_gave(pool: PgPool) {
        no_honest_change_signs(pool, &WAYS[..WAYS.len() / 2]).await;
    }

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_change_in_a_tenant_signs_what_somebody_else_moved(pool: PgPool) {
        no_honest_change_signs(pool, &WAYS[WAYS.len() / 2..]).await;
    }

    /// What a tenant made is its own: moved to another, it counts there no more
    /// than it does here.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_is_moved_to_another_tenant_does_not_count_there(pool: PgPool) {
        let world = two_tenants(pool).await;
        // A list goes along with its role, and then fits.
        for (sql, name) in [
            (
                "UPDATE access.policies SET tenant_id = $globex, name = 'Moved'
                 WHERE id = $acme_Everything",
                "acme_Everything",
            ),
            (
                "UPDATE access.policies SET tenant_id = $globex, name = 'Moved'
                 WHERE id = $acme_Everything;
                 UPDATE access.roles SET tenant_id = $globex WHERE id = $acme_boss;
                 UPDATE access.role_policies SET tenant_id = $globex WHERE role_id = $acme_boss",
                "acme_boss",
            ),
            (
                "UPDATE access.groups SET tenant_id = $globex WHERE id = $acme_staff",
                "acme_staff",
            ),
        ] {
            world.put_back().await;
            // Whoever does this takes away first what has the name.
            world
                .run(
                    "DROP INDEX IF EXISTS access.roles_tenant_name_key,
                         access.groups_tenant_name_key, access.policies_tenant_name_key",
                )
                .await;
            world.run(sql).await;
            let stored = working_for(tenant(GLOBEX), world.store.all()).await;
            let stored = stored.expect("what is stored");
            let (roles, groups) = (stored.roles.iter(), stored.groups.iter());
            let rows = roles.chain(groups).map(|row| (row.id, &row.standing));
            let policies = stored.policies.iter().map(|row| (row.id, &row.standing));
            let id = world.the(name);
            let moved = rows.chain(policies).find(|(found, _)| *found == id);
            let (_, standing) = moved.expect("it is shown");
            let why = format!("{standing:?}");
            assert!(why.starts_with("DoesNotCount"), "{name}: {why}");
        }
    }

    /// Who somebody is in a tenant is not signed, as the id of their row comes
    /// from it. What does not fit is never said to be anybody's.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn whose_a_row_is_has_to_fit_its_id(pool: PgPool) {
        let world = two_tenants(pool).await;
        let before = world.right_in(ACME).await;
        let staff = group("staff");
        let members = async || {
            let members = world.store.members(&staff, PageRequest::default());
            working_for(tenant(ACME), members).await
        };
        let holders = async || {
            let clerk = [world.the("acme_clerk")];
            let holders = world.store.holders(&clerk, &[], &[]);
            let holders = working_for(tenant(ACME), holders).await;
            let [holder] = &holders.expect("the holders")[..] else {
                panic!("one clerk");
            };
            holder.id
        };
        let listed = members().await.expect("the members").into_items();
        assert_eq!(listed[0].principal_id, MALLORY);
        assert_eq!(holders().await, MALLORY);

        for says in ["$ada", "$acme_mallory", "NULL"] {
            let sql = "UPDATE access.principals SET principal_id = {} WHERE id = $acme_mallory";
            world.run(&sql.replace("{}", says)).await;
            let refused = members().await.expect_err("whose is it?");
            assert!(DoesNotCount::caused(&refused), "{says}: {refused:?}");
            assert_eq!(holders().await, world.the("acme_mallory"), "{says}");
            assert_eq!(world.right_in(ACME).await, before, "{says}");
        }
    }

    /// What is still open (KI-90): without a row, a built-in role is in a
    /// tenant as it ships. So whoever deletes all that its admin made of one
    /// has it there as if the admin had never changed it.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn deleting_all_that_a_tenant_made_of_a_built_in_role_goes_unnoticed(pool: PgPool) {
        let world = two_tenants(pool).await;
        let shared = |found: &[String]| found[1].contains("ReportsShared");
        let before = world.right_in(ACME).await;
        assert!(!before.iter().any(|found| shared(found)));

        // What its admin attached and took off goes along.
        world
            .run("DELETE FROM access.roles WHERE id = $acme_authenticated")
            .await;

        assert!(world.right_in(ACME).await.iter().all(|found| shared(found)));
        let others = world.right_in(GLOBEX).await;
        assert!(!others.iter().any(|found| shared(found)));
    }

    /// An id that another tenant has is no way to what has it.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_tenant_writes_to_the_row_of_another(pool: PgPool) {
        let world = two_tenants(pool).await;
        let before = world.stored().await;
        let (store, at) = (&world.store, change().at);
        let [boss, staff, everything] =
            ["acme_boss", "acme_staff", "acme_Everything"].map(|name| world.the(name));
        for whom in [Some(tenant(GLOBEX)), None] {
            for name in ["boss", "taken"] {
                let boss = RoleId::from_uuid(boss);
                let boss = Role::restore(boss, role(name), "Mine.".into(), false, None, vec![]);
                let staff = GroupId::from_uuid(staff);
                let staff = Group::restore(staff, group(name), "Mine.".into(), vec![], vec![]);
                let everything = Policy::restore(
                    PolicyId::from_uuid(everything),
                    policy(name),
                    "Mine.".to_owned(),
                    document("Deny", "*"),
                    false,
                    None,
                    at,
                    at,
                );
                working_for(whom, async {
                    for (what, saved) in [
                        ("role", RoleRepository::save(store, &boss, &change()).await),
                        (
                            "group",
                            GroupRepository::save(store, &staff, &change()).await,
                        ),
                        (
                            "policy",
                            PolicyRepository::save(store, &everything, &change()).await,
                        ),
                    ] {
                        let refused = saved.expect_err(what);
                        assert_eq!(
                            refused.code(),
                            "access.changed_concurrently",
                            "{what} {name} of {whom:?}"
                        );
                    }
                })
                .await;
            }
        }
        assert_eq!(world.stored().await, before);
    }

    /// What `clear-grants` does to the row `id` of a holder: it finds whose it
    /// is, and works for that tenant.
    async fn clear(
        world: &World,
        holder: HolderId,
    ) -> Result<(Option<TenantId>, EmptyHolder, Emptied), AppError> {
        let store = &world.store;
        let whose = store.tenant_of(holder).await?;
        working_for(whose, async {
            let empty = store.find_broken(holder).await?.emptied()?;
            let emptied = store.clear(&empty, &change()).await?;
            Ok((whose, empty, emptied))
        })
        .await
    }

    /// The names of what was taken away.
    fn taken(emptied: &Emptied) -> Vec<(GrantKind, &str)> {
        let taken = emptied.taken_away.iter();
        taken
            .map(|taken| (taken.kind, taken.name.as_str()))
            .collect()
    }

    /// Mallory holds more in a tenant than anybody gave them. Emptied, they
    /// hold nothing of that tenant's, and as much as before in every other.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_somebody_holds_in_one_tenant_is_cleared_there(pool: PgPool) {
        use GrantKind::{Group, Policy, Role};
        let world = two_tenants(pool).await;
        let others = world.right_in(GLOBEX).await;
        let row = world.the("acme_mallory");
        let (acme, holder) = (Some(tenant(ACME)), HolderId::Principal(row));
        let more = "INSERT INTO access.role_assignments
                        (principal_id, role_id, assigned_at, tenant_id)
                    VALUES ($acme_mallory, $acme_boss, now(), $acme)";
        let all = [
            (Role, "boss"),
            (Role, "clerk"),
            (Group, "staff"),
            (Policy, "NoUploads"),
        ];
        // Whether their row is there, and says who they are.
        for (sql, who) in [
            ("", Some(MALLORY)),
            (
                "UPDATE access.principals SET principal_id = NULL WHERE id = $acme_mallory",
                None,
            ),
            (
                "UPDATE access.principals SET principal_id = $ada WHERE id = $acme_mallory",
                None,
            ),
            (
                "DELETE FROM access.principals WHERE id = $acme_mallory",
                None,
            ),
        ] {
            world.put_back().await;
            world.run(more).await;
            world.run(sql).await;
            let records = world.records_of(ACME).await;

            let cleared = clear(&world, holder).await;

            let (whose, empty, emptied) = cleared.expect("it does not count");
            assert_eq!(whose, acme, "{sql}");
            let EmptyHolder::Principal { row: of, who: told } = empty else {
                panic!("somebody: {empty:?}");
            };
            assert_eq!((of, told), (row, who), "{sql}");
            assert_eq!(taken(&emptied), all, "{sql}");
            assert_eq!(world.records_of(ACME).await, records + 1, "{sql}");
            let found = world.right_in(ACME).await;
            assert_eq!(found[0], found[2], "as Bob, who holds nothing");
            assert_eq!(world.right_in(GLOBEX).await, others, "{sql}");
            let again = clear(&world, holder).await.expect_err("it counts now");
            assert_eq!(again.code(), "access.row_counts", "{sql}");
        }
    }

    /// The same for what has a name there. A built-in role that is emptied has
    /// no policy in that tenant, of those that ship with it either, until an
    /// admin, or an operator, attaches one again.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_role_or_a_group_of_a_tenants_is_cleared_there(pool: PgPool) {
        use GrantKind::{Policy, Role};
        let world = two_tenants(pool).await;
        let others = world.right_in(GLOBEX).await;
        let acme = tenant(ACME);
        let built_in = |name| {
            let id = access_domain::Role::built_in(role(name), "", 1).id();
            HolderId::Role(id)
        };
        let rows = |name| HolderId::Role(RoleId::from_uuid(world.the(name)));
        for (holder, sql, name, all, held_by) in [
            (
                rows("acme_clerk"),
                "INSERT INTO access.role_policies (role_id, policy_id, attached_at, tenant_id)
                 VALUES ($acme_clerk, $acme_Everything, now(), $acme)",
                "clerk",
                &[(Policy, "Everything"), (Policy, "NoUploads")][..],
                1,
            ),
            (
                HolderId::Group(GroupId::from_uuid(world.the("acme_staff"))),
                "DELETE FROM access.group_policies WHERE group_id = $acme_staff",
                "staff",
                &[(Role, "support")],
                1,
            ),
            // By the id that the log gives, of the tenant's row,
            (
                rows("acme_support"),
                "DELETE FROM access.role_policies_taken_off WHERE role_id = $acme_support;
                 INSERT INTO access.role_policies (role_id, policy_id, attached_at, tenant_id)
                 SELECT $acme_support, id, now(), $acme FROM access.policies
                 WHERE name = 'ReportsShared'",
                "support",
                &[(Policy, "NoUploads"), (Policy, "ReportsShared")],
                1,
            ),
            // also of one that only somebody else ever wrote.
            (
                rows("acme_admin"),
                "INSERT INTO access.roles (id, name, description, built_in, tenant_id)
                 VALUES ($acme_admin, 'admin', 'Mine.', true, $acme);
                 INSERT INTO access.role_policies (role_id, policy_id, attached_at, tenant_id)
                 VALUES ($acme_admin, $acme_Everything, now(), $acme)",
                "admin",
                &[(Policy, "Everything")],
                1,
            ),
        ] {
            world.put_back().await;
            world.run(sql).await;
            let records = world.records_of(ACME).await;

            let cleared = clear(&world, holder).await;

            let (whose, empty, emptied) = cleared.expect("it does not count");
            assert_eq!(whose, Some(acme), "{name}");
            let called = match &empty {
                EmptyHolder::Role(role) => role.name().as_str(),
                EmptyHolder::Group(group) => group.name().as_str(),
                EmptyHolder::Principal { .. } => panic!("{empty:?}"),
            };
            assert_eq!(called, name);
            assert_eq!(taken(&emptied), all, "{name}");
            assert_eq!(emptied.held_by, held_by, "{name}");
            assert_eq!(world.records_of(ACME).await, records + 1, "{name}");
            working_for(acme, async {
                let left = match holder {
                    HolderId::Group(_) => {
                        let found = GroupRepository::find(&world.store, &group(name)).await;
                        let found = found.expect("it counts").expect("it is there");
                        assert_eq!(found.roles(), [], "{name}");
                        found.policies().to_vec()
                    }
                    _ => {
                        let found = RoleRepository::find(&world.store, &role(name)).await;
                        let found = found.expect("it counts").expect("it is there");
                        found.policies().to_vec()
                    }
                };
                assert_eq!(left, [], "{name}");
            })
            .await;
            assert_eq!(world.right_in(GLOBEX).await, others, "{name}");
            let again = clear(&world, holder).await.expect_err("it counts now");
            assert_eq!(again.code(), "access.row_counts", "{name}");
        }

        // As it is left: nothing ships with it here any more, and what ships
        // is attached again as anything else is.
        working_for(acme, async {
            let (admin, reader) = (role("support"), policy("ReportsReader"));
            world.put_back().await;
            world
                .run("UPDATE access.roles SET description = 'Mine.' WHERE id = $acme_support")
                .await;
            let broken = world.store.find_broken(built_in("support")).await;
            let broken = broken.expect("found by the id of the role as well");
            let BrokenHolder::Role { id, .. } = &broken else {
                panic!("{broken:?}");
            };
            assert_eq!(HolderId::Role(*id), built_in("support"));
            let empty = broken.emptied().expect("a name");
            let emptied = world.store.clear(&empty, &change()).await;
            assert_eq!(taken(&emptied.expect("clear")), [(Policy, "NoUploads")]);
            let attached = world.store.attach(&admin, &reader, &change()).await;
            assert!(attached.expect("attach"), "it was off");
            let found = RoleRepository::find(&world.store, &admin).await;
            let found = found.expect("it counts").expect("it is there");
            assert_eq!(found.policies(), [reader]);
        })
        .await;
    }

    /// The row that an operator names is found wherever it is, and nowhere
    /// else. One that nobody has is nobody's.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn whose_a_row_is_shows_by_its_id(pool: PgPool) {
        let world = two_tenants(pool).await;
        let (store, acme, globex) = (&world.store, tenant(ACME), tenant(GLOBEX));
        let a_role = |id| HolderId::Role(RoleId::from_uuid(id));
        let a_group = |id| HolderId::Group(GroupId::from_uuid(id));
        let support = Role::built_in(role("support"), "", 1).id().as_uuid();
        for (holder, whose) in [
            (HolderId::Principal(world.the("acme_ada")), Some(acme)),
            (HolderId::Principal(world.the("globex_ada")), Some(globex)),
            // Who somebody is says nothing of where they hold something.
            (HolderId::Principal(ADA), None),
            (HolderId::Principal(world.the("acme_bob")), None),
            (a_role(world.the("acme_boss")), Some(acme)),
            (a_role(world.the("globex_support")), Some(globex)),
            (a_role(support), None),
            (a_role(world.the("acme_admin")), None),
            (a_group(world.the("globex_staff")), Some(globex)),
            (a_group(Uuid::nil()), None),
        ] {
            let found = working_for(None, store.tenant_of(holder)).await;
            assert_eq!(found.expect("whose"), whose, "{holder:?}");
            for whom in [Some(acme), Some(globex), None] {
                let broken = working_for(whom, store.find_broken(holder)).await;
                let refused = broken.expect_err("each row counts").code().to_string();
                let is_there = whom == whose && holder != HolderId::Principal(ADA)
                    || matches!(holder, HolderId::Role(id)
                        if id.as_uuid() == support && whom.is_some());
                let nobodys = [a_role(world.the("acme_admin")), a_group(Uuid::nil())];
                let is_there = is_there
                    && !nobodys.contains(&holder)
                    && holder != HolderId::Principal(world.the("acme_bob"));
                let expected = if is_there {
                    "access.row_counts"
                } else {
                    "access.no_such_row"
                };
                assert_eq!(refused, expected, "{holder:?} in {whom:?}");
            }
        }
    }
}
