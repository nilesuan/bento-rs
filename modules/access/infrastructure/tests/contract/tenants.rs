//! The contract of the access ports in a deployment with tenants: each tenant
//! has roles, groups and policies of its own, and what ships with the code as
//! its own admin left it (ADR 0221, ADR 0223).

use access_domain::{Catalog, Layers, Shipped, authorization::BUILT_IN_ROLES};
use access_infrastructure::TABLES;
use kernel::{BuiltInPolicy, ModuleAccess, TenantId};
use platform::{tenants::working_for, testing::with_tenants};

use super::*;

kernel::contract_tests! {
    checks: [
        nobody_sees_or_changes_what_a_tenant_has,
        each_may_give_its_own_the_same_names,
        what_ships_holds_in_each_tenant,
        a_tenant_changes_a_built_in_role_for_itself_alone,
        what_the_deployment_makes_of_its_roles_reaches_no_tenant,
        one_of_a_tenants_own_goes_before_what_a_later_release_ships,
        a_release_that_ships_more_gives_it_to_each_tenant_at_once,
        an_older_server_knows_what_a_newer_one_gave,
        a_policy_that_leaves_the_code_leaves_every_tenant,
        a_role_that_left_the_code_is_nobodys_in_a_tenant,
        a_visitor_holds_what_the_deployment_gave_them,
        who_is_forgotten_in_a_tenant_keeps_what_others_gave_them,
    ];

    #[tokio::test]
    in_memory() => InMemoryAccessStore::default();

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    postgres(pool: PgPool) => store(&pool, EncryptionMode::On).await;
}

/// The same while nothing is signed.
mod off {
    use super::*;

    kernel::contract_tests! {
        checks: [
            nobody_sees_or_changes_what_a_tenant_has,
            each_may_give_its_own_the_same_names,
            what_ships_holds_in_each_tenant,
            a_tenant_changes_a_built_in_role_for_itself_alone,
            what_the_deployment_makes_of_its_roles_reaches_no_tenant,
            one_of_a_tenants_own_goes_before_what_a_later_release_ships,
            a_release_that_ships_more_gives_it_to_each_tenant_at_once,
            an_older_server_knows_what_a_newer_one_gave,
            a_policy_that_leaves_the_code_leaves_every_tenant,
            a_role_that_left_the_code_is_nobodys_in_a_tenant,
            a_visitor_holds_what_the_deployment_gave_them,
            who_is_forgotten_in_a_tenant_keeps_what_others_gave_them,
        ];

        #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => store(&pool, EncryptionMode::Off).await;
    }
}

/// What holds for the deployment holds for a tenant too, but for what only a
/// start does, and what a visitor holds.
mod in_one {
    use super::*;

    kernel::contract_tests! {
        checks: [
            policies_round_trip,
            assignments,
            groups_with_roles_and_policies,
            pages_through_group_members_both_ways,
            a_cursor_from_before_4714_bc_is_older_than_every_member,
            policies_attached_to_a_principal,
            what_is_gone_is_not_taken_for_what_someone_lacks,
            a_write_and_its_record_are_saved_together,
            lists_changes_newest_first_narrowed_and_paged,
            a_cursor_from_before_4714_bc_is_older_than_every_change,
            what_is_stored_shows_who_holds_what,
        ];

        #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => {
            let db = with_tenants(&pool, TABLES).await.of_tenant(TenantId::generate());
            let keys = module_keys(&pool, "access", SIGNED, EncryptionMode::On).await;
            PgAccessStore::new(db, keys)
        };
    }
}

/// The store as a server with tenants has it: Postgres hides from its login the
/// rows that are not of whom the task works for.
async fn store(pool: &PgPool, mode: EncryptionMode) -> PgAccessStore {
    let keys = module_keys(pool, "access", SIGNED, mode).await;
    PgAccessStore::new(with_tenants(pool, TABLES).await, keys)
}

/// Servers on one store, those of each release with what it ships.
trait Servers {
    fn that_ship(&self, modules: &[ModuleAccess]) -> Arc<dyn AccessStore>;
}

impl Servers for InMemoryAccessStore {
    fn that_ship(&self, modules: &[ModuleAccess]) -> Arc<dyn AccessStore> {
        Arc::new(self.clone().with_tenants(shipped(modules)))
    }
}

impl Servers for PgAccessStore {
    fn that_ship(&self, modules: &[ModuleAccess]) -> Arc<dyn AccessStore> {
        Arc::new(self.clone().with_tenants(shipped(modules)))
    }
}

fn shipped(modules: &[ModuleAccess]) -> Arc<Shipped> {
    let catalog = Catalog::new(modules.iter().copied()).expect("a catalog");
    Arc::new(Shipped::new(&catalog).expect("what it ships"))
}

const READER: BuiltInPolicy = BuiltInPolicy {
    name: "ReportsReader",
    description: "Reads reports.",
    document: r#"{ "Statement": { "Effect": "Allow", "Action": "*", "Resource": "*" } }"#,
    attach_to: &["support"],
};

const SHARED: BuiltInPolicy = BuiltInPolicy {
    name: "ReportsShared",
    attach_to: &["authenticated"],
    ..READER
};

/// Attached to nothing.
const EDITOR: BuiltInPolicy = BuiltInPolicy {
    name: "ReportsEditor",
    attach_to: &[],
    ..READER
};

const REPORTS: ModuleAccess = ModuleAccess {
    module: "reports",
    actions: &[],
    resource_types: &[],
    condition_keys: &[],
    policies: &[READER, SHARED, EDITOR],
    revision: 1,
    retired_policies: &[],
};

/// As a later release has it, with a policy and a built-in role more.
const MORE_REPORTS: ModuleAccess = ModuleAccess {
    policies: &[
        READER,
        SHARED,
        EDITOR,
        BuiltInPolicy {
            name: "ReportsAuditor",
            attach_to: &["auditor", "authenticated"],
            ..READER
        },
    ],
    revision: 2,
    ..REPORTS
};

/// The modules of one release.
type Release = &'static [ModuleAccess];

const FIRST: Release = &[REPORTS];
const LATER: Release = &[MORE_REPORTS];

/// Makes the built-in roles and policies of `release` that are not there, as
/// its first start does.
async fn start(servers: &dyn Servers, release: Release) {
    let store = &*servers.that_ship(release);
    let shipped = release.iter().flat_map(|module| module.policies);
    let roles = BUILT_IN_ROLES.iter().map(|role| role.name);
    let roles = roles.chain(shipped.clone().flat_map(|policy| policy.attach_to.to_vec()));
    working_for(None, async {
        for role in roles {
            let role = Role::built_in(role_name(role), "Built in.", release[0].revision);
            let there = RoleRepository::find(store, role.name())
                .await
                .expect("find");
            if there.is_none() {
                let made = RoleRepository::install(store, &role, &[], &change()).await;
                made.expect("install the role");
            }
        }
        for policy in shipped {
            let (name, roles) = (policy_name(policy.name), policy.attach_to.iter());
            let there = PolicyRepository::find(store, &name).await.expect("find");
            if there.is_none() {
                let policy = Policy::built_in(
                    name,
                    policy.description,
                    PolicyDocument::parse(policy.document).expect("a valid document"),
                    release[0].revision,
                    SystemClock.now(),
                );
                let roles: Vec<RoleName> = roles.map(|role| role_name(role)).collect();
                let policy = policy.expect("a valid policy");
                let made = PolicyRepository::install(store, &policy, &roles, &change()).await;
                made.expect("install the policy");
            }
        }
    })
    .await;
}

/// All that somebody sees in the module, and what `ada` holds of theirs.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    roles: Vec<Role>,
    policies: Vec<Policy>,
    groups: Vec<Group>,
    members: Vec<Uuid>,
    of_ada: (Vec<Role>, Vec<Policy>, Vec<Group>),
    /// Of whoever holds one of the roles, groups and policies that are here.
    holders: Vec<Holds>,
    changes: Vec<Change>,
}

async fn seen(store: &dyn AccessStore, ada: Uuid) -> Seen {
    let stored = store.all().await.expect("what is stored");
    let ids = |holds: &[Holds]| holds.iter().map(|holds| holds.id).collect::<Vec<_>>();
    let policies: Vec<Uuid> = stored.policies.iter().map(|policy| policy.id).collect();
    let (roles, groups) = (ids(&stored.roles), ids(&stored.groups));
    let holders = store.holders(&roles, &groups, &policies);
    let seen = Seen {
        roles: RoleRepository::list(store).await.expect("the roles"),
        policies: PolicyRepository::list(store).await.expect("the policies"),
        groups: GroupRepository::list(store).await.expect("the groups"),
        members: GroupRepository::members(store, &group_name("ops"), PageRequest::default())
            .await
            .expect("the members")
            .into_items()
            .into_iter()
            .map(|member| member.principal_id)
            .collect(),
        of_ada: (
            store.roles_of(ada).await.expect("roles of"),
            store.policies_of(ada).await.expect("policies of"),
            store.groups_of(ada).await.expect("groups of"),
        ),
        holders: holders.await.expect("the holders"),
        changes: recorded(store, &ChangeFilter::default()).await,
    };
    // Each way to read it says the same, but that what one of their own goes
    // before is stored too.
    let listed = seen.roles.iter().map(|role| role.id().as_uuid());
    assert_eq!(
        without_those_behind(&stored.roles),
        listed.collect::<Vec<_>>()
    );
    let listed = seen.policies.iter().map(|policy| policy.id().as_uuid());
    let mut first: Vec<_> = stored.policies.iter().collect();
    first.dedup_by_key(|policy| policy.name.as_str());
    let first: Vec<Uuid> = first.iter().map(|policy| policy.id).collect();
    assert_eq!(first, listed.collect::<Vec<_>>());
    let listed = seen.groups.iter().map(|group| group.id().as_uuid());
    assert_eq!(groups, listed.collect::<Vec<_>>());
    seen
}

/// The first of each name.
fn without_those_behind(stored: &[Holds]) -> Vec<Uuid> {
    let mut first: Vec<&Holds> = stored.iter().collect();
    first.dedup_by_key(|holds| holds.name.as_str());
    first.iter().map(|holds| holds.id).collect()
}

/// Makes the role `auditor`, the policy `Read` and the group `ops`, each on the
/// lists of the others, and gives all to `ada`.
async fn give_ada_one_of_each(store: &dyn AccessStore, ada: Uuid) {
    let (auditor, read, ops) = (role_name("auditor"), policy_name("Read"), group_name("ops"));
    save_roles(store, &["auditor"]).await;
    save_policies(store, &["Read"]).await;
    save_groups(store, &["ops"]).await;
    for given in [
        store.attach(&auditor, &read, &change()).await,
        store.assign_role(&ops, &auditor, &change()).await,
        store.attach_policy(&ops, &read, &change()).await,
        store.assign(ada, &auditor, &change()).await,
        store.attach_to(ada, &read, &change()).await,
        store.add_member(&ops, ada, &change()).await,
    ] {
        assert!(given.expect("it is there"), "it is new");
    }
}

/// Of somebody who is in two tenants, and an admin in each: what one tenant has
/// shows in no other, nor outside of them, and nobody there can change it.
async fn nobody_sees_or_changes_what_a_tenant_has(servers: &dyn Servers) {
    let store = &*servers.that_ship(FIRST);
    let (acme, globex, ada) = (TenantId::generate(), TenantId::generate(), Uuid::now_v7());
    working_for(acme, give_ada_one_of_each(store, ada)).await;
    let acmes = working_for(acme, seen(store, ada)).await;
    assert_eq!(acmes.members, [ada], "by her own id");
    let [holder] = &acmes.holders[..] else {
        panic!("only Ada: {:?}", acmes.holders);
    };
    assert_eq!(holder.id, ada, "by her own id");
    let held = [&holder.roles, &holder.groups, &holder.policies].map(Vec::len);
    assert_eq!(held, [1, 1, 1]);
    assert_eq!(acmes.changes.len(), 9, "three made, and six given");

    let nothing = Seen {
        roles: Vec::new(),
        policies: Vec::new(),
        groups: Vec::new(),
        members: Vec::new(),
        of_ada: (Vec::new(), Vec::new(), Vec::new()),
        holders: Vec::new(),
        changes: Vec::new(),
    };
    let (auditor, read, ops) = (role_name("auditor"), policy_name("Read"), group_name("ops"));
    let (gone, change) = ("access.changed_concurrently", &change());
    for whom in [Some(globex), None] {
        working_for(whom, async {
            assert_eq!(seen(store, ada).await, nothing, "{whom:?}");
            assert_eq!(
                RoleRepository::find(store, &auditor).await.expect("find"),
                None
            );
            assert_eq!(
                PolicyRepository::find(store, &read).await.expect("find"),
                None
            );
            assert_eq!(
                GroupRepository::find(store, &ops).await.expect("find"),
                None
            );
            let holders = store.holders(&holder.roles, &holder.groups, &holder.policies);
            assert_eq!(holders.await.expect("the holders"), [], "by their ids");
            for (refused, why) in [
                (
                    store.assign(ada, &auditor, change).await,
                    "access.unknown_role",
                ),
                (
                    store.attach_to(ada, &read, change).await,
                    "access.unknown_policy",
                ),
                (
                    store.add_member(&ops, ada, change).await,
                    "access.unknown_group",
                ),
                (
                    store.attach(&auditor, &read, change).await,
                    "access.unknown_role",
                ),
                (
                    store.assign_role(&ops, &auditor, change).await,
                    "access.unknown_group",
                ),
                (store.revoke(ada, &auditor, change).await, gone),
                (store.detach_from(ada, &read, change).await, gone),
                (store.remove_member(&ops, ada, change).await, gone),
                (store.detach(&auditor, &read, change).await, gone),
                (store.revoke_role(&ops, &auditor, change).await, gone),
                (RoleRepository::delete(store, &auditor, change).await, gone),
                (PolicyRepository::delete(store, &read, change).await, gone),
                (GroupRepository::delete(store, &ops, change).await, gone),
            ] {
                assert_eq!(refused.expect_err(why).code(), why);
            }
            assert!(
                !store
                    .forget(ada, change)
                    .await
                    .expect("she has nothing there")
            );
        })
        .await;
        let held = store.policies_in(globex, ada, &RoleName::service()).await;
        let held = held.expect("what she holds");
        assert_eq!(named(&held.tenants), (vec![], vec!["service"], vec![]));
        assert_eq!(held.deployments, held.tenants);
    }
    assert_eq!(
        working_for(acme, seen(store, ada)).await,
        acmes,
        "as it was"
    );
    let held = store.policies_in(acme, ada, &RoleName::service()).await;
    assert_eq!(
        named(&held.expect("what she holds").tenants),
        (vec!["ops"], vec!["auditor", "service"], vec!["Read"])
    );
}

/// The names of the groups, the roles and the policies that somebody holds.
fn named(held: &CallerPolicies) -> (Vec<&str>, Vec<&str>, Vec<&str>) {
    let policies = held.policies.iter().map(|policy| policy.name().as_str());
    (
        held.groups.iter().map(GroupName::as_str).collect(),
        held.roles.iter().map(RoleName::as_str).collect(),
        policies.collect(),
    )
}

/// Each tenant, and the deployment, names its own as it likes, and deletes its
/// own alone.
async fn each_may_give_its_own_the_same_names(servers: &dyn Servers) {
    let store = &*servers.that_ship(FIRST);
    let (acme, globex, ada) = (TenantId::generate(), TenantId::generate(), Uuid::now_v7());
    let all = [Some(acme), Some(globex), None];
    let mut before = Vec::new();
    for whom in all {
        working_for(whom, give_ada_one_of_each(store, ada)).await;
    }
    for whom in all {
        before.push(working_for(whom, seen(store, ada)).await);
    }
    let ids = before.iter().map(|seen| seen.roles[0].id());
    let ids: std::collections::BTreeSet<RoleId> = ids.collect();
    assert_eq!(ids.len(), all.len(), "each has one of its own");

    working_for(globex, async {
        let (auditor, read, ops) = (role_name("auditor"), policy_name("Read"), group_name("ops"));
        let detached = store.detach_from(ada, &read, &change()).await;
        assert!(detached.expect("detach"));
        let gone = GroupRepository::delete(store, &ops, &change()).await;
        assert!(gone.expect("delete"));
        let gone = RoleRepository::delete(store, &auditor, &change()).await;
        assert!(gone.expect("delete"));
        let gone = PolicyRepository::delete(store, &read, &change()).await;
        assert!(gone.expect("delete"));
        let left = seen(store, ada).await;
        assert_eq!(left.of_ada, (vec![], vec![], vec![]));
        assert_eq!(left.changes.len(), before[1].changes.len() + 4);
    })
    .await;

    assert_eq!(working_for(acme, seen(store, ada)).await, before[0]);
    assert_eq!(working_for(None, seen(store, ada)).await, before[2]);
}

/// The names of the policies of the role `name`, as whoever the task works for
/// finds it.
async fn policies_of_role(store: &dyn AccessStore, name: &str) -> Vec<String> {
    let role = RoleRepository::find(store, &role_name(name)).await;
    let role = role.expect("find").expect("the role");
    let listed = RoleRepository::list(store).await.expect("the roles");
    let listed: Vec<&Role> = (listed.iter())
        .filter(|listed| listed.name() == role.name())
        .collect();
    assert_eq!(listed, [&role], "the list has it once, and the same");
    role.policies().iter().map(ToString::to_string).collect()
}

/// What somebody who is signed in holds of both layers.
async fn held_in(store: &dyn AccessStore, tenant: TenantId, principal: Uuid) -> Layers {
    let everyone = RoleName::authenticated();
    let held = store.policies_in(tenant, principal, &everyone).await;
    held.expect("what they hold")
}

/// A new tenant has the built-in roles and policies, by the code: nothing wrote
/// a row for it. What is given there is given by that tenant alone.
async fn what_ships_holds_in_each_tenant(servers: &dyn Servers) {
    start(servers, FIRST).await;
    let store = &*servers.that_ship(FIRST);
    let (acme, globex, ada) = (TenantId::generate(), TenantId::generate(), Uuid::now_v7());
    let deployments = working_for(None, seen(store, ada)).await;
    let everyones = (vec![], vec!["authenticated"], vec!["ReportsShared"]);

    working_for(acme, async {
        let found = seen(store, ada).await;
        assert_eq!(found.roles, deployments.roles);
        assert_eq!(found.policies, deployments.policies);
        assert!(found.policies.iter().all(Policy::is_built_in));
        assert_eq!(found.changes, [], "the start made it, for the deployment");
        assert_eq!(policies_of_role(store, "support").await, ["ReportsReader"]);
        let held = held_in(store, acme, ada).await;
        assert_eq!(named(&held.tenants), everyones);
        assert_eq!(named(&held.deployments), everyones);

        // They go on its lists as its own do.
        save_roles(store, &["clerk"]).await;
        save_groups(store, &["ops"]).await;
        let (ops, editor) = (group_name("ops"), policy_name("ReportsEditor"));
        for given in [
            store.assign(ada, &role_name("support"), &change()).await,
            store.attach(&role_name("clerk"), &editor, &change()).await,
            store
                .assign_role(&ops, &role_name("admin"), &change())
                .await,
            store.attach_policy(&ops, &editor, &change()).await,
            store.attach_to(ada, &editor, &change()).await,
            store.add_member(&ops, ada, &change()).await,
        ] {
            assert!(given.expect("it is there"), "it is new");
        }
        assert_eq!(policies_of_role(store, "clerk").await, ["ReportsEditor"]);
        let found = seen(store, ada).await;
        let (roles, policies, groups) = &found.of_ada;
        assert_eq!(roles[0].name(), &role_name("support"));
        assert_eq!(roles[0].policies(), [policy_name("ReportsReader")]);
        assert_eq!(policies[0].name(), &editor);
        assert_eq!(groups[0].roles(), [role_name("admin")]);
        assert_eq!(groups[0].policies(), [editor]);
    })
    .await;

    let held = held_in(store, acme, ada).await;
    let (groups, roles) = (vec!["ops"], vec!["admin", "authenticated", "support"]);
    let policies = vec!["ReportsEditor", "ReportsReader", "ReportsShared"];
    assert_eq!(named(&held.tenants), (groups, roles, policies));
    assert_eq!(named(&held.deployments), everyones);
    assert_eq!(named(&held_in(store, globex, ada).await.tenants), everyones);
    assert_eq!(working_for(None, seen(store, ada)).await, deployments);
}

/// What the admin of a tenant attaches to a built-in role, or takes off it, is
/// so there alone.
async fn a_tenant_changes_a_built_in_role_for_itself_alone(servers: &dyn Servers) {
    start(servers, FIRST).await;
    let store = &*servers.that_ship(FIRST);
    let (acme, globex, ada) = (TenantId::generate(), TenantId::generate(), Uuid::now_v7());
    let deployments = working_for(None, seen(store, ada)).await;
    let (support, everyone) = (role_name("support"), RoleName::authenticated());
    let [reader, shared, editor, own] =
        ["ReportsReader", "ReportsShared", "ReportsEditor", "Own"].map(policy_name);
    for tenant in [acme, globex] {
        let given = working_for(tenant, store.assign(ada, &support, &change())).await;
        assert!(given.expect("assign"));
    }

    working_for(acme, async {
        save_policies(store, &["Own"]).await;
        for changes in [true, false] {
            for done in [
                store.detach(&support, &reader, &change()).await,
                store.detach(&everyone, &shared, &change()).await,
                store.attach(&support, &editor, &change()).await,
                store.attach(&support, &own, &change()).await,
            ] {
                assert_eq!(done.expect("it is there"), changes, "only once");
            }
        }
        assert_eq!(
            policies_of_role(store, "support").await,
            ["Own", "ReportsEditor"]
        );
        assert!(policies_of_role(store, "authenticated").await.is_empty());
        // Each is still found by its name alone, whatever the roles have.
        for name in [&own, &editor, &reader] {
            let found = PolicyRepository::find(store, name).await;
            let found = found.expect("it is looked for").expect("it is there");
            assert_eq!(found.name(), name);
        }
        let nobodys = PolicyRepository::find(store, &policy_name("Nobodys")).await;
        assert_eq!(nobodys.expect("it is looked for"), None);
        let in_use = PolicyRepository::delete(store, &own, &change()).await;
        assert_eq!(in_use.expect_err("attached").code(), "access.policy_in_use");
        let changes = seen(store, ada).await.changes;
        assert_eq!(changes.len(), 6, "{changes:?}");
    })
    .await;
    let both = vec!["authenticated", "support"];
    let held = held_in(store, acme, ada).await;
    let acmes = (vec![], both.clone(), vec!["Own", "ReportsEditor"]);
    assert_eq!(named(&held.tenants), acmes);
    let held = held_in(store, globex, ada).await;
    let globexes = (vec![], both.clone(), vec!["ReportsReader", "ReportsShared"]);
    assert_eq!(named(&held.tenants), globexes);
    let globexes = working_for(globex, policies_of_role(store, "support")).await;
    assert_eq!(globexes, ["ReportsReader"]);
    assert_eq!(working_for(None, seen(store, ada)).await, deployments);

    // What was taken off comes back, and what was attached goes again.
    working_for(acme, async {
        for changes in [true, false] {
            for done in [
                store.attach(&support, &reader, &change()).await,
                store.attach(&everyone, &shared, &change()).await,
                store.detach(&support, &editor, &change()).await,
                store.detach(&support, &own, &change()).await,
            ] {
                assert_eq!(done.expect("it is there"), changes, "only once");
            }
        }
        let gone = PolicyRepository::delete(store, &own, &change()).await;
        assert!(gone.expect("on no list any more"));
    })
    .await;
    let held = held_in(store, acme, ada).await;
    let as_shipped = (vec![], both, vec!["ReportsReader", "ReportsShared"]);
    assert_eq!(named(&held.tenants), as_shipped);
}

/// An admin of the deployment changes its built-in roles for who holds them
/// there. In a tenant they are as they ship, and the deployment's own roles,
/// groups and policies are not there.
async fn what_the_deployment_makes_of_its_roles_reaches_no_tenant(servers: &dyn Servers) {
    start(servers, FIRST).await;
    let store = &*servers.that_ship(FIRST);
    let (acme, ada) = (TenantId::generate(), Uuid::now_v7());
    let support = role_name("support");
    working_for(None, async {
        give_ada_one_of_each(store, ada).await;
        for done in [
            store
                .detach(&support, &policy_name("ReportsReader"), &change())
                .await,
            store
                .attach(&support, &policy_name("Read"), &change())
                .await,
            store.assign(ada, &support, &change()).await,
        ] {
            assert!(done.expect("it is there"));
        }
        assert_eq!(policies_of_role(store, "support").await, ["Read"]);
    })
    .await;

    working_for(acme, async {
        assert_eq!(policies_of_role(store, "support").await, ["ReportsReader"]);
        let found = seen(store, ada).await;
        assert_eq!(found.roles.len(), BUILT_IN_ROLES.len());
        assert_eq!(found.policies.len(), REPORTS.policies.len());
        assert_eq!(found.groups, []);
        assert_eq!(found.of_ada, (vec![], vec![], vec![]));
        assert_eq!((found.holders, found.changes), (vec![], vec![]));
        let unknown = store.assign(ada, &role_name("auditor"), &change()).await;
        assert_eq!(unknown.expect_err("not here").code(), "access.unknown_role");
        let unknown = store
            .attach(&support, &policy_name("Read"), &change())
            .await;
        assert_eq!(
            unknown.expect_err("not here").code(),
            "access.unknown_policy"
        );
    })
    .await;
    let held = held_in(store, acme, ada).await;
    let everyones = (vec![], vec!["authenticated"], vec!["ReportsShared"]);
    assert_eq!(named(&held.tenants), everyones);
    assert_eq!(
        named(&held.deployments),
        (
            vec!["ops"],
            vec!["auditor", "authenticated", "support"],
            vec!["Read", "ReportsShared"]
        )
    );
}

/// A tenant may have a role and a policy whose names a later release gives to
/// built-in ones. The tenant goes on with its own, and everybody else gets what
/// ships.
async fn one_of_a_tenants_own_goes_before_what_a_later_release_ships(servers: &dyn Servers) {
    start(servers, FIRST).await;
    let (acme, globex, ada) = (TenantId::generate(), TenantId::generate(), Uuid::now_v7());
    let (auditor, audits) = (role_name("auditor"), policy_name("ReportsAuditor"));
    let before = &*servers.that_ship(FIRST);
    working_for(acme, async {
        save_roles(before, &["auditor"]).await;
        save_policies(before, &["ReportsAuditor"]).await;
    })
    .await;

    start(servers, LATER).await;
    let store = &*servers.that_ship(LATER);

    let given = async || {
        let attached = store.attach(&auditor, &audits, &change()).await;
        let assigned = store.assign(ada, &auditor, &change()).await;
        assert!(assigned.expect("assign"));
        attached.expect("attach")
    };
    working_for(acme, async {
        assert!(policies_of_role(store, "auditor").await.is_empty());
        assert!(given().await, "nothing ships with its own role");
        let found = seen(store, ada).await;
        let role = &found.of_ada.0[0];
        assert!(!role.is_built_in(), "{role:?}");
        let listed = found
            .policies
            .iter()
            .filter(|policy| policy.name() == &audits);
        let listed: Vec<bool> = listed.map(Policy::is_built_in).collect();
        assert_eq!(listed, [false], "its own alone");
        let stored = store.all().await.expect("what is stored");
        let roles = stored.roles.iter().filter(|role| role.name == "auditor");
        let policies: Vec<Vec<Uuid>> = roles.map(|role| role.policies.clone()).collect();
        let audits = stored.policies.iter();
        let audits = audits.filter(|policy| policy.name == "ReportsAuditor");
        let audits: Vec<Uuid> = audits.map(|policy| policy.id).collect();
        assert_eq!(audits.len(), 2, "both, for whoever holds the other");
        assert_eq!(policies, [[audits[0]], [audits[1]]], "each with its own");
    })
    .await;
    working_for(globex, async {
        assert!(!given().await, "it ships with the built-in role");
        let found = seen(store, ada).await;
        assert!(found.of_ada.0[0].is_built_in());
    })
    .await;
    let built_in = |held: &Layers| -> Vec<bool> {
        let policies = held.tenants.policies.iter();
        let audits = policies.filter(|policy| policy.name() == &audits);
        audits.map(|policy| policy.is_built_in()).collect()
    };
    let mut acmes = built_in(&held_in(store, acme, ada).await);
    acmes.sort_unstable();
    assert_eq!(acmes, [false, true], "its own, and what ships for everyone");
    assert_eq!(built_in(&held_in(store, globex, ada).await), [true]);

    // Its own gone, the built-in one of that name is there, which nobody has.
    working_for(acme, async {
        let deleted = RoleRepository::delete(store, &auditor, &change()).await;
        assert!(deleted.expect("delete"));
        assert_eq!(policies_of_role(store, "auditor").await, ["ReportsAuditor"]);
        assert_eq!(seen(store, ada).await.of_ada.0, []);
    })
    .await;
}

/// What a release ships holds in every tenant once a server of it runs, before
/// any start of it wrote a row.
async fn a_release_that_ships_more_gives_it_to_each_tenant_at_once(servers: &dyn Servers) {
    start(servers, FIRST).await;
    let (acme, ada) = (TenantId::generate(), Uuid::now_v7());

    for (release, policies) in [
        (FIRST, vec!["ReportsShared"]),
        (LATER, vec!["ReportsAuditor", "ReportsShared"]),
    ] {
        let store = &*servers.that_ship(release);
        let held = held_in(store, acme, ada).await;
        let everyones = (vec![], vec!["authenticated"], policies);
        assert_eq!(named(&held.tenants), everyones);
        assert_eq!(named(&held.deployments).2, ["ReportsShared"]);
    }
}

/// While servers of two releases run, an admin of a tenant may give somebody
/// what the older servers do not ship. They take it from the deployment's rows.
async fn an_older_server_knows_what_a_newer_one_gave(servers: &dyn Servers) {
    start(servers, FIRST).await;
    start(servers, LATER).await;
    let (newer, older) = (&*servers.that_ship(LATER), &*servers.that_ship(FIRST));
    let (acme, ada, bob) = (TenantId::generate(), Uuid::now_v7(), Uuid::now_v7());
    let (auditor, audits) = (role_name("auditor"), policy_name("ReportsAuditor"));
    working_for(acme, async {
        for given in [
            newer.attach_to(ada, &audits, &change()).await,
            newer.assign(bob, &auditor, &change()).await,
        ] {
            assert!(given.expect("it is there"));
        }
    })
    .await;

    let policies = vec!["ReportsAuditor", "ReportsShared"];
    let held = held_in(older, acme, ada).await;
    assert_eq!(
        named(&held.tenants),
        (vec![], vec!["authenticated"], policies)
    );
    let held = held_in(older, acme, bob).await;
    let roles = vec!["auditor", "authenticated"];
    assert_eq!(named(&held.tenants).1, roles);
    let of_bob = working_for(acme, older.roles_of(bob)).await;
    assert_eq!(of_bob.expect("roles of")[0].name(), &auditor);
}

/// A policy that leaves the code goes from the lists of every tenant, whatever
/// its admin did with it. One of a tenant's own by that name stays.
async fn a_policy_that_leaves_the_code_leaves_every_tenant(servers: &dyn Servers) {
    const LESS_REPORTS: ModuleAccess = ModuleAccess {
        policies: &[SHARED],
        revision: 2,
        retired_policies: &["ReportsReader", "ReportsEditor"],
        ..REPORTS
    };
    const LESS: Release = &[LESS_REPORTS];
    let (acme, globex, ada) = (TenantId::generate(), TenantId::generate(), Uuid::now_v7());
    let support = role_name("support");
    let [reader, editor] = ["ReportsReader", "ReportsEditor"].map(policy_name);
    // Before any start, when the name was nobody's.
    working_for(globex, async {
        let store = &*servers.that_ship(&[]);
        save_policies(store, &["ReportsEditor"]).await;
        let given = store.attach_to(ada, &editor, &change()).await;
        assert!(given.expect("attach"));
    })
    .await;
    start(servers, FIRST).await;
    working_for(acme, async {
        let store = &*servers.that_ship(FIRST);
        save_roles(store, &["clerk"]).await;
        save_groups(store, &["ops"]).await;
        for given in [
            store.detach(&support, &reader, &change()).await,
            store.attach(&support, &editor, &change()).await,
            store.attach(&role_name("clerk"), &reader, &change()).await,
            store
                .attach_policy(&group_name("ops"), &editor, &change())
                .await,
            store.attach_to(ada, &editor, &change()).await,
            store.assign(ada, &support, &change()).await,
            store.assign(ada, &role_name("clerk"), &change()).await,
            store.add_member(&group_name("ops"), ada, &change()).await,
        ] {
            assert!(given.expect("it is there"), "it is new");
        }
    })
    .await;
    let store = &*servers.that_ship(LESS);
    let recorded_in = async |whom: Option<TenantId>| {
        working_for(whom, recorded(store, &ChangeFilter::default())).await
    };
    let before = [recorded_in(Some(acme)).await, recorded_in(None).await];

    for name in [&reader, &editor] {
        let retired = working_for(None, store.retire(name, 2, &change())).await;
        assert!(retired.expect("retire"));
    }

    working_for(acme, async {
        for role in ["support", "clerk"] {
            assert!(policies_of_role(store, role).await.is_empty(), "{role}");
        }
        let found = seen(store, ada).await;
        let names = found.policies.iter().map(|policy| policy.name().as_str());
        assert_eq!(names.collect::<Vec<_>>(), ["ReportsShared"]);
        assert_eq!(found.groups[0].policies(), []);
        assert_eq!(found.of_ada.1, []);
    })
    .await;
    let roles = vec!["authenticated", "clerk", "support"];
    let held = held_in(store, acme, ada).await;
    let left = (vec!["ops"], roles, vec!["ReportsShared"]);
    assert_eq!(named(&held.tenants), left);
    let held = held_in(store, globex, ada).await;
    let its_own = vec!["ReportsEditor", "ReportsShared"];
    assert_eq!(named(&held.tenants).2, its_own);
    assert_eq!(recorded_in(Some(acme)).await, before[0], "it did nothing");
    assert_eq!(recorded_in(None).await.len(), before[1].len() + 2);
}

/// A role that leaves the code stays in the deployment, as an ordinary one,
/// until an admin there deletes it. In a tenant it is there no more, and nobody
/// may take its name while lists still name it.
async fn a_role_that_left_the_code_is_nobodys_in_a_tenant(servers: &dyn Servers) {
    start(servers, LATER).await;
    let (acme, ada) = (TenantId::generate(), Uuid::now_v7());
    let (auditor, editor) = (role_name("auditor"), policy_name("ReportsEditor"));
    let ops = group_name("ops");
    working_for(acme, async {
        let store = &*servers.that_ship(LATER);
        save_groups(store, &["ops"]).await;
        for given in [
            store.assign(ada, &auditor, &change()).await,
            store.assign_role(&ops, &auditor, &change()).await,
            store.attach(&auditor, &editor, &change()).await,
            store.add_member(&ops, ada, &change()).await,
        ] {
            assert!(given.expect("it is there"), "it is new");
        }
    })
    .await;
    let held = held_in(&*servers.that_ship(LATER), acme, ada).await;
    let all = vec!["ReportsAuditor", "ReportsEditor", "ReportsShared"];
    assert_eq!(named(&held.tenants).2, all);

    // As a start of a release without it writes it.
    let store = &*servers.that_ship(FIRST);
    working_for(None, async {
        let role = RoleRepository::find(store, &auditor).await;
        let mut role = role.expect("find").expect("the role");
        role.sync_built_in(None, 3);
        let synced = RoleRepository::sync(store, &role, &change()).await;
        synced.expect("sync");
    })
    .await;

    let nothing = (vec!["ops"], vec!["authenticated"], vec!["ReportsShared"]);
    assert_eq!(named(&held_in(store, acme, ada).await.tenants), nothing);
    let own = Role::create(auditor.clone(), "Our own.").expect("a role");
    let (gone, unknown) = ("access.changed_concurrently", "access.unknown_role");
    working_for(acme, async {
        let found = RoleRepository::find(store, &auditor).await;
        assert_eq!(found.expect("find"), None);
        let found = seen(store, ada).await;
        assert_eq!(found.roles.len(), BUILT_IN_ROLES.len());
        assert_eq!(found.of_ada.0, []);
        assert_eq!(found.groups[0].roles(), []);
        let of_ada = &found.of_ada.2[0];
        assert_eq!(of_ada.roles(), []);
        for (refused, why) in [
            (store.assign(ada, &auditor, &change()).await, unknown),
            (store.attach(&auditor, &editor, &change()).await, unknown),
            (store.assign_role(&ops, &auditor, &change()).await, unknown),
            (store.revoke(ada, &auditor, &change()).await, gone),
            (store.detach(&auditor, &editor, &change()).await, gone),
        ] {
            assert_eq!(refused.expect_err(why).code(), why);
        }
        let taken = RoleRepository::save(store, &own, &change()).await;
        assert_eq!(taken.expect_err("still named").code(), "access.name_taken");
    })
    .await;

    // Deleted for good: no server finds it on a list, whatever it ships.
    let deleted = working_for(None, RoleRepository::delete(store, &auditor, &change())).await;
    assert!(deleted.expect("delete"));
    let held = held_in(&*servers.that_ship(LATER), acme, ada).await;
    let everyones = vec!["ReportsAuditor", "ReportsShared"];
    let left = (vec!["ops"], vec!["authenticated"], everyones);
    assert_eq!(named(&held.tenants), left);
    working_for(acme, async {
        let saved = RoleRepository::save(store, &own, &change()).await;
        saved.expect("the name is free");
        assert!(policies_of_role(store, "auditor").await.is_empty());
        assert_eq!(seen(store, ada).await.of_ada.0, [], "she was given another");
    })
    .await;
}

/// Whoever enters a tenant without being one of its members holds what the
/// deployment gave them, and that is what is asked about them there. Whether a
/// start made something is asked there too, and is the deployment's to say.
async fn a_visitor_holds_what_the_deployment_gave_them(servers: &dyn Servers) {
    start(servers, FIRST).await;
    let store = &*servers.that_ship(FIRST);
    let (acme, ada) = (TenantId::generate(), Uuid::now_v7());
    working_for(None, give_ada_one_of_each(store, ada)).await;
    working_for(acme, async {
        let given = store.assign(ada, &role_name("admin"), &change()).await;
        assert!(given.expect("assign"));
    })
    .await;
    let held = async || {
        let everyone = RoleName::authenticated();
        let held = store.policies_for(Some(ada), &everyone).await;
        held.expect("what she holds")
    };

    let outside = working_for(None, held()).await;
    assert_eq!(working_for(acme, held()).await, outside);
    let roles = vec!["auditor", "authenticated"];
    let policies = vec!["Read", "ReportsShared"];
    assert_eq!(named(&outside), (vec!["ops"], roles, policies));
    let made = Change::new(
        &Actor::system(),
        Action::new("access:PutRole"),
        "urn:bento::access:role/clerk",
        SystemClock.now(),
    );
    let clerk = Role::create(role_name("clerk"), "").expect("a role");
    for (whom, made_by_a_start) in [(Some(acme), false), (None, true)] {
        let saved = Change {
            id: Uuid::now_v7(),
            ..made.clone()
        };
        let clerk = Role::restore(
            Role::create(clerk.name().clone(), "").expect("a role").id(),
            clerk.name().clone(),
            String::new(),
            false,
            None,
            Vec::new(),
        );
        let saved = working_for(whom, RoleRepository::save(store, &clerk, &saved)).await;
        saved.expect("save");
        for asks in [Some(acme), None] {
            let installed = working_for(asks, store.was_ever_installed(&made.resource)).await;
            assert_eq!(installed.expect("the records"), made_by_a_start);
        }
    }
}

/// Forgetting somebody in a tenant takes away what the tenant gave them, and
/// nothing else, with one record in that tenant.
async fn who_is_forgotten_in_a_tenant_keeps_what_others_gave_them(servers: &dyn Servers) {
    start(servers, FIRST).await;
    let store = &*servers.that_ship(FIRST);
    let (acme, globex, ada) = (TenantId::generate(), TenantId::generate(), Uuid::now_v7());
    let others = [Some(globex), None];
    for whom in [Some(acme), Some(globex), None] {
        working_for(whom, give_ada_one_of_each(store, ada)).await;
    }
    let mut before = Vec::new();
    for whom in others {
        before.push(working_for(whom, seen(store, ada)).await);
    }

    working_for(acme, async {
        let made = seen(store, ada).await.changes.len();
        for forgets in [true, false] {
            let forgotten = store.forget(ada, &change()).await;
            assert_eq!(forgotten.expect("forget"), forgets);
        }
        let left = seen(store, ada).await;
        assert_eq!(left.of_ada, (vec![], vec![], vec![]));
        assert_eq!((left.members, left.holders), (vec![], vec![]));
        assert_eq!(left.changes.len(), made + 1);
    })
    .await;
    let held = held_in(store, acme, ada).await;
    let everyones = (vec![], vec!["authenticated"], vec!["ReportsShared"]);
    assert_eq!(named(&held.tenants), everyones);
    assert_eq!(named(&held.deployments).0, ["ops"]);

    for (whom, before) in others.into_iter().zip(before) {
        assert_eq!(working_for(whom, seen(store, ada)).await, before);
    }
}
