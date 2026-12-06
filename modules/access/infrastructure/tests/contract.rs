//! The contract of the access ports, run against both adapters: the
//! in-memory store, and `PgAccessStore` against a real database (ignored by
//! default; see `modules/users/infrastructure/tests/contract.rs`). Passing
//! both shows that the adapters can replace each other.

use access_domain::{
    CallerPolicies, GrantRepository, Group, GroupName, GroupRepository, Member, Policy,
    PolicyDocument, PolicyName, PolicyRepository, PolicySource, Role, RoleId, RoleName,
    RoleRepository, Synced,
};
use access_infrastructure::{InMemoryAccessStore, PgAccessStore};
use chrono::TimeDelta;
use kernel::{AppError, Clock, PageRequest, SystemClock, TimeAndId};
use platform::testing::with_read_only_reader;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

kernel::contract_tests! {
    checks: [
        policies_round_trip,
        ids_last_and_a_name_has_one,
        roles_and_attachments,
        assignments,
        the_policies_of_a_caller,
        groups_with_roles_and_policies,
        pages_through_group_members_both_ways,
        policies_attached_to_a_principal,
        a_retired_policy_leaves_every_attachment,
        a_role_is_installed_with_its_policies_or_not_at_all,
        what_a_later_revision_of_the_built_ins_wrote_stays,
        what_groups_and_principal_policies_give_a_caller,
        forgetting_a_principal_takes_away_what_it_was_given,
    ];

    #[tokio::test]
    in_memory() => InMemoryAccessStore::default();

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    postgres(pool: PgPool) => PgAccessStore::new(with_read_only_reader(pool));
}

/// The five ports, which both adapters implement on one store.
trait AccessStore:
    PolicyRepository + RoleRepository + GroupRepository + GrantRepository + PolicySource
{
}
impl<T> AccessStore for T where
    T: PolicyRepository + RoleRepository + GroupRepository + GrantRepository + PolicySource
{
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
        GroupRepository::save(store, &group)
            .await
            .expect("save the group");
    }
}

async fn save_policies(store: &dyn PolicyRepository, names: &[&str]) {
    for name in names {
        PolicyRepository::save(store, &policy(name, "orders:GetOrder"))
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

async fn save_roles(store: &dyn RoleRepository, names: &[&str]) {
    for name in names {
        let (name, description) = (role_name(name), format!("The {name} role."));
        let role = if name.is_implicit() {
            Role::built_in(name, &description, 1)
        } else {
            Role::create(name, &description).expect("a role")
        };
        RoleRepository::save(store, &role)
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
    PolicyRepository::save(store, &edge)
        .await
        .expect("save boundary policy");
    assert_eq!(
        PolicyRepository::find(store, edge.name())
            .await
            .expect("reload boundary policy")
            .as_ref(),
        Some(&edge)
    );
    PolicyRepository::delete(store, edge.name())
        .await
        .expect("delete boundary policy");
    let initial = policy("Atomic", "orders:*");
    let role = role_name("initial");
    assert!(
        PolicyRepository::install(store, &initial, std::slice::from_ref(&role))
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
    PolicyRepository::install(store, &initial, std::slice::from_ref(&role))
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
        .detach(&role, initial.name())
        .await
        .expect("detach initial role");
    PolicyRepository::delete(store, initial.name())
        .await
        .expect("delete test policy");
    let mut team = policy("Team", "orders:GetOrder");
    PolicyRepository::save(store, &team).await.expect("insert");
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
    PolicyRepository::save(store, &team).await.expect("upsert");
    let stored = PolicyRepository::find(store, team.name())
        .await
        .expect("find")
        .expect("stored");
    assert_eq!(stored, team);
    assert_eq!(stored.updated_at(), later);

    // Byte order, not the database locale's: upper case before lower case,
    // `-` and `_` where their bytes put them.
    for name in ["beta-1", "alpha", "Zeta", "Beta_2"] {
        PolicyRepository::save(store, &policy(name, "orders:GetOrder"))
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

    PolicyRepository::delete(store, &policy_name("alpha"))
        .await
        .expect("delete");
    PolicyRepository::delete(store, &policy_name("alpha"))
        .await
        .expect("deleting a missing policy changes nothing");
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
    RoleRepository::save(store, &auditor).await.expect("save");
    for _ in 0..2 {
        RoleRepository::save(store, &admin())
            .await
            .expect("a built-in has one id, so two instances can install it at once");
    }
    PolicyRepository::save(store, &team).await.expect("save");
    GroupRepository::save(store, &ops).await.expect("save");
    let (ada, now) = (Uuid::now_v7(), SystemClock.now());
    store
        .assign(ada, auditor.name(), now)
        .await
        .expect("assign");
    store
        .attach_to(ada, team.name(), now)
        .await
        .expect("attach");
    GroupRepository::add_member(store, ops.name(), ada, now)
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
    assert_eq!(caller.policies, std::slice::from_ref(&team));

    let taken = [
        RoleRepository::save(
            store,
            &Role::create(role_name("auditor"), "Another.").expect("a role"),
        )
        .await,
        PolicyRepository::save(store, &policy("Team", "orders:*")).await,
        GroupRepository::save(
            store,
            &Group::create(group_name("ops"), "Another.").expect("a group"),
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
    RoleRepository::save(store, &built_in).await.expect("save");
    built_in.sync_built_in(None, 1);
    RoleRepository::save(store, &built_in)
        .await
        .expect("an upsert changes the built-in flag");
    for name in ["Read", "Write"] {
        PolicyRepository::save(store, &policy(name, "orders:GetOrder"))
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
        store.attach(&support, policy, now).await.expect("attach");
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
        .attach(&role_name("wizard"), &read, now)
        .await
        .expect_err("no such role");
    assert_eq!(unknown_role.code(), "access.unknown_role");
    let unknown_policy = store
        .attach(&support, &policy_name("Missing"), now)
        .await
        .expect_err("no such policy");
    assert_eq!(unknown_policy.code(), "access.unknown_policy");
    let in_use = PolicyRepository::delete(store, &read)
        .await
        .expect_err("attached");
    assert_eq!(in_use.code(), "access.policy_in_use");

    store.detach(&support, &read).await.expect("detach");
    store
        .detach(&support, &read)
        .await
        .expect("detaching twice changes nothing");
    PolicyRepository::delete(store, &read)
        .await
        .expect("no longer in use");
    let ada = Uuid::now_v7();
    store.assign(ada, &support, now).await.expect("assign");

    RoleRepository::delete(store, &support)
        .await
        .expect("delete the role");

    assert_eq!(
        RoleRepository::find(store, &support).await.expect("find"),
        None
    );
    assert!(store.roles_of(ada).await.expect("roles of").is_empty());
    PolicyRepository::delete(store, &write)
        .await
        .expect("its attachments went with the role");
    RoleRepository::delete(store, &support)
        .await
        .expect("deleting a missing role changes nothing");
}

async fn assignments(store: &dyn AccessStore) {
    save_roles(store, &["support", "billing"]).await;
    PolicyRepository::save(store, &policy("Read", "orders:GetOrder"))
        .await
        .expect("save");
    let now = SystemClock.now();
    store
        .attach(&role_name("billing"), &policy_name("Read"), now)
        .await
        .expect("attach");
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());

    for role in ["support", "billing", "support"] {
        store
            .assign(ada, &role_name(role), now)
            .await
            .expect("assign");
    }
    let unknown = store
        .assign(ada, &role_name("wizard"), now)
        .await
        .expect_err("no such role");

    assert_eq!(unknown.code(), "access.unknown_role");
    let held = store.roles_of(ada).await.expect("roles of");
    let names: Vec<&str> = held.iter().map(|role| role.name().as_str()).collect();
    assert_eq!(names, ["billing", "support"]);
    assert_eq!(held[0].policies(), [policy_name("Read")]);
    assert!(store.roles_of(bob).await.expect("roles of").is_empty());

    store
        .revoke(ada, &role_name("support"))
        .await
        .expect("revoke");
    store
        .revoke(ada, &role_name("support"))
        .await
        .expect("revoking twice changes nothing");
    assert_eq!(store.roles_of(ada).await.expect("roles of").len(), 1);
}

async fn the_policies_of_a_caller(store: &dyn AccessStore) {
    save_roles(store, &["support", "billing", "authenticated", "anonymous"]).await;
    let now = SystemClock.now();
    for name in ["Shared", "Billing", "Everyone", "Public"] {
        PolicyRepository::save(store, &policy(name, "orders:GetOrder"))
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
            .attach(&role_name(role), &policy_name(policy), now)
            .await
            .expect("attach");
    }
    let ada = Uuid::now_v7();
    for role in ["support", "billing"] {
        store
            .assign(ada, &role_name(role), now)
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
        Some(full),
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
    GroupRepository::save(store, &described)
        .await
        .expect("update");

    for role in ["support", "billing", "support"] {
        GroupRepository::assign_role(store, &ops, &role_name(role), now)
            .await
            .expect("assign");
    }
    for policy in ["Write", "Read", "Read"] {
        GroupRepository::attach_policy(store, &ops, &policy_name(policy), now)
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
            GroupRepository::assign_role(store, &group_name("nobody"), &role_name("support"), now)
                .await,
            "access.unknown_group",
        ),
        (
            GroupRepository::assign_role(store, &ops, &role_name("wizard"), now).await,
            "access.unknown_role",
        ),
        (
            GroupRepository::attach_policy(store, &group_name("nobody"), &policy_name("Read"), now)
                .await,
            "access.unknown_group",
        ),
        (
            GroupRepository::attach_policy(store, &ops, &policy_name("Missing"), now).await,
            "access.unknown_policy",
        ),
        (
            PolicyRepository::delete(store, &policy_name("Read")).await,
            "access.policy_in_use",
        ),
    ] {
        assert_eq!(result.expect_err(code).code(), code);
    }

    GroupRepository::revoke_role(store, &ops, &role_name("billing"))
        .await
        .expect("revoke");
    GroupRepository::revoke_role(store, &ops, &role_name("billing"))
        .await
        .expect("revoking twice changes nothing");
    GroupRepository::detach_policy(store, &ops, &policy_name("Write"))
        .await
        .expect("detach");
    GroupRepository::detach_policy(store, &ops, &policy_name("Write"))
        .await
        .expect("detaching twice changes nothing");
    RoleRepository::delete(store, &role_name("support"))
        .await
        .expect("delete a role the group holds");
    let group = GroupRepository::find(store, &ops)
        .await
        .expect("find")
        .expect("kept");
    assert!(group.roles().is_empty(), "a deleted role leaves its groups");
    assert_eq!(group.policies(), [policy_name("Read")]);

    GroupRepository::add_member(store, &ops, Uuid::now_v7(), now)
        .await
        .expect("add");
    GroupRepository::delete(store, &ops).await.expect("delete");
    GroupRepository::delete(store, &ops)
        .await
        .expect("deleting a missing group changes nothing");
    assert_eq!(
        GroupRepository::find(store, &ops).await.expect("find"),
        None
    );
    PolicyRepository::delete(store, &policy_name("Read"))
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
        GroupRepository::add_member(store, &ops, member.principal_id, member.added_at)
            .await
            .expect("add");
        all.push(member);
    }
    all.sort_by_key(|member| TimeAndId::new(member.added_at, member.principal_id));
    GroupRepository::add_member(store, &ops, all[4].principal_id, now)
        .await
        .expect("adding twice changes nothing, the time included");
    GroupRepository::add_member(store, &group_name("billing"), all[0].principal_id, now)
        .await
        .expect("another group's member");
    let unknown = GroupRepository::add_member(store, &group_name("nobody"), Uuid::now_v7(), now)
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
    GroupRepository::remove_member(store, &ops, all[0].principal_id)
        .await
        .expect("remove");
    GroupRepository::remove_member(store, &ops, all[0].principal_id)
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

async fn policies_attached_to_a_principal(store: &dyn AccessStore) {
    save_policies(store, &["Write", "Read"]).await;
    let (ada, bob, now) = (Uuid::now_v7(), Uuid::now_v7(), SystemClock.now());

    for policy in ["Write", "Read", "Read"] {
        store
            .attach_to(ada, &policy_name(policy), now)
            .await
            .expect("attach");
    }
    let unknown = store
        .attach_to(ada, &policy_name("Missing"), now)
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
    let in_use = PolicyRepository::delete(store, &policy_name("Read"))
        .await
        .expect_err("attached to ada");
    assert_eq!(in_use.code(), "access.policy_in_use");

    store
        .detach_from(ada, &policy_name("Read"))
        .await
        .expect("detach");
    store
        .detach_from(ada, &policy_name("Read"))
        .await
        .expect("detaching twice changes nothing");
    PolicyRepository::delete(store, &policy_name("Read"))
        .await
        .expect("no longer in use");
}

async fn a_retired_policy_leaves_every_attachment(store: &dyn AccessStore) {
    save_roles(store, &["support"]).await;
    save_groups(store, &["ops"]).await;
    save_policies(store, &["Old", "Kept"]).await;
    let (ada, now) = (Uuid::now_v7(), SystemClock.now());
    for policy in ["Old", "Kept"] {
        let policy = policy_name(policy);
        store
            .attach(&role_name("support"), &policy, now)
            .await
            .expect("attach to the role");
        GroupRepository::attach_policy(store, &group_name("ops"), &policy, now)
            .await
            .expect("attach to the group");
        store
            .attach_to(ada, &policy, now)
            .await
            .expect("attach to ada");
    }

    store.retire(&policy_name("Old")).await.expect("retire");
    store
        .retire(&policy_name("Old"))
        .await
        .expect("retiring a missing policy changes nothing");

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
            .attach(&role_name(role), &policy_name(policy), now)
            .await
            .expect("attach");
    }
    for (group, role) in [
        ("ops", "support"),
        ("finance", "billing"),
        ("unused", "auditor"),
    ] {
        GroupRepository::assign_role(store, &group_name(group), &role_name(role), now)
            .await
            .expect("assign");
    }
    for (group, policy) in [("ops", "Ops"), ("finance", "Finance"), ("ops", "Support")] {
        GroupRepository::attach_policy(store, &group_name(group), &policy_name(policy), now)
            .await
            .expect("attach");
    }
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
    for group in ["ops", "finance"] {
        GroupRepository::add_member(store, &group_name(group), ada, now)
            .await
            .expect("add");
    }
    store
        .assign(ada, &role_name("support"), now)
        .await
        .expect("assign");
    store
        .attach_to(ada, &policy_name("Own"), now)
        .await
        .expect("attach to ada");
    store
        .attach_to(bob, &policy_name("Other"), now)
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

async fn forgetting_a_principal_takes_away_what_it_was_given(store: &dyn AccessStore) {
    save_roles(store, &["support"]).await;
    save_groups(store, &["ops"]).await;
    save_policies(store, &["Read"]).await;
    let (gone, kept, now) = (Uuid::now_v7(), Uuid::now_v7(), SystemClock.now());
    for principal in [gone, kept] {
        store
            .assign(principal, &role_name("support"), now)
            .await
            .expect("assign");
        GroupRepository::add_member(store, &group_name("ops"), principal, now)
            .await
            .expect("add");
        store
            .attach_to(principal, &policy_name("Read"), now)
            .await
            .expect("attach");
    }

    store.forget(gone).await.expect("forget");
    store
        .forget(gone)
        .await
        .expect("forgetting twice changes nothing");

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
        RoleRepository::install(store, &broken, &[read.clone(), missing], now)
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
    RoleRepository::install(store, &auditor, &[read.clone(), write.clone()], now)
        .await
        .expect("install");
    RoleRepository::install(store, &auditor, std::slice::from_ref(&read), now)
        .await
        .expect("a second instance installs it too");
    let stored = RoleRepository::find(store, auditor.name())
        .await
        .expect("find")
        .expect("installed");
    assert!(stored.is_built_in());
    assert_eq!(stored.policies(), [read, write]);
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
    PolicyRepository::install(store, &built_in(1, "orders:GetOrder"), &[])
        .await
        .expect("install");
    RoleRepository::install(store, &support(1), &[], now)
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
    PolicyRepository::save(store, &newer)
        .await
        .expect("a later revision writes");
    RoleRepository::save(store, &support(3))
        .await
        .expect("a later revision writes");
    let synced = older_policy.sync_built_in("Revision 2.", document("*"), 2, now);
    assert_eq!(synced, Synced::Changed, "as it read it");
    let mut retired = older_role.clone();
    retired.sync_built_in(None, 2);
    older_role.sync_built_in(Some("Older staff."), 2);

    for refused in [
        PolicyRepository::save(store, &older_policy).await,
        RoleRepository::save(store, &older_role).await,
        RoleRepository::save(store, &retired).await,
        RoleRepository::install(store, &older_role, &[], now).await,
    ] {
        assert_eq!(
            refused.expect_err("written by a later revision").code(),
            "access.changed_concurrently"
        );
    }
    let kept = PolicyRepository::find(store, newer.name())
        .await
        .expect("find")
        .expect("kept");
    assert_eq!(kept, newer);
    assert_eq!(kept.built_in_revision(), Some(3));
    store
        .attach(&role_name("support"), newer.name(), now)
        .await
        .expect("attach");
    let caller = store
        .policies_for(None, &role_name("support"))
        .await
        .expect("policies for");
    assert_eq!(caller.policies, [newer]);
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
    PolicyRepository::save(store, &built_in(3, "orders:*"))
        .await
        .expect("the same revision");
    let mut later = role.clone();
    later.sync_built_in(None, 4);
    RoleRepository::save(store, &later)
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
    PolicyRepository::save(store, &ours).await.expect("save");
    ours.revise("Revised.", document("orders:*"), now)
        .expect("revise");
    PolicyRepository::save(store, &ours)
        .await
        .expect("an admin's policy records no revision");
    assert_eq!(
        PolicyRepository::find(store, ours.name())
            .await
            .expect("find"),
        Some(ours)
    );
}
