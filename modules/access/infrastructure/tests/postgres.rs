//! The contract of the access ports, run against both adapters: the
//! in-memory store in a plain test, `PgAccessStore` against a real database
//! (ignored by default; see `modules/users/infrastructure/tests/postgres.rs`
//! for how to run them). Passing both shows that the adapters can replace
//! each other.

use access_domain::{
    CallerPolicies, Policy, PolicyDocument, PolicyName, PolicyRepository, PolicySource, Role,
    RoleName, RoleRepository,
};
use access_infrastructure::{InMemoryAccessStore, PgAccessStore};
use chrono::TimeDelta;
use kernel::{Clock, SystemClock};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

trait AccessStore: PolicyRepository + RoleRepository + PolicySource {}
impl<T: PolicyRepository + RoleRepository + PolicySource> AccessStore for T {}

fn policy_name(name: &str) -> PolicyName {
    PolicyName::parse(name).expect("a valid policy name")
}

fn role_name(name: &str) -> RoleName {
    RoleName::parse(name).expect("a valid role name")
}

fn policy(name: &str, action: &str) -> Policy {
    let document = PolicyDocument::from_value(&json!({
        "Statement": [{
            "Sid": "Only",
            "Effect": "Allow",
            "Action": action,
            "Resource": ["orders:order/*", "users:user/${principal:Id}"],
            "Condition": {
                "StringEquals": { "orders:Status": "placed", "orders:CustomerId": ["a", "b"] },
                "ForAnyValue:StringLike": { "principal:Role": "sup*" }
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
            Role::built_in(name, &description)
        } else {
            Role::create(name, &description).expect("a role")
        };
        RoleRepository::save(store, &role)
            .await
            .expect("save the role");
    }
}

async fn policies_round_trip(store: &dyn AccessStore) {
    let make = |padding: usize| json!({"Statement":{"Effect":"Allow","Action":"*","Resource":format!("orders:order/{}", "a".repeat(padding))}});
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
        store
            .install(&initial, std::slice::from_ref(&role))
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
    store
        .install(&initial, std::slice::from_ref(&role))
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

async fn roles_and_attachments(store: &dyn AccessStore) {
    save_roles(store, &["support", "a_team", "ab"]).await;
    let mut built_in = Role::built_in(role_name("admin"), "Built in.");
    RoleRepository::save(store, &built_in).await.expect("save");
    built_in.sync_built_in(None);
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
    assert_eq!(
        RoleRepository::find(store, &support).await.expect("find"),
        Some(Role::restore(
            support.clone(),
            "The support role.".to_owned(),
            false,
            vec![read.clone(), write.clone()],
        ))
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

#[tokio::test]
async fn in_memory_store_keeps_the_contract() {
    policies_round_trip(&InMemoryAccessStore::default()).await;
    roles_and_attachments(&InMemoryAccessStore::default()).await;
    assignments(&InMemoryAccessStore::default()).await;
    the_policies_of_a_caller(&InMemoryAccessStore::default()).await;
}

#[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn postgres_policies_round_trip(pool: PgPool) {
    policies_round_trip(&PgAccessStore::new(pool)).await;
}

#[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn postgres_roles_and_attachments(pool: PgPool) {
    roles_and_attachments(&PgAccessStore::new(pool)).await;
}

#[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn postgres_assignments(pool: PgPool) {
    assignments(&PgAccessStore::new(pool)).await;
}

#[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn postgres_the_policies_of_a_caller(pool: PgPool) {
    the_policies_of_a_caller(&PgAccessStore::new(pool)).await;
}
