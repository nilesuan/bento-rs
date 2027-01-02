//! The contract of the access ports, run against both adapters: the
//! in-memory store, and `PgAccessStore` against a real database (ignored by
//! default; see `modules/users/infrastructure/tests/contract.rs`), with each
//! `APP_ENCRYPTION`. Passing all shows that the adapters can replace each
//! other.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use std::sync::Arc;

use access_domain::{
    CallerPolicies, ChangeLog, EmptyHolder, GrantRepository, Group, GroupId, GroupName,
    GroupRepository, HolderId, Holds, Member, Policy, PolicyDocument, PolicyName, PolicyRepository,
    PolicySource, Role, RoleId, RoleName, RoleRepository, Standing, StoredGrants, Synced,
};
use access_infrastructure::{InMemoryAccessStore, PgAccessStore, SIGNED};
use kernel::{
    Action, Actor, AppError, Change, ChangeFilter, Clock, CursorKey as _, PageRequest, SystemClock,
    TimeAndId, TimeDelta, Timestamp,
};
use platform::{
    config::EncryptionMode,
    testing::{module_keys, with_read_only_reader},
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

kernel::contract_tests! {
    checks: [
        policies_round_trip,
        ids_last_and_a_name_has_one,
        roles_and_attachments,
        a_start_reads_what_admins_do,
        assignments,
        the_policies_of_a_caller,
        groups_with_roles_and_policies,
        pages_through_group_members_both_ways,
        a_cursor_from_before_4714_bc_is_older_than_every_member,
        policies_attached_to_a_principal,
        a_retired_policy_leaves_every_attachment,
        a_role_is_installed_with_its_policies_or_not_at_all,
        an_install_is_refused_once_its_name_or_its_id_is_taken,
        a_sync_changes_only_the_built_in_that_was_read,
        a_retirement_deletes_only_what_is_still_built_in,
        what_a_later_revision_of_the_built_ins_wrote_stays,
        what_groups_and_principal_policies_give_a_caller,
        forgetting_a_principal_takes_away_what_it_was_given,
        what_counts_is_not_cleared,
        what_is_gone_is_not_taken_for_what_someone_lacks,
        the_records_say_whether_a_start_ever_made_a_role_or_policy,
        a_write_and_its_record_are_saved_together,
        lists_changes_newest_first_narrowed_and_paged,
        a_cursor_from_before_4714_bc_is_older_than_every_change,
        what_is_stored_shows_who_holds_what,
    ];

    #[tokio::test]
    in_memory() => InMemoryAccessStore::default();

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    postgres(pool: PgPool) => postgres_store(pool, EncryptionMode::On).await;
}

/// The store in `pool`'s database, with `APP_ENCRYPTION` set to `mode`.
async fn postgres_store(pool: PgPool, mode: EncryptionMode) -> PgAccessStore {
    let keys = module_keys(&pool, "access", SIGNED, mode).await;
    PgAccessStore::new(with_read_only_reader(pool), keys)
}

/// With `APP_ENCRYPTION` set to `both`: what is written is signed, and every
/// row counts.
mod both {
    use super::*;

    kernel::contract_tests! {
        checks: [
            policies_round_trip,
            ids_last_and_a_name_has_one,
            roles_and_attachments,
            a_start_reads_what_admins_do,
            assignments,
            the_policies_of_a_caller,
            groups_with_roles_and_policies,
            pages_through_group_members_both_ways,
            a_cursor_from_before_4714_bc_is_older_than_every_member,
            policies_attached_to_a_principal,
            a_retired_policy_leaves_every_attachment,
            a_role_is_installed_with_its_policies_or_not_at_all,
            an_install_is_refused_once_its_name_or_its_id_is_taken,
            a_sync_changes_only_the_built_in_that_was_read,
            a_retirement_deletes_only_what_is_still_built_in,
            what_a_later_revision_of_the_built_ins_wrote_stays,
            what_groups_and_principal_policies_give_a_caller,
            forgetting_a_principal_takes_away_what_it_was_given,
            what_counts_is_not_cleared,
            what_is_gone_is_not_taken_for_what_someone_lacks,
            the_records_say_whether_a_start_ever_made_a_role_or_policy,
            a_write_and_its_record_are_saved_together,
            lists_changes_newest_first_narrowed_and_paged,
            a_cursor_from_before_4714_bc_is_older_than_every_change,
            what_is_stored_shows_who_holds_what,
        ];

        #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_store(pool, EncryptionMode::Both).await;
    }
}

/// With `APP_ENCRYPTION` set to `off`: nothing is signed.
mod off {
    use super::*;

    kernel::contract_tests! {
        checks: [
            policies_round_trip,
            ids_last_and_a_name_has_one,
            roles_and_attachments,
            a_start_reads_what_admins_do,
            assignments,
            the_policies_of_a_caller,
            groups_with_roles_and_policies,
            pages_through_group_members_both_ways,
            a_cursor_from_before_4714_bc_is_older_than_every_member,
            policies_attached_to_a_principal,
            a_retired_policy_leaves_every_attachment,
            a_role_is_installed_with_its_policies_or_not_at_all,
            an_install_is_refused_once_its_name_or_its_id_is_taken,
            a_sync_changes_only_the_built_in_that_was_read,
            a_retirement_deletes_only_what_is_still_built_in,
            what_a_later_revision_of_the_built_ins_wrote_stays,
            what_groups_and_principal_policies_give_a_caller,
            forgetting_a_principal_takes_away_what_it_was_given,
            what_counts_is_not_cleared,
            what_is_gone_is_not_taken_for_what_someone_lacks,
            the_records_say_whether_a_start_ever_made_a_role_or_policy,
            a_write_and_its_record_are_saved_together,
            lists_changes_newest_first_narrowed_and_paged,
            a_cursor_from_before_4714_bc_is_older_than_every_change,
            what_is_stored_shows_who_holds_what,
        ];

        #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_store(pool, EncryptionMode::Off).await;
    }
}

#[path = "contract/tenants.rs"]
mod tenants;

/// The seven ports, which both adapters implement on one store.
trait AccessStore:
    PolicyRepository
    + RoleRepository
    + GroupRepository
    + GrantRepository
    + PolicySource
    + StoredGrants
    + ChangeLog
{
}
impl<T> AccessStore for T where
    T: PolicyRepository
        + RoleRepository
        + GroupRepository
        + GrantRepository
        + PolicySource
        + StoredGrants
        + ChangeLog
{
}

/// The record of a change that a check makes, as the system, at `time`.
fn change_at(time: Timestamp) -> Change {
    Change::new(
        &Actor::system(),
        Action::new("access:Test"),
        "urn:bento::access:test/*",
        time,
    )
}

/// The record of a change that a check makes now.
fn change() -> Change {
    change_at(SystemClock.now())
}

/// The ids of the changes that `filter` lists on `page`, in its order.
async fn listed(store: &dyn AccessStore, filter: &ChangeFilter, page: PageRequest) -> Vec<Change> {
    ChangeLog::list(store, filter, page)
        .await
        .expect("the changes")
        .into_items()
}

/// Every change that `filter` lists, the newest first, but for that of the
/// module's key, which a store that signs its rows has made as it started
/// (ADR 0181).
async fn recorded(store: &dyn AccessStore, filter: &ChangeFilter) -> Vec<Change> {
    let mut changes = listed(store, filter, PageRequest::first(100).expect("a page")).await;
    changes.retain(|change| change.action != "access:MakeKey");
    changes
}

fn policy_name(name: &str) -> PolicyName {
    PolicyName::parse(name).expect("a valid policy name")
}

fn role_name(name: &str) -> RoleName {
    RoleName::parse(name).expect("a valid role name")
}

fn group_name(name: &str) -> GroupName {
    GroupName::parse(name).expect("a valid group name")
}

async fn save_groups(store: &dyn GroupRepository, names: &[&str]) {
    for name in names {
        let group =
            Group::create(group_name(name), &format!("The {name} group.")).expect("a group");
        GroupRepository::save(store, &group, &change())
            .await
            .expect("save the group");
    }
}

async fn save_policies(store: &dyn PolicyRepository, names: &[&str]) {
    for name in names {
        PolicyRepository::save(store, &policy(name, "orders:GetOrder"), &change())
            .await
            .expect("save the policy");
    }
}

/// A policy whose operators and keys are out of the order JSONB would keep
/// (shorter first), so that a round trip shows the column keeps them as
/// written.
fn policy(name: &str, action: &str) -> Policy {
    let document = PolicyDocument::from_value(&json!({
        "Statement": [{
            "Sid": "Only",
            "Effect": "Allow",
            "Action": action,
            "Resource": ["urn:bento::orders:order/*", "urn:bento::users:user/${principal:Id}"],
            "Condition": {
                "ForAnyValue:StringLike": { "principal:Role": "sup*" },
                "StringEquals": { "orders:CustomerId": ["a", "b"], "orders:Status": "placed" }
            }
        }]
    }))
    .expect("a valid document");
    Policy::create(
        policy_name(name),
        "Test policy.",
        document,
        SystemClock.now(),
    )
    .expect("a valid policy")
}

/// Policies that ship with the code, as revision 1 of the built-ins has them.
async fn install_policies(store: &dyn PolicyRepository, names: &[&str]) {
    for name in names {
        PolicyRepository::install(store, &built_in_policy(name, 1), &[], &change())
            .await
            .expect("install the policy");
    }
}

fn built_in_policy(name: &str, revision: u32) -> Policy {
    let document = policy(name, "orders:GetOrder").document().clone();
    Policy::built_in(
        policy_name(name),
        "Built in.",
        document,
        revision,
        SystemClock.now(),
    )
    .expect("a valid policy")
}

async fn save_roles(store: &dyn RoleRepository, names: &[&str]) {
    for name in names {
        let (name, description) = (role_name(name), format!("The {name} role."));
        let role = if name.is_implicit() {
            Role::built_in(name, &description, 1)
        } else {
            Role::create(name, &description).expect("a role")
        };
        RoleRepository::save(store, &role, &change())
            .await
            .expect("save the role");
    }
}

async fn policies_round_trip(store: &dyn AccessStore) {
    let make = |padding: usize| json!({"Statement":{"Effect":"Allow","Action":"*","Resource":format!("urn:bento::orders:order/{}", "a".repeat(padding))}});
    let overhead = PolicyDocument::from_value(&make(0))
        .expect("valid policy")
        .to_value()
        .to_string()
        .len();
    let padding = PolicyDocument::MAX_BYTES - overhead;
    assert!(PolicyDocument::from_value(&make(padding + 1)).is_err());
    let edge = Policy::create(
        policy_name("Boundary"),
        "",
        PolicyDocument::from_value(&make(padding)).expect("valid boundary document"),
        SystemClock.now(),
    )
    .expect("valid boundary policy");
    PolicyRepository::save(store, &edge, &change())
        .await
        .expect("save boundary policy");
    assert_eq!(
        PolicyRepository::find(store, edge.name())
            .await
            .expect("reload boundary policy")
            .as_ref(),
        Some(&edge)
    );
    PolicyRepository::delete(store, edge.name(), &change())
        .await
        .expect("delete boundary policy");
    let initial = policy("Atomic", "orders:*");
    let role = role_name("initial");
    assert!(
        PolicyRepository::install(store, &initial, std::slice::from_ref(&role), &change())
            .await
            .is_err()
    );
    assert!(
        PolicyRepository::find(store, initial.name())
            .await
            .expect("find after rollback")
            .is_none()
    );
    save_roles(store, &["initial"]).await;
    PolicyRepository::install(store, &initial, std::slice::from_ref(&role), &change())
        .await
        .expect("retry install");
    assert!(
        RoleRepository::find(store, &role)
            .await
            .expect("read initial role")
            .expect("initial role exists")
            .policies()
            .contains(initial.name())
    );
    store
        .detach(&role, initial.name(), &change())
        .await
        .expect("detach initial role");
    PolicyRepository::delete(store, initial.name(), &change())
        .await
        .expect("delete test policy");
    let mut team = policy("Team", "orders:GetOrder");
    PolicyRepository::save(store, &team, &change())
        .await
        .expect("insert");
    assert_eq!(
        PolicyRepository::find(store, team.name())
            .await
            .expect("find"),
        Some(team.clone()),
        "the document comes back as written, key order included"
    );

    let later = team.created_at() + TimeDelta::seconds(5);
    let replacement = policy("Other", "orders:*").document().clone();
    team.revise("Revised.", replacement, later).expect("revise");
    PolicyRepository::save(store, &team, &change())
        .await
        .expect("upsert");
    let stored = PolicyRepository::find(store, team.name())
        .await
        .expect("find")
        .expect("stored");
    assert_eq!(stored, team);
    assert_eq!(stored.updated_at(), later);

    // Byte order, not the database locale's: upper case before lower case,
    // `-` and `_` where their bytes put them.
    for name in ["beta-1", "alpha", "Zeta", "Beta_2"] {
        PolicyRepository::save(store, &policy(name, "orders:GetOrder"), &change())
            .await
            .expect("insert");
    }
    let names: Vec<String> = PolicyRepository::list(store)
        .await
        .expect("list")
        .iter()
        .map(|policy| policy.name().to_string())
        .collect();
    assert_eq!(names, ["Beta_2", "Team", "Zeta", "alpha", "beta-1"]);

    PolicyRepository::delete(store, &policy_name("alpha"), &change())
        .await
        .expect("delete");
    assert_eq!(
        PolicyRepository::find(store, &policy_name("alpha"))
            .await
            .expect("find"),
        None
    );
}

/// Every role, policy and group keeps the id it was made with, wherever it
/// is read from. A name has one id: saving another under it is refused, as
/// for a request that lost a race to create it, and the stored one stays.
async fn ids_last_and_a_name_has_one(store: &dyn AccessStore) {
    let auditor = Role::create(role_name("auditor"), "Reads logs.").expect("a role");
    let admin = || Role::built_in(role_name("admin"), "Built in.", 1);
    let team = policy("Team", "orders:GetOrder");
    let ops = Group::create(group_name("ops"), "Operations.").expect("a group");
    RoleRepository::save(store, &auditor, &change())
        .await
        .expect("save");
    for _ in 0..2 {
        RoleRepository::save(store, &admin(), &change())
            .await
            .expect("a built-in has one id, so two instances can save it at once");
    }
    PolicyRepository::save(store, &team, &change())
        .await
        .expect("save");
    GroupRepository::save(store, &ops, &change())
        .await
        .expect("save");
    let (ada, now) = (Uuid::now_v7(), SystemClock.now());
    store
        .assign(ada, auditor.name(), &change_at(now))
        .await
        .expect("assign");
    store
        .attach_to(ada, team.name(), &change_at(now))
        .await
        .expect("attach");
    GroupRepository::add_member(store, ops.name(), ada, &change_at(now))
        .await
        .expect("add");

    let roles = RoleRepository::list(store).await.expect("list");
    let ids: Vec<RoleId> = roles.iter().map(Role::id).collect();
    assert_eq!(ids, [admin().id(), auditor.id()]);
    let held = store.roles_of(ada).await.expect("roles of");
    assert_eq!(
        held.iter().map(Role::id).collect::<Vec<_>>(),
        [auditor.id()]
    );
    let policies = store.policies_of(ada).await.expect("policies of");
    assert_eq!(policies, std::slice::from_ref(&team));
    let groups = store.groups_of(ada).await.expect("groups of");
    assert_eq!(groups, std::slice::from_ref(&ops));
    let caller = store
        .policies_for(Some(ada), &role_name("authenticated"))
        .await
        .expect("policies for");
    assert_eq!(caller.policies, [Arc::new(team.clone())]);

    let taken = [
        RoleRepository::save(
            store,
            &Role::create(role_name("auditor"), "Another.").expect("a role"),
            &change(),
        )
        .await,
        PolicyRepository::save(store, &policy("Team", "orders:*"), &change()).await,
        GroupRepository::save(
            store,
            &Group::create(group_name("ops"), "Another.").expect("a group"),
            &change(),
        )
        .await,
    ];
    for result in taken {
        assert_eq!(
            result.expect_err("the name is taken").code(),
            "access.changed_concurrently"
        );
    }
    assert_eq!(
        RoleRepository::find(store, auditor.name())
            .await
            .expect("find"),
        Some(auditor)
    );
    assert_eq!(
        PolicyRepository::find(store, team.name())
            .await
            .expect("find"),
        Some(team)
    );
    assert_eq!(
        GroupRepository::find(store, ops.name())
            .await
            .expect("find"),
        Some(ops)
    );
}

async fn roles_and_attachments(store: &dyn AccessStore) {
    save_roles(store, &["support", "a_team", "ab"]).await;
    let mut built_in = Role::built_in(role_name("admin"), "Built in.", 1);
    RoleRepository::save(store, &built_in, &change())
        .await
        .expect("save");
    built_in.sync_built_in(None, 1);
    RoleRepository::save(store, &built_in, &change())
        .await
        .expect("an upsert changes the built-in flag");
    for name in ["Read", "Write"] {
        PolicyRepository::save(store, &policy(name, "orders:GetOrder"), &change())
            .await
            .expect("save");
    }
    let (support, read, write) = (
        role_name("support"),
        policy_name("Read"),
        policy_name("Write"),
    );
    let now = SystemClock.now();

    for policy in [&write, &read, &read] {
        store
            .attach(&support, policy, &change_at(now))
            .await
            .expect("attach");
    }

    let roles = RoleRepository::list(store).await.expect("list");
    let names: Vec<&str> = roles.iter().map(|role| role.name().as_str()).collect();
    assert_eq!(names, ["a_team", "ab", "admin", "support"]);
    assert!(!roles[2].is_built_in());
    let found = RoleRepository::find(store, &support)
        .await
        .expect("find")
        .expect("saved");
    assert_eq!(
        found,
        Role::restore(
            found.id(),
            support.clone(),
            "The support role.".to_owned(),
            false,
            None,
            vec![read.clone(), write.clone()],
        )
    );
    let unknown_role = store
        .attach(&role_name("wizard"), &read, &change_at(now))
        .await
        .expect_err("no such role");
    assert_eq!(unknown_role.code(), "access.unknown_role");
    let unknown_policy = store
        .attach(&support, &policy_name("Missing"), &change_at(now))
        .await
        .expect_err("no such policy");
    assert_eq!(unknown_policy.code(), "access.unknown_policy");
    let in_use = PolicyRepository::delete(store, &read, &change())
        .await
        .expect_err("attached");
    assert_eq!(in_use.code(), "access.policy_in_use");

    store
        .detach(&support, &read, &change())
        .await
        .expect("detach");
    store
        .detach(&support, &read, &change())
        .await
        .expect("detaching twice changes nothing");
    PolicyRepository::delete(store, &read, &change())
        .await
        .expect("no longer in use");
    let ada = Uuid::now_v7();
    store
        .assign(ada, &support, &change_at(now))
        .await
        .expect("assign");

    RoleRepository::delete(store, &support, &change())
        .await
        .expect("delete the role");

    assert_eq!(
        RoleRepository::find(store, &support).await.expect("find"),
        None
    );
    assert!(store.roles_of(ada).await.expect("roles of").is_empty());
    PolicyRepository::delete(store, &write, &change())
        .await
        .expect("its attachments went with the role");
}

/// Where all that is stored counts, a start reads what admins do.
async fn a_start_reads_what_admins_do(store: &dyn AccessStore) {
    save_policies(store, &["Reports", "Audits"]).await;
    save_roles(store, &["support", "clerk"]).await;
    store
        .attach(&role_name("support"), &policy_name("Reports"), &change())
        .await
        .expect("attach");
    let policies = PolicyRepository::list(store).await.expect("the policies");
    let roles = RoleRepository::list(store).await.expect("the roles");
    assert_eq!((policies.len(), roles.len()), (2, 2));
    let counts = PolicyRepository::list_what_counts(store).await;
    assert_eq!(counts.expect("the policies"), policies);
    let counts = RoleRepository::list_what_counts(store).await;
    assert_eq!(counts.expect("the roles"), roles);
}

async fn assignments(store: &dyn AccessStore) {
    save_roles(store, &["support", "billing"]).await;
    PolicyRepository::save(store, &policy("Read", "orders:GetOrder"), &change())
        .await
        .expect("save");
    let now = SystemClock.now();
    store
        .attach(&role_name("billing"), &policy_name("Read"), &change_at(now))
        .await
        .expect("attach");
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());

    for role in ["support", "billing", "support"] {
        store
            .assign(ada, &role_name(role), &change_at(now))
            .await
            .expect("assign");
    }
    let unknown = store
        .assign(ada, &role_name("wizard"), &change_at(now))
        .await
        .expect_err("no such role");

    assert_eq!(unknown.code(), "access.unknown_role");
    let held = store.roles_of(ada).await.expect("roles of");
    let names: Vec<&str> = held.iter().map(|role| role.name().as_str()).collect();
    assert_eq!(names, ["billing", "support"]);
    assert_eq!(held[0].policies(), [policy_name("Read")]);
    assert!(store.roles_of(bob).await.expect("roles of").is_empty());

    store
        .revoke(ada, &role_name("support"), &change())
        .await
        .expect("revoke");
    store
        .revoke(ada, &role_name("support"), &change())
        .await
        .expect("revoking twice changes nothing");
    assert_eq!(store.roles_of(ada).await.expect("roles of").len(), 1);
}

async fn the_policies_of_a_caller(store: &dyn AccessStore) {
    save_roles(store, &["support", "billing", "authenticated", "anonymous"]).await;
    let now = SystemClock.now();
    for name in ["Shared", "Billing", "Everyone", "Public"] {
        PolicyRepository::save(store, &policy(name, "orders:GetOrder"), &change())
            .await
            .expect("save");
    }
    for (role, policy) in [
        ("support", "Shared"),
        ("billing", "Shared"),
        ("billing", "Billing"),
        ("authenticated", "Everyone"),
        ("anonymous", "Public"),
    ] {
        store
            .attach(&role_name(role), &policy_name(policy), &change_at(now))
            .await
            .expect("attach");
    }
    let ada = Uuid::now_v7();
    for role in ["support", "billing"] {
        store
            .assign(ada, &role_name(role), &change_at(now))
            .await
            .expect("assign");
    }
    let names = |caller: &CallerPolicies| {
        let roles: Vec<String> = caller.roles.iter().map(ToString::to_string).collect();
        let policies: Vec<String> = caller
            .policies
            .iter()
            .map(|policy| policy.name().to_string())
            .collect();
        (roles, policies)
    };

    let user = store
        .policies_for(Some(ada), &RoleName::authenticated())
        .await
        .expect("policies for a user");
    let anonymous = store
        .policies_for(None, &RoleName::anonymous())
        .await
        .expect("policies for an anonymous caller");
    let stranger = store
        .policies_for(Some(Uuid::now_v7()), &RoleName::authenticated())
        .await
        .expect("policies for a user without roles");

    assert_eq!(
        names(&user),
        (
            vec!["authenticated".into(), "billing".into(), "support".into()],
            vec!["Billing".into(), "Everyone".into(), "Shared".into()],
        ),
        "each policy once, however many roles attach it"
    );
    assert_eq!(
        names(&anonymous),
        (vec!["anonymous".into()], vec!["Public".into()])
    );
    assert_eq!(
        names(&stranger),
        (vec!["authenticated".into()], vec!["Everyone".into()])
    );
    let full = user
        .policies
        .iter()
        .find(|policy| policy.name().as_str() == "Shared")
        .expect("Shared");
    assert_eq!(
        Some(&**full),
        PolicyRepository::find(store, full.name())
            .await
            .expect("find")
            .as_ref(),
        "the source returns whole policies"
    );
}

async fn groups_with_roles_and_policies(store: &dyn AccessStore) {
    save_roles(store, &["support", "billing"]).await;
    save_policies(store, &["Read", "Write"]).await;
    save_groups(store, &["ops", "a_team", "ab"]).await;
    let (ops, now) = (group_name("ops"), SystemClock.now());
    let mut described = GroupRepository::find(store, &ops)
        .await
        .expect("find")
        .expect("saved");
    described.describe("Operations.").expect("describe");
    GroupRepository::save(store, &described, &change())
        .await
        .expect("update");

    for role in ["support", "billing", "support"] {
        GroupRepository::assign_role(store, &ops, &role_name(role), &change_at(now))
            .await
            .expect("assign");
    }
    for policy in ["Write", "Read", "Read"] {
        GroupRepository::attach_policy(store, &ops, &policy_name(policy), &change_at(now))
            .await
            .expect("attach");
    }

    let names: Vec<String> = GroupRepository::list(store)
        .await
        .expect("list")
        .iter()
        .map(|group| group.name().to_string())
        .collect();
    assert_eq!(names, ["a_team", "ab", "ops"]);
    let expected = Group::restore(
        described.id(),
        ops.clone(),
        "Operations.".to_owned(),
        vec![role_name("billing"), role_name("support")],
        vec![policy_name("Read"), policy_name("Write")],
    );
    assert_eq!(
        GroupRepository::find(store, &ops).await.expect("find"),
        Some(expected),
        "saving again changes the description, and keeps roles and policies"
    );
    for (result, code) in [
        (
            GroupRepository::assign_role(
                store,
                &group_name("nobody"),
                &role_name("support"),
                &change_at(now),
            )
            .await,
            "access.unknown_group",
        ),
        (
            GroupRepository::assign_role(store, &ops, &role_name("wizard"), &change_at(now)).await,
            "access.unknown_role",
        ),
        (
            GroupRepository::attach_policy(
                store,
                &group_name("nobody"),
                &policy_name("Read"),
                &change_at(now),
            )
            .await,
            "access.unknown_group",
        ),
        (
            GroupRepository::attach_policy(store, &ops, &policy_name("Missing"), &change_at(now))
                .await,
            "access.unknown_policy",
        ),
        (
            PolicyRepository::delete(store, &policy_name("Read"), &change()).await,
            "access.policy_in_use",
        ),
    ] {
        assert_eq!(result.expect_err(code).code(), code);
    }

    GroupRepository::revoke_role(store, &ops, &role_name("billing"), &change())
        .await
        .expect("revoke");
    GroupRepository::revoke_role(store, &ops, &role_name("billing"), &change())
        .await
        .expect("revoking twice changes nothing");
    GroupRepository::detach_policy(store, &ops, &policy_name("Write"), &change())
        .await
        .expect("detach");
    GroupRepository::detach_policy(store, &ops, &policy_name("Write"), &change())
        .await
        .expect("detaching twice changes nothing");
    RoleRepository::delete(store, &role_name("support"), &change())
        .await
        .expect("delete a role the group holds");
    let group = GroupRepository::find(store, &ops)
        .await
        .expect("find")
        .expect("kept");
    assert!(group.roles().is_empty(), "a deleted role leaves its groups");
    assert_eq!(group.policies(), [policy_name("Read")]);

    GroupRepository::add_member(store, &ops, Uuid::now_v7(), &change_at(now))
        .await
        .expect("add");
    GroupRepository::delete(store, &ops, &change())
        .await
        .expect("delete");
    assert_eq!(
        GroupRepository::find(store, &ops).await.expect("find"),
        None
    );
    PolicyRepository::delete(store, &policy_name("Read"), &change())
        .await
        .expect("its attachments went with the group");
    let members = GroupRepository::members(store, &ops, PageRequest::default())
        .await
        .expect("members");
    assert!(members.items().is_empty(), "its members went with it");
}

async fn pages_through_group_members_both_ways(store: &dyn AccessStore) {
    save_groups(store, &["ops", "billing"]).await;
    let (ops, now) = (group_name("ops"), SystemClock.now());
    // Five members, the newest two added at the same moment, in the list's
    // order: the most recently added first, then by id.
    let mut all = Vec::new();
    for minutes_ago in [4, 3, 2, 0, 0] {
        let member = Member {
            principal_id: Uuid::now_v7(),
            added_at: now - TimeDelta::minutes(minutes_ago),
        };
        GroupRepository::add_member(
            store,
            &ops,
            member.principal_id,
            &change_at(member.added_at),
        )
        .await
        .expect("add");
        all.push(member);
    }
    all.sort_by_key(|member| TimeAndId::new(member.added_at, member.principal_id));
    GroupRepository::add_member(store, &ops, all[4].principal_id, &change_at(now))
        .await
        .expect("adding twice changes nothing, the time included");
    GroupRepository::add_member(
        store,
        &group_name("billing"),
        all[0].principal_id,
        &change_at(now),
    )
    .await
    .expect("another group's member");
    let unknown = GroupRepository::add_member(
        store,
        &group_name("nobody"),
        Uuid::now_v7(),
        &change_at(now),
    )
    .await
    .expect_err("no such group");
    assert_eq!(unknown.code(), "access.unknown_group");
    let page = |request: Result<PageRequest, AppError>| async {
        GroupRepository::members(store, &ops, request.expect("a valid page"))
            .await
            .expect("members")
    };

    let first = page(PageRequest::first(2)).await;
    let second = page(PageRequest::after(
        first.next_cursor().expect("more").clone(),
        2,
    ))
    .await;
    let third = page(PageRequest::after(
        second.next_cursor().expect("more").clone(),
        2,
    ))
    .await;

    assert_eq!(first.items(), &all[..2]);
    assert_eq!(second.items(), &all[2..4], "ties broken by id");
    assert_eq!(third.items(), &all[4..]);
    assert_eq!(third.next_cursor(), None, "the last page");
    let back = page(PageRequest::before(
        third.previous_cursor().expect("before").clone(),
        2,
    ))
    .await;
    assert_eq!(back, second, "the same page, cursors included");

    let groups: Vec<String> = GroupRepository::groups_of(store, all[0].principal_id)
        .await
        .expect("groups of")
        .iter()
        .map(|group| group.name().to_string())
        .collect();
    assert_eq!(groups, ["billing", "ops"]);
    GroupRepository::remove_member(store, &ops, all[0].principal_id, &change())
        .await
        .expect("remove");
    GroupRepository::remove_member(store, &ops, all[0].principal_id, &change())
        .await
        .expect("removing twice changes nothing");
    assert_eq!(
        GroupRepository::groups_of(store, all[0].principal_id)
            .await
            .expect("groups of")
            .len(),
        1
    );
}

/// A client can make up a cursor, with a time that Postgres refuses: one
/// from before 4714 BC. No member was added before it.
async fn a_cursor_from_before_4714_bc_is_older_than_every_member(store: &dyn AccessStore) {
    save_groups(store, &["ops"]).await;
    let (ops, now) = (group_name("ops"), SystemClock.now());
    // In the list's order: the most recently added first.
    let mut all = Vec::new();
    for minutes_ago in [0, 1, 2] {
        let member = Member {
            principal_id: Uuid::now_v7(),
            added_at: now - TimeDelta::minutes(minutes_ago),
        };
        GroupRepository::add_member(
            store,
            &ops,
            member.principal_id,
            &change_at(member.added_at),
        )
        .await
        .expect("add");
        all.push(member);
    }
    let cursor = TimeAndId::new(Timestamp::MIN, Uuid::nil()).to_cursor();
    let page = |request: Result<PageRequest, AppError>| async {
        GroupRepository::members(store, &ops, request.expect("a valid page"))
            .await
            .expect("members")
    };

    let after = page(PageRequest::after(cursor.clone(), 2)).await;
    assert!(after.items().is_empty() && !after.has_next());

    let before = page(PageRequest::before(cursor, 2)).await;
    assert_eq!(before.items(), &all[1..], "the first added");
    assert!(before.has_previous(), "newer ones come before them");
}

async fn policies_attached_to_a_principal(store: &dyn AccessStore) {
    save_policies(store, &["Write", "Read"]).await;
    let (ada, bob, now) = (Uuid::now_v7(), Uuid::now_v7(), SystemClock.now());

    for policy in ["Write", "Read", "Read"] {
        store
            .attach_to(ada, &policy_name(policy), &change_at(now))
            .await
            .expect("attach");
    }
    let unknown = store
        .attach_to(ada, &policy_name("Missing"), &change_at(now))
        .await
        .expect_err("no such policy");

    assert_eq!(unknown.code(), "access.unknown_policy");
    let held = store.policies_of(ada).await.expect("policies of");
    let names: Vec<&str> = held.iter().map(|policy| policy.name().as_str()).collect();
    assert_eq!(names, ["Read", "Write"]);
    assert_eq!(
        held[0],
        PolicyRepository::find(store, &policy_name("Read"))
            .await
            .expect("find")
            .expect("stored"),
        "whole policies"
    );
    assert!(
        store
            .policies_of(bob)
            .await
            .expect("policies of")
            .is_empty()
    );
    let in_use = PolicyRepository::delete(store, &policy_name("Read"), &change())
        .await
        .expect_err("attached to ada");
    assert_eq!(in_use.code(), "access.policy_in_use");

    store
        .detach_from(ada, &policy_name("Read"), &change())
        .await
        .expect("detach");
    store
        .detach_from(ada, &policy_name("Read"), &change())
        .await
        .expect("detaching twice changes nothing");
    PolicyRepository::delete(store, &policy_name("Read"), &change())
        .await
        .expect("no longer in use");
}

async fn a_retired_policy_leaves_every_attachment(store: &dyn AccessStore) {
    save_roles(store, &["support"]).await;
    save_groups(store, &["ops"]).await;
    install_policies(store, &["Old", "Kept"]).await;
    let (ada, now) = (Uuid::now_v7(), SystemClock.now());
    for policy in ["Old", "Kept"] {
        let policy = policy_name(policy);
        store
            .attach(&role_name("support"), &policy, &change_at(now))
            .await
            .expect("attach to the role");
        GroupRepository::attach_policy(store, &group_name("ops"), &policy, &change_at(now))
            .await
            .expect("attach to the group");
        store
            .attach_to(ada, &policy, &change_at(now))
            .await
            .expect("attach to ada");
    }

    for retires in [true, false] {
        let retired = store
            .retire(&policy_name("Old"), 1, &change())
            .await
            .expect("retire");
        assert_eq!(retired, retires, "retiring it again changes nothing");
    }

    assert_eq!(
        PolicyRepository::find(store, &policy_name("Old"))
            .await
            .expect("find"),
        None
    );
    let kept = [policy_name("Kept")];
    let role = RoleRepository::find(store, &role_name("support"))
        .await
        .expect("find")
        .expect("kept");
    assert_eq!(role.policies(), kept);
    let group = GroupRepository::find(store, &group_name("ops"))
        .await
        .expect("find")
        .expect("kept");
    assert_eq!(group.policies(), kept);
    let own: Vec<PolicyName> = store
        .policies_of(ada)
        .await
        .expect("policies of")
        .iter()
        .map(|policy| policy.name().clone())
        .collect();
    assert_eq!(own, kept);
}

async fn what_groups_and_principal_policies_give_a_caller(store: &dyn AccessStore) {
    save_roles(store, &["support", "billing", "auditor", "authenticated"]).await;
    save_groups(store, &["ops", "finance", "unused"]).await;
    save_policies(
        store,
        &[
            "Support", "Billing", "Audit", "Ops", "Finance", "Own", "Other",
        ],
    )
    .await;
    let now = SystemClock.now();
    for (role, policy) in [
        ("support", "Support"),
        ("billing", "Billing"),
        ("auditor", "Audit"),
    ] {
        store
            .attach(&role_name(role), &policy_name(policy), &change_at(now))
            .await
            .expect("attach");
    }
    for (group, role) in [
        ("ops", "support"),
        ("finance", "billing"),
        ("unused", "auditor"),
    ] {
        GroupRepository::assign_role(store, &group_name(group), &role_name(role), &change_at(now))
            .await
            .expect("assign");
    }
    for (group, policy) in [("ops", "Ops"), ("finance", "Finance"), ("ops", "Support")] {
        GroupRepository::attach_policy(
            store,
            &group_name(group),
            &policy_name(policy),
            &change_at(now),
        )
        .await
        .expect("attach");
    }
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
    for group in ["ops", "finance"] {
        GroupRepository::add_member(store, &group_name(group), ada, &change_at(now))
            .await
            .expect("add");
    }
    store
        .assign(ada, &role_name("support"), &change_at(now))
        .await
        .expect("assign");
    store
        .attach_to(ada, &policy_name("Own"), &change_at(now))
        .await
        .expect("attach to ada");
    store
        .attach_to(bob, &policy_name("Other"), &change_at(now))
        .await
        .expect("attach to bob");

    let caller = store
        .policies_for(Some(ada), &RoleName::authenticated())
        .await
        .expect("policies for ada");
    let anonymous = store
        .policies_for(None, &RoleName::anonymous())
        .await
        .expect("policies for an anonymous caller");

    let groups: Vec<String> = caller.groups.iter().map(ToString::to_string).collect();
    let roles: Vec<String> = caller.roles.iter().map(ToString::to_string).collect();
    let policies: Vec<String> = caller
        .policies
        .iter()
        .map(|policy| policy.name().to_string())
        .collect();
    assert_eq!(groups, ["finance", "ops"]);
    assert_eq!(
        roles,
        ["authenticated", "billing", "support"],
        "her own, her groups', and the implicit one, each once"
    );
    assert_eq!(
        policies,
        ["Billing", "Finance", "Ops", "Own", "Support"],
        "her roles', her groups' and her own, each once"
    );
    assert_eq!(
        anonymous,
        CallerPolicies {
            groups: Vec::new(),
            roles: vec![RoleName::anonymous()],
            policies: Vec::new(),
        }
    );
}

/// Forgetting a principal takes away all it was given, and saves one record
/// of it, as given, in the same transaction (ADR 0041); forgetting it again
/// records nothing, and a forgetting whose record fails does not happen.
async fn forgetting_a_principal_takes_away_what_it_was_given(store: &dyn AccessStore) {
    save_roles(store, &["support"]).await;
    save_groups(store, &["ops"]).await;
    save_policies(store, &["Read"]).await;
    let (gone, kept, now) = (Uuid::now_v7(), Uuid::now_v7(), SystemClock.now());
    for principal in [gone, kept] {
        store
            .assign(principal, &role_name("support"), &change_at(now))
            .await
            .expect("assign");
        GroupRepository::add_member(store, &group_name("ops"), principal, &change_at(now))
            .await
            .expect("add");
        store
            .attach_to(principal, &policy_name("Read"), &change_at(now))
            .await
            .expect("attach");
    }
    let deleted = Change::new(
        &Actor::user(Uuid::now_v7()),
        Action::new("identity:DeleteServiceAccount"),
        format!("urn:bento::identity:service-account/{gone}"),
        now + TimeDelta::seconds(1),
    )
    .principal(gone);
    let before = recorded(store, &ChangeFilter::default()).await.len();

    assert!(store.forget(gone, &deleted).await.expect("forget"));
    assert!(
        !store
            .forget(gone, &change())
            .await
            .expect("forgetting twice changes nothing")
    );
    let taken = store
        .forget(kept, &deleted)
        .await
        .expect_err("a record whose id is taken");

    assert_eq!(taken.code(), "internal");
    let changes = recorded(store, &ChangeFilter::default()).await;
    assert_eq!(changes.len(), before + 1, "one record for all it held");
    assert_eq!(changes[0], deleted, "the record comes back as given");
    let held = |principal| async move {
        store
            .policies_for(Some(principal), &RoleName::authenticated())
            .await
            .expect("policies for")
    };
    let after = held(gone).await;
    assert!(after.groups.is_empty(), "{after:?}");
    assert_eq!(after.roles, [RoleName::authenticated()]);
    assert!(after.policies.is_empty());
    let other = held(kept).await;
    assert_eq!(other.groups, [group_name("ops")], "the others keep theirs");
    assert_eq!(other.roles.len(), 2);
    assert_eq!(other.policies.len(), 1);
}

fn of_a_principal(id: Uuid) -> EmptyHolder {
    EmptyHolder::Principal {
        row: id,
        who: Some(id),
    }
}

/// Only what does not count is emptied: whoever may change what counts asks
/// over the API. What happens to a row that does not is told by the tests of
/// signatures, since none is ever wrong in memory.
async fn what_counts_is_not_cleared(store: &dyn AccessStore) {
    save_roles(store, &["support"]).await;
    save_groups(store, &["ops"]).await;
    let holder = Uuid::now_v7();
    let ops = GroupRepository::find(store, &group_name("ops")).await;
    let ops = ops.expect("find").expect("the group");
    let support = RoleRepository::find(store, &role_name("support")).await;
    let support = support.expect("find").expect("the role");
    store
        .assign(holder, support.name(), &change())
        .await
        .expect("assign");
    let before = recorded(store, &ChangeFilter::default()).await.len();

    let missing = Role::create(role_name("missing"), "").expect("a role");
    for (holder, code) in [
        (of_a_principal(holder), "access.row_counts"),
        (EmptyHolder::Role(support), "access.row_counts"),
        (EmptyHolder::Group(ops), "access.row_counts"),
        (of_a_principal(Uuid::now_v7()), "access.no_such_row"),
        (EmptyHolder::Role(missing), "access.no_such_row"),
    ] {
        let found = store.find_broken(holder.id()).await;
        assert_eq!(found.expect_err("it is not broken").code(), code);
        let cleared = store.clear(&holder, &change()).await;
        assert_eq!(cleared.expect_err("it is not broken").code(), code);
    }
    let nobody = HolderId::Group(GroupId::from_uuid(Uuid::now_v7()));
    let found = store.find_broken(nobody).await;
    assert_eq!(found.expect_err("none").code(), "access.no_such_row");

    let roles = store.roles_of(holder).await.expect("its roles");
    assert_eq!(roles.len(), 1, "it has what it had");
    let after = recorded(store, &ChangeFilter::default()).await.len();
    assert_eq!(after, before, "and nothing is recorded");
}

/// A role, a policy or a group that is taken away from someone, or deleted,
/// was there a moment before, when it was looked up. Whoever is told that
/// somebody no longer has it, while it is only not to be found, would leave
/// them with it.
async fn what_is_gone_is_not_taken_for_what_someone_lacks(store: &dyn AccessStore) {
    save_roles(store, &["support"]).await;
    save_policies(store, &["Read"]).await;
    save_groups(store, &["ops"]).await;
    let (support, read, ops) = (role_name("support"), policy_name("Read"), group_name("ops"));
    let (wizard, magic, nobody) = (
        role_name("wizard"),
        policy_name("Magic"),
        group_name("nobody"),
    );
    let (ada, change) = (Uuid::now_v7(), &change());
    let before = recorded(store, &ChangeFilter::default()).await;

    for (what, lacks) in [
        ("a role", store.revoke(ada, &support, change).await),
        ("a policy", store.detach_from(ada, &read, change).await),
        ("a role's", store.detach(&support, &read, change).await),
        ("a group", store.remove_member(&ops, ada, change).await),
        ("a group's", store.revoke_role(&ops, &support, change).await),
        ("theirs", store.detach_policy(&ops, &read, change).await),
    ] {
        assert!(!lacks.expect(what), "{what}: it is not on the list");
    }
    for (what, gone) in [
        ("a role", store.revoke(ada, &wizard, change).await),
        ("a policy", store.detach_from(ada, &magic, change).await),
        ("of a role", store.detach(&wizard, &read, change).await),
        ("off a role", store.detach(&support, &magic, change).await),
        ("a group", store.remove_member(&nobody, ada, change).await),
        ("of one", store.revoke_role(&nobody, &support, change).await),
        ("its role", store.revoke_role(&ops, &wizard, change).await),
        ("off one", store.detach_policy(&nobody, &read, change).await),
        (
            "its policy",
            store.detach_policy(&ops, &magic, change).await,
        ),
        (
            "the role",
            RoleRepository::delete(store, &wizard, change).await,
        ),
        (
            "the policy",
            PolicyRepository::delete(store, &magic, change).await,
        ),
        (
            "the group",
            GroupRepository::delete(store, &nobody, change).await,
        ),
    ] {
        let gone = gone.expect_err(what);
        assert_eq!(gone.code(), "access.changed_concurrently", "{what}");
    }
    assert_eq!(recorded(store, &ChangeFilter::default()).await, before);
}

/// How a start tells a built-in that is new from one that is gone: by whether
/// the system ever made one of its name, or changed what it says. Nothing else
/// that is done with it counts, nor what an admin does, nor what is done to
/// another, and no deletion makes it new again.
async fn the_records_say_whether_a_start_ever_made_a_role_or_policy(store: &dyn AccessStore) {
    let (support, read) = (role_name("support"), policy_name("Read"));
    let urns = [
        "urn:bento::access:role/support",
        "urn:bento::access:policy/Read",
    ];
    let [support_urn, read_urn] = urns;
    let made = |by: &Actor, action: &'static str, resource: &str| {
        Change::new(by, Action::new(action), resource, SystemClock.now())
    };
    let installed = async || {
        let mut installed = Vec::new();
        for urn in urns {
            installed.push(store.was_ever_installed(urn).await.expect(urn));
        }
        installed
    };
    let delete_both = async |by: &Actor| {
        let deleted = made(by, "access:DeleteRole", support_urn);
        let deleted = RoleRepository::delete(store, &support, &deleted).await;
        assert!(deleted.expect("delete"));
        let deleted = made(by, "access:DeletePolicy", read_urn);
        let deleted = PolicyRepository::delete(store, &read, &deleted).await;
        assert!(deleted.expect("delete"));
    };
    let (system, admin) = (Actor::system(), Actor::user(Uuid::now_v7()));
    let role = Role::create(support.clone(), "").expect("a role");
    let policy = policy("Read", "orders:GetOrder");
    assert_eq!(installed().await, [false, false]);

    // An admin makes both. Nothing that the system does with them makes them
    // its own: it attaches the one to the other, as an operator's command
    // does, and deletes both.
    let put = made(&admin, "access:PutRole", support_urn);
    let put = RoleRepository::save(store, &role, &put).await;
    put.expect("save");
    let put = made(&admin, "access:PutPolicy", read_urn);
    let put = PolicyRepository::save(store, &policy, &put).await;
    put.expect("save");
    let attached = made(&system, "access:AttachRolePolicy", support_urn).related(read_urn);
    let attached = store.attach(&support, &read, &attached).await;
    assert!(attached.expect("attach"));
    delete_both(&system).await;
    assert_eq!(installed().await, [false, false]);

    // The system makes one, and then the other: each says so for good.
    let put = made(&system, "access:PutPolicy", read_urn);
    let put = PolicyRepository::save(store, &policy, &put).await;
    put.expect("save");
    assert_eq!(installed().await, [false, true]);
    let put = made(&system, "access:PutRole", support_urn);
    let put = RoleRepository::save(store, &role, &put).await;
    put.expect("save");
    assert_eq!(installed().await, [true, true]);
    delete_both(&admin).await;
    assert_eq!(installed().await, [true, true]);
}

async fn a_role_is_installed_with_its_policies_or_not_at_all(store: &dyn AccessStore) {
    save_policies(store, &["Read", "Write"]).await;
    let (read, write, missing) = (
        policy_name("Read"),
        policy_name("Write"),
        policy_name("Missing"),
    );
    let now = SystemClock.now();

    let broken = Role::built_in(role_name("auditor"), "Reads everything.", 1);
    assert_eq!(
        RoleRepository::install(store, &broken, &[read.clone(), missing], &change_at(now))
            .await
            .expect_err("a policy that does not exist")
            .code(),
        "access.unknown_policy"
    );
    assert!(
        RoleRepository::find(store, broken.name())
            .await
            .expect("find")
            .is_none(),
        "nothing is left of a failed install"
    );

    let auditor = Role::built_in(role_name("auditor"), "Reads everything.", 1);
    RoleRepository::install(
        store,
        &auditor,
        &[read.clone(), write.clone()],
        &change_at(now),
    )
    .await
    .expect("install");
    let stored = RoleRepository::find(store, auditor.name())
        .await
        .expect("find")
        .expect("installed");
    assert!(stored.is_built_in());
    assert_eq!(stored.policies(), [read, write]);
}

/// An install only creates (ADR 0122). Another server that starts at the
/// same moment takes a built-in's name and its id, which comes from the name,
/// an admin the name alone, and a row renamed by hand keeps the id alone.
/// Each time the install is refused, and leaves what is stored as it was,
/// attachments included, with no record.
async fn an_install_is_refused_once_its_name_or_its_id_is_taken(store: &dyn AccessStore) {
    save_roles(store, &["support"]).await;
    save_policies(store, &["Read", "Write"]).await;
    let (support, read, write) = (
        role_name("support"),
        policy_name("Read"),
        policy_name("Write"),
    );
    let now = SystemClock.now();
    let document = policy("Any", "orders:GetOrder").document().clone();
    let reports = |description: &str, revision| {
        let name = policy_name("Reports");
        Policy::built_in(name, description, document.clone(), revision, now)
            .expect("a valid policy")
    };
    let auditor =
        |description: &str, revision| Role::built_in(role_name("auditor"), description, revision);
    PolicyRepository::install(store, &reports("First.", 1), &[], &change())
        .await
        .expect("install");
    RoleRepository::install(store, &auditor("First.", 1), &[read], &change())
        .await
        .expect("install");
    let everything = ChangeFilter::default();
    let stored = || async {
        (
            RoleRepository::list(store).await.expect("list"),
            PolicyRepository::list(store).await.expect("list"),
            recorded(store, &everything).await,
        )
    };
    let before = stored().await;

    for taken in [
        reports("Second.", 2),
        policy("Reports", "orders:*"),
        Policy::restore(
            reports("", 1).id(),
            policy_name("Renamed"),
            "Second.".to_owned(),
            document.clone(),
            true,
            Some(2),
            now,
            now,
        ),
    ] {
        let roles = std::slice::from_ref(&support);
        let err = PolicyRepository::install(store, &taken, roles, &change())
            .await
            .expect_err("its name or its id is taken");
        assert_eq!(err.code(), "access.changed_concurrently", "{err:?}");
    }
    for taken in [
        auditor("Second.", 2),
        Role::create(role_name("auditor"), "Second.").expect("a role"),
        Role::restore(
            auditor("", 1).id(),
            role_name("renamed"),
            "Second.".to_owned(),
            true,
            Some(2),
            Vec::new(),
        ),
    ] {
        let policies = std::slice::from_ref(&write);
        let err = RoleRepository::install(store, &taken, policies, &change())
            .await
            .expect_err("its name or its id is taken");
        assert_eq!(err.code(), "access.changed_concurrently", "{err:?}");
    }

    assert_eq!(stored().await, before);
}

/// A sync changes the built-in that was read, and creates nothing (ADR
/// 0122): another server may have retired it since, and an admin may have
/// made one of its name after that. Each time it is refused, and leaves what
/// is stored as it was, with no record.
async fn a_sync_changes_only_the_built_in_that_was_read(store: &dyn AccessStore) {
    let reports = built_in_policy("Reports", 1);
    let auditor = Role::built_in(role_name("auditor"), "Built in.", 1);
    // As a start that read them at revision 1 would write them.
    let later = reports.created_at() + TimeDelta::seconds(5);
    let mut synced_policy = reports.clone();
    let document = policy("Any", "orders:*").document().clone();
    synced_policy.sync_built_in("Synced.", document, 2, later);
    let mut synced_role = auditor.clone();
    synced_role.sync_built_in(Some("Synced."), 2);
    let everything = ChangeFilter::default();
    let stored = || async {
        (
            RoleRepository::list(store).await.expect("list"),
            PolicyRepository::list(store).await.expect("list"),
            recorded(store, &everything).await,
        )
    };
    let check_that_both_are_refused = |why: &'static str| {
        let (synced_policy, synced_role) = (&synced_policy, &synced_role);
        async move {
            let before = stored().await;
            for refused in [
                PolicyRepository::sync(store, synced_policy, &change()).await,
                RoleRepository::sync(store, synced_role, &change()).await,
            ] {
                let err = refused.expect_err(why);
                assert_eq!(err.code(), "access.changed_concurrently", "{why}: {err:?}");
            }
            assert_eq!(stored().await, before, "{why}");
        }
    };

    check_that_both_are_refused("it is gone").await;

    // As it was read: it changes, and keeps its attachments and the time of
    // its creation, whatever the caller says that was.
    PolicyRepository::install(store, &reports, &[], &change())
        .await
        .expect("install");
    let attached = [reports.name().clone()];
    RoleRepository::install(store, &auditor, &attached, &change())
        .await
        .expect("install");
    let of_policy = change_at(later);
    let of_role = change_at(later + TimeDelta::seconds(1));
    let mistaken = Policy::restore(
        synced_policy.id(),
        synced_policy.name().clone(),
        synced_policy.description().to_owned(),
        synced_policy.document().clone(),
        true,
        synced_policy.built_in_revision(),
        later,
        later,
    );
    PolicyRepository::sync(store, &mistaken, &of_policy)
        .await
        .expect("sync");
    RoleRepository::sync(store, &synced_role, &of_role)
        .await
        .expect("sync");
    let (roles, policies, records) = stored().await;
    assert_eq!(policies, [synced_policy.clone()]);
    let [role] = &roles[..] else {
        panic!("one role: {roles:?}");
    };
    assert_eq!(
        (role.description(), role.built_in_revision()),
        ("Synced.", Some(2))
    );
    assert_eq!(role.policies(), attached);
    assert_eq!(records[..2], [of_role, of_policy], "one record for each");

    // Retired since, and made again under another id: only SQL can do that.
    assert!(
        store
            .retire(reports.name(), 2, &change())
            .await
            .expect("retire")
    );
    RoleRepository::delete(store, auditor.name(), &change())
        .await
        .expect("delete");
    let other_policy = Policy::restore(
        policy("Any", "orders:*").id(),
        reports.name().clone(),
        String::new(),
        reports.document().clone(),
        true,
        Some(1),
        later,
        later,
    );
    let other_role = Role::restore(
        Role::create(role_name("any"), "").expect("a role").id(),
        auditor.name().clone(),
        String::new(),
        true,
        Some(1),
        Vec::new(),
    );
    PolicyRepository::install(store, &other_policy, &[], &change())
        .await
        .expect("install");
    RoleRepository::install(store, &other_role, &[], &change())
        .await
        .expect("install");
    check_that_both_are_refused("another id holds the name").await;
    // Nor is that other row written as the built-in, where a start read it.
    let before = stored().await;
    for refused in [
        PolicyRepository::sync(store, &other_policy, &change()).await,
        RoleRepository::sync(store, &other_role, &change()).await,
    ] {
        let err = refused.expect_err("it is another one");
        assert_eq!(err.code(), "access.name_taken", "{err:?}");
    }
    assert_eq!(stored().await, before, "nothing changed");

    // Retired, which leaves an ordinary role with the id that was read.
    PolicyRepository::delete(store, reports.name(), &change())
        .await
        .expect("delete");
    RoleRepository::delete(store, auditor.name(), &change())
        .await
        .expect("delete");
    let ordinary = |policy: &Policy| {
        Policy::restore(
            policy.id(),
            policy.name().clone(),
            "Ours.".to_owned(),
            policy.document().clone(),
            false,
            Some(1),
            later,
            later,
        )
    };
    PolicyRepository::save(store, &ordinary(&reports), &change())
        .await
        .expect("save");
    let mut retired = auditor.clone();
    retired.sync_built_in(None, 1);
    RoleRepository::save(store, &retired, &change())
        .await
        .expect("save");
    check_that_both_are_refused("it is ordinary now").await;
}

/// A retirement deletes the built-in that the code retires (ADR 0122), and
/// neither an admin's policy of that name, made once another server had
/// retired the built-in, nor one that a later release ships again, nor another
/// row that somebody gave the name.
async fn a_retirement_deletes_only_what_is_still_built_in(store: &dyn AccessStore) {
    save_roles(store, &["support"]).await;
    save_policies(store, &["Ours"]).await;
    let before_revisions = built_in_policy("BeforeRevisions", 1);
    let before_revisions = Policy::restore(
        before_revisions.id(),
        before_revisions.name().clone(),
        String::new(),
        before_revisions.document().clone(),
        true,
        None,
        before_revisions.created_at(),
        before_revisions.updated_at(),
    );
    let support = role_name("support");
    // Only SQL gives another row such a name, and marks it as built in.
    let another = built_in_policy("Another", 1);
    let another = Policy::restore(
        policy("Any", "orders:*").id(),
        another.name().clone(),
        String::new(),
        another.document().clone(),
        true,
        Some(1),
        another.created_at(),
        another.updated_at(),
    );
    for policy in [built_in_policy("Again", 3), before_revisions, another] {
        PolicyRepository::install(store, &policy, &[], &change())
            .await
            .expect("install");
    }
    for name in ["Again", "BeforeRevisions", "Ours", "Another"] {
        store
            .attach(&support, &policy_name(name), &change())
            .await
            .expect("attach");
    }
    let everything = ChangeFilter::default();
    let stored = || async {
        (
            RoleRepository::list(store).await.expect("list"),
            PolicyRepository::list(store).await.expect("list"),
            recorded(store, &everything).await,
        )
    };
    let retire = |name: &'static str, revision| async move {
        store
            .retire(&policy_name(name), revision, &change())
            .await
            .expect("retire")
    };
    let before = stored().await;

    for (name, revision) in [("Ours", 3), ("Again", 2), ("Another", 3), ("Missing", 3)] {
        assert!(!retire(name, revision).await, "{name}");
    }
    assert_eq!(stored().await, before, "with their attachments, unrecorded");

    // Up to its own revision, and up to any, as for a module that is gone.
    for (name, revision) in [("Again", 3), ("BeforeRevisions", u32::MAX)] {
        assert!(retire(name, revision).await, "{name}");
    }
    let (roles, policies, records) = stored().await;
    let left = ["Another", "Ours"].map(policy_name);
    assert_eq!(roles[0].policies(), left);
    assert_eq!(policies.len(), left.len());
    assert_eq!(records.len(), before.2.len() + 2, "one record for each");
}

/// Each built-in records the revision of the built-ins that wrote it, read
/// back wherever it is read from. What a later revision wrote, an earlier
/// one cannot overwrite, even when both builds read it before either
/// writes: an older release, during a rollout or after a rollback, leaves a
/// newer one's built-ins as they are.
async fn what_a_later_revision_of_the_built_ins_wrote_stays(store: &dyn AccessStore) {
    let document = |action: &str| {
        PolicyDocument::from_value(&json!({
            "Statement": { "Effect": "Allow", "Action": action, "Resource": "*" }
        }))
        .expect("a valid document")
    };
    let now = SystemClock.now();
    let built_in = |revision, action: &str| {
        Policy::built_in(
            policy_name("Reports"),
            &format!("Revision {revision}."),
            document(action),
            revision,
            now,
        )
        .expect("a valid policy")
    };
    let support = |revision| Role::built_in(role_name("support"), "Support staff.", revision);
    PolicyRepository::install(store, &built_in(1, "orders:GetOrder"), &[], &change())
        .await
        .expect("install");
    RoleRepository::install(store, &support(1), &[], &change_at(now))
        .await
        .expect("install");
    // Read by an older build before the newer one wrote.
    let mut older_policy = PolicyRepository::find(store, &policy_name("Reports"))
        .await
        .expect("find")
        .expect("installed");
    let mut older_role = RoleRepository::find(store, &role_name("support"))
        .await
        .expect("find")
        .expect("installed");
    assert_eq!(
        (
            older_policy.built_in_revision(),
            older_role.built_in_revision()
        ),
        (Some(1), Some(1))
    );

    let newer = built_in(3, "orders:*");
    PolicyRepository::sync(store, &newer, &change())
        .await
        .expect("a later revision writes");
    RoleRepository::sync(store, &support(3), &change())
        .await
        .expect("a later revision writes");
    let synced = older_policy.sync_built_in("Revision 2.", document("*"), 2, now);
    assert_eq!(synced, Synced::Changed, "as it read it");
    let mut retired = older_role.clone();
    retired.sync_built_in(None, 2);
    older_role.sync_built_in(Some("Older staff."), 2);

    let everything = ChangeFilter::default();
    let before = recorded(store, &everything).await;
    for refused in [
        PolicyRepository::sync(store, &older_policy, &change()).await,
        PolicyRepository::save(store, &older_policy, &change()).await,
        RoleRepository::sync(store, &older_role, &change()).await,
        RoleRepository::sync(store, &retired, &change()).await,
        RoleRepository::save(store, &older_role, &change()).await,
        RoleRepository::save(store, &retired, &change()).await,
        RoleRepository::install(store, &older_role, &[], &change_at(now)).await,
    ] {
        assert_eq!(
            refused.expect_err("written by a later revision").code(),
            "access.changed_concurrently"
        );
    }
    assert_eq!(
        recorded(store, &everything).await,
        before,
        "a write that a later revision refused records nothing"
    );
    let kept = PolicyRepository::find(store, newer.name())
        .await
        .expect("find")
        .expect("kept");
    assert_eq!(kept, newer);
    assert_eq!(kept.built_in_revision(), Some(3));
    store
        .attach(&role_name("support"), newer.name(), &change_at(now))
        .await
        .expect("attach");
    let caller = store
        .policies_for(None, &role_name("support"))
        .await
        .expect("policies for");
    assert_eq!(caller.policies, [Arc::new(newer)]);
    let role = RoleRepository::find(store, &role_name("support"))
        .await
        .expect("find")
        .expect("kept");
    assert_eq!(
        (
            role.description(),
            role.is_built_in(),
            role.built_in_revision()
        ),
        ("Support staff.", true, Some(3))
    );

    // The same revision, or a later one, writes; and so does an admin, over
    // what admins made.
    PolicyRepository::sync(store, &built_in(3, "orders:*"), &change())
        .await
        .expect("the same revision");
    let mut later = role.clone();
    later.sync_built_in(None, 4);
    RoleRepository::sync(store, &later, &change())
        .await
        .expect("a later revision retires it");
    let kept = RoleRepository::find(store, &role_name("support"))
        .await
        .expect("find")
        .expect("kept");
    assert_eq!(
        (kept.is_built_in(), kept.built_in_revision()),
        (false, Some(4)),
        "a retired role keeps the revision that retired it"
    );
    let mut ours = policy("Team", "orders:GetOrder");
    PolicyRepository::save(store, &ours, &change())
        .await
        .expect("save");
    ours.revise("Revised.", document("orders:*"), now)
        .expect("revise");
    PolicyRepository::save(store, &ours, &change())
        .await
        .expect("an admin's policy records no revision");
    assert_eq!(
        PolicyRepository::find(store, ours.name())
            .await
            .expect("find"),
        Some(ours)
    );
}

/// A write and its record are saved together (ADR 0041): a write that
/// changes something records its change as given; one that changes
/// nothing, or fails, records nothing; and one whose record cannot be saved
/// does not happen.
async fn a_write_and_its_record_are_saved_together(store: &dyn AccessStore) {
    save_roles(store, &["support"]).await;
    let everything = ChangeFilter::default();
    let before = recorded(store, &everything).await.len();
    let (admin, ada, bob) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let support = role_name("support");
    let given = Change::new(
        &Actor::user(admin),
        Action::new("access:AssignRole"),
        "urn:bento::access:role/support",
        SystemClock.now(),
    )
    .related("urn:bento::access:group/ops")
    .principal(ada);

    assert!(store.assign(ada, &support, &given).await.expect("assign"));
    assert!(
        !store
            .assign(ada, &support, &change())
            .await
            .expect("assigning twice changes nothing")
    );
    let unknown = store
        .assign(ada, &role_name("wizard"), &change())
        .await
        .expect_err("no such role");
    PolicyRepository::save(store, &policy("Read", "orders:GetOrder"), &change())
        .await
        .expect("save");
    assert!(
        store
            .attach(&support, &policy_name("Read"), &change())
            .await
            .expect("attach")
    );
    let in_use = PolicyRepository::delete(store, &policy_name("Read"), &change())
        .await
        .expect_err("attached");
    let gone = RoleRepository::delete(store, &role_name("nobody"), &change())
        .await
        .expect_err("no such role");
    let taken = store
        .assign(bob, &support, &given)
        .await
        .expect_err("a record whose id is taken");

    assert_eq!(unknown.code(), "access.unknown_role");
    assert_eq!(gone.code(), "access.changed_concurrently");
    assert_eq!(in_use.code(), "access.policy_in_use");
    assert_eq!(taken.code(), "internal");
    assert!(
        store.roles_of(bob).await.expect("roles of").is_empty(),
        "the write whose record failed was undone"
    );
    let changes = recorded(store, &everything).await;
    assert_eq!(
        changes.len(),
        before + 3,
        "the assignment, the policy and the attachment"
    );
    assert_eq!(changes[2], given, "the record comes back as given");
}

/// Changes are listed the newest first, a page at a time both ways, and
/// narrowed by who made them, whom they gave something to or took it from,
/// and what they acted on or linked.
async fn lists_changes_newest_first_narrowed_and_paged(store: &dyn AccessStore) {
    let now = SystemClock.now();
    let earlier = now - TimeDelta::hours(1);
    for name in ["support", "billing"] {
        let role = Role::create(role_name(name), "").expect("a role");
        RoleRepository::save(store, &role, &change_at(earlier))
            .await
            .expect("save");
    }
    PolicyRepository::save(
        store,
        &policy("Read", "orders:GetOrder"),
        &change_at(earlier),
    )
    .await
    .expect("save");
    let (admin, robot, ada, bob) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    let (by_admin, by_robot) = (Actor::user(admin), Actor::service_account(robot));
    let made = |actor: &Actor, action: &'static str, resource: &str, minutes_ago: i64| {
        Change::new(
            actor,
            Action::new(action),
            resource,
            now - TimeDelta::minutes(minutes_ago),
        )
    };
    let (support, billing, read) = (
        role_name("support"),
        role_name("billing"),
        policy_name("Read"),
    );
    let (support_urn, billing_urn, read_urn) = (
        "urn:bento::access:role/support",
        "urn:bento::access:role/billing",
        "urn:bento::access:policy/Read",
    );
    let ada_urn = format!("urn:bento::users:user/{ada}");
    let c1 = made(&by_admin, "access:AssignRole", support_urn, 4).principal(ada);
    let c2 = made(&by_robot, "access:AttachRolePolicy", billing_urn, 3).related(read_urn);
    let c3 = made(&by_admin, "access:AttachUserPolicy", &ada_urn, 2)
        .related(read_urn)
        .principal(ada);
    let c4 = made(&by_admin, "access:RevokeRole", support_urn, 1).principal(ada);
    let c5 = made(&by_admin, "access:AssignRole", billing_urn, 0).principal(bob);
    assert!(store.assign(ada, &support, &c1).await.expect("assign"));
    assert!(store.attach(&billing, &read, &c2).await.expect("attach"));
    assert!(store.attach_to(ada, &read, &c3).await.expect("attach"));
    assert!(store.revoke(ada, &support, &c4).await.expect("revoke"));
    assert!(store.assign(bob, &billing, &c5).await.expect("assign"));
    let ids = |changes: &[Change]| changes.iter().map(|change| change.id).collect::<Vec<_>>();
    let narrowed = |actor, principal, resource: Option<&str>| ChangeFilter {
        actor,
        principal,
        resource: resource.map(ToOwned::to_owned),
    };

    let everything = recorded(store, &ChangeFilter::default()).await;
    assert_eq!(everything.len(), 8, "the two roles, the policy, and five");
    assert_eq!(ids(&everything[..5]), [c5.id, c4.id, c3.id, c2.id, c1.id]);
    for (filter, expected) in [
        (
            narrowed(Some(admin), None, None),
            vec![c5.id, c4.id, c3.id, c1.id],
        ),
        (narrowed(Some(robot), None, None), vec![c2.id]),
        (narrowed(None, Some(ada), None), vec![c4.id, c3.id, c1.id]),
        (narrowed(None, None, Some(support_urn)), vec![c4.id, c1.id]),
        (narrowed(None, None, Some(read_urn)), vec![c3.id, c2.id]),
        (narrowed(None, None, Some(ada_urn.as_str())), vec![c3.id]),
        (narrowed(Some(admin), None, Some(read_urn)), vec![c3.id]),
        (narrowed(Some(admin), Some(bob), None), vec![c5.id]),
        (narrowed(Some(Uuid::now_v7()), None, None), vec![]),
        // Postgres holds no NUL in a text, and refuses one that is bound.
        (narrowed(None, None, Some("a\0b")), vec![]),
    ] {
        assert_eq!(ids(&recorded(store, &filter).await), expected, "{filter:?}");
    }

    let admins = narrowed(Some(admin), None, None);
    let first = ChangeLog::list(store, &admins, PageRequest::first(2).expect("a page"))
        .await
        .expect("a page");
    let second = ChangeLog::list(
        store,
        &admins,
        PageRequest::after(first.next_cursor().expect("more").clone(), 2).expect("a page"),
    )
    .await
    .expect("a page");
    let back = ChangeLog::list(
        store,
        &admins,
        PageRequest::before(second.previous_cursor().expect("before").clone(), 2).expect("a page"),
    )
    .await
    .expect("a page");

    assert_eq!(ids(first.items()), [c5.id, c4.id]);
    assert_eq!(ids(second.items()), [c3.id, c1.id]);
    assert_eq!(second.next_cursor(), None, "the last page");
    assert_eq!(back, first, "the same page, cursors included");
    assert_eq!(
        listed(store, &admins, PageRequest::last(1).expect("a page")).await,
        [c1],
        "the oldest"
    );
}

/// A client can make up a cursor, with a time that Postgres refuses: one
/// from before 4714 BC. No change was made before it. Every module reads its
/// records of changes in the same way, with
/// `platform::database::list_changes`.
async fn a_cursor_from_before_4714_bc_is_older_than_every_change(store: &dyn AccessStore) {
    let now = SystemClock.now();
    // In the list's order: the newest first.
    let mut all = Vec::new();
    for (name, minutes_ago) in [("support", 0), ("billing", 1), ("ops", 2)] {
        let role = Role::create(role_name(name), "").expect("a role");
        let saved = change_at(now - TimeDelta::minutes(minutes_ago));
        RoleRepository::save(store, &role, &saved)
            .await
            .expect("save");
        all.push(saved);
    }
    let cursor = TimeAndId::new(Timestamp::MIN, Uuid::nil()).to_cursor();
    let page = |request: Result<PageRequest, AppError>| async {
        ChangeLog::list(
            store,
            &ChangeFilter::default(),
            request.expect("a valid page"),
        )
        .await
        .expect("the changes")
    };

    let after = page(PageRequest::after(cursor.clone(), 2)).await;
    assert!(after.items().is_empty() && !after.has_next());

    let before = page(PageRequest::before(cursor, 2)).await;
    assert_eq!(before.items(), &all[1..], "the oldest");
    assert!(before.has_previous(), "newer ones come before them");
}

/// Whoever looks at what is stored sees every policy, role and group, and
/// each principal that was given one of those they ask about, with all that
/// it was given.
async fn what_is_stored_shows_who_holds_what(store: &dyn AccessStore) {
    let all = async || store.all().await.expect("what is stored");
    let holders = async |roles: &[Uuid], groups: &[Uuid], policies: &[Uuid]| {
        let holders = store.holders(roles, groups, policies).await;
        holders.expect("who holds it")
    };
    assert!(all().await.policies.is_empty());
    assert_eq!(holders(&[], &[], &[]).await, []);
    save_policies(store, &["Reading", "Everything"]).await;
    save_roles(store, &["reader", "admin"]).await;
    save_groups(store, &["staff", "empty"]).await;
    for (role, policy) in [("admin", "Everything"), ("reader", "Reading")] {
        store
            .attach(&role_name(role), &policy_name(policy), &change())
            .await
            .expect("attach the policy to the role");
    }
    let staff = group_name("staff");
    store
        .assign_role(&staff, &role_name("reader"), &change())
        .await
        .expect("give the group the role");
    store
        .attach_policy(&staff, &policy_name("Everything"), &change())
        .await
        .expect("attach the policy to the group");
    let [admin, member, holder, reader] = [1, 2, 3, 4].map(Uuid::from_u128);
    for (principal, role) in [
        (reader, "reader"),
        (admin, "admin"),
        (admin, "reader"),
        (holder, "reader"),
    ] {
        store
            .assign(principal, &role_name(role), &change())
            .await
            .expect("give the role");
    }
    store
        .add_member(&staff, member, &change())
        .await
        .expect("add the member");
    store
        .attach_to(holder, &policy_name("Everything"), &change())
        .await
        .expect("attach the policy");

    let stored = all().await;

    let policy = |name: &str| {
        let policy = stored.policies.iter().find(|policy| policy.name == name);
        policy.expect("the policy").id
    };
    let (reading, everything) = (policy("Reading"), policy("Everything"));
    let named = |holds: &[Holds]| -> Vec<_> {
        let each = holds.iter();
        each.map(|holds| (holds.name.clone(), holds.id)).collect()
    };
    let names: Vec<_> = stored.policies.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Everything", "Reading"], "by name");
    assert!(stored.policies.iter().all(|policy| {
        policy.standing == Standing::Counts
            && policy.document.as_ref().is_some_and(|document| {
                document.to_value()["Statement"][0]["Action"] == json!("orders:GetOrder")
            })
    }));
    let roles = named(&stored.roles);
    let [(first, admin_role), (second, reader_role)] = &roles[..] else {
        panic!("two roles: {roles:?}");
    };
    assert_eq!([first.as_str(), second], ["admin", "reader"], "by name");
    assert_eq!(stored.roles[0].policies, [everything]);
    assert_eq!(stored.roles[1].policies, [reading]);
    let groups = named(&stored.groups);
    let [(first, _), (second, staff)] = &groups[..] else {
        panic!("two groups: {groups:?}");
    };
    assert_eq!([first.as_str(), second], ["empty", "staff"], "by name");
    assert_eq!(stored.groups[1].roles, [*reader_role]);
    assert_eq!(stored.groups[1].policies, [everything]);

    let held = |id: Uuid, roles: &[Uuid], groups: &[Uuid], policies: &[Uuid]| {
        let mut roles = roles.to_vec();
        roles.sort_unstable();
        Holds {
            id,
            name: String::new(),
            roles,
            groups: groups.to_vec(),
            policies: policies.to_vec(),
            standing: Standing::Counts,
        }
    };
    let admin = held(admin, &[*admin_role, *reader_role], &[], &[]);
    let member = held(member, &[], &[*staff], &[]);
    let holder = held(holder, &[*reader_role], &[], &[everything]);
    let reader = held(reader, &[*reader_role], &[], &[]);
    for (roles, groups, policies, expected) in [
        (vec![*admin_role], vec![], vec![], vec![&admin]),
        (
            vec![*reader_role],
            vec![],
            vec![],
            // Not the member, whose group has the role.
            vec![&admin, &holder, &reader],
        ),
        (vec![], vec![*staff], vec![], vec![&member]),
        (vec![], vec![], vec![everything], vec![&holder]),
        (
            vec![*admin_role],
            vec![*staff],
            vec![everything],
            vec![&admin, &member, &holder],
        ),
        (vec![everything], vec![*admin_role], vec![*staff], vec![]),
    ] {
        let found = holders(&roles, &groups, &policies).await;
        assert_eq!(found.iter().collect::<Vec<_>>(), expected);
    }
}
