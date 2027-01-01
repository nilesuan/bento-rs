//! What the authorizer and the use cases do in a deployment with tenants
//! (ADR 0221): the deployment's policies and a tenant's own, each with a say
//! in what is its own.

use access_domain::{Principal, RoleName};
use kernel::{AccessRequest, Action, Actor, BuiltInPolicy, ModuleAccess, ResourceType, TenantId};
use platform::tenants::{Whom, working_for};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    AdminsView, ListAdmins, PutPolicyInput, Who,
    testing::{CANCEL_ORDER, CUSTOMER_ID, GET_ORDER, Harness},
};

const GET_USER: Action = Action::new("users:GetUser");
const CHANGE_PASSWORD: Action = Action::new("users:ChangePassword");
const SET_ROLLOUT: Action = Action::new("features:SetRollout");
const LIST_ENABLED: Action = Action::new("features:ListEnabledFeatures");
const PUT_ROLE: Action = access_domain::authorization::PUT_ROLE;
const ATTACH_USER_POLICY: Action = access_domain::authorization::ATTACH_USER_POLICY;

/// Stand-ins for three modules: orders, each a tenant's, and people's accounts
/// and features, which are the deployment's. Each ships what everybody may do.
const ORDERS: ModuleAccess = ModuleAccess {
    module: "orders",
    actions: &[GET_ORDER, CANCEL_ORDER],
    resource_types: &[ResourceType::new("order")],
    condition_keys: &[CUSTOMER_ID],
    policies: &[BuiltInPolicy {
        name: "OrdersSelfService",
        description: "Your own orders.",
        document: r#"{ "Statement": { "Effect": "Allow", "Action": "orders:*", "Resource": "*",
            "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } } } }"#,
        attach_to: &["authenticated"],
    }],
    revision: 1,
    retired_policies: &[],
};
const USERS: ModuleAccess = ModuleAccess {
    module: "users",
    actions: &[GET_USER, CHANGE_PASSWORD],
    resource_types: &[ResourceType::new("user").of_the_deployment()],
    condition_keys: &[],
    policies: &[BuiltInPolicy {
        name: "UsersSelfService",
        description: "Your own account.",
        document: r#"{ "Statement": { "Effect": "Allow", "Action": "users:*",
            "Resource": "urn:bento::users:user/${principal:Id}" } }"#,
        attach_to: &["authenticated"],
    }],
    revision: 1,
    retired_policies: &[],
};
const FEATURES: ModuleAccess = ModuleAccess {
    module: "features",
    actions: &[SET_ROLLOUT, LIST_ENABLED],
    resource_types: &[ResourceType::new("feature").of_the_deployment()],
    condition_keys: &[],
    policies: &[BuiltInPolicy {
        name: "FeaturesSelfService",
        description: "Which features are on for you.",
        document: r#"{ "Statement": { "Effect": "Allow", "Action": "features:ListEnabledFeatures",
            "Resource": "*" } }"#,
        attach_to: &["authenticated"],
    }],
    revision: 1,
    retired_policies: &[],
};

const MODULES: [ModuleAccess; 3] = [ORDERS, USERS, FEATURES];
const ANY_FEATURE: &str = "urn:bento::features:feature/*";

fn an_order_of(customer: &Actor, action: Action) -> AccessRequest {
    let id = customer.principal_id().expect("a customer");
    let order = action.on("urn:bento::orders:order/1");
    order.with(CUSTOMER_ID, id)
}

fn the_account_of(person: &Actor, action: Action) -> AccessRequest {
    let id = person.principal_id().expect("a person");
    action.on(format!("urn:bento::users:user/{id}"))
}

fn an_order(action: Action) -> AccessRequest {
    an_order_of(&Actor::user(Uuid::now_v7()), action)
}

fn statement(effect: &str, action: &str, resource: &str) -> Value {
    json!({ "Statement": { "Effect": effect, "Action": action, "Resource": resource } })
}

/// Somebody who belongs to `tenant`, where they were given `roles`.
async fn member(harness: &Harness, tenant: TenantId, roles: &[&str]) -> Actor {
    let person = working_for(tenant, harness.user_with(roles)).await;
    person.in_tenant(tenant)
}

/// Has whoever holds `role` in the deployment, or in a tenant, held to a new
/// policy of its.
async fn give(
    harness: &Harness,
    whose: impl Into<Whom>,
    role: &str,
    (name, document): (&str, Value),
) {
    let given = async {
        let whose = platform::tenants::works_for().and_then(Whom::tenant);
        let system = whose.map_or_else(Actor::system, |tenant| Actor::system().in_tenant(tenant));
        harness.put_policy_as(&system, name, document).await;
        let attach = &harness.use_cases.attach_role_policy;
        attach.execute(&system, role, name).await.expect("attach");
    };
    working_for(whose, given).await;
}

async fn take_off(harness: &Harness, tenant: TenantId, role: &str, policy: &str) {
    let detach = &harness.use_cases.detach_role_policy;
    let system = Actor::system().in_tenant(tenant);
    let detached = working_for(tenant, detach.execute(&system, role, policy)).await;
    detached.expect("detach");
}

#[tokio::test]
async fn a_tenants_admin_decides_about_the_tenants_things_and_no_others() {
    let harness = Harness::with_tenants(MODULES).await;
    let (acme, globex) = (TenantId::generate(), TenantId::generate());
    let ada = member(&harness, acme, &[]).await;
    let admin = member(&harness, acme, &["admin"]).await;
    let in_globex = Actor::user(admin.user_id().unwrap()).in_tenant(globex);
    let outside = Actor::user(admin.user_id().unwrap());
    let role = || PUT_ROLE.on("urn:bento::access:role/editor");
    let to_ada = || the_account_of(&ada, ATTACH_USER_POLICY);
    let rollout = || SET_ROLLOUT.on(ANY_FEATURE);

    for (who, asks, may) in [
        (&ada, an_order_of(&ada, GET_ORDER), true),
        (&ada, an_order_of(&admin, GET_ORDER), false),
        (&ada, role(), false),
        (&ada, the_account_of(&ada, CHANGE_PASSWORD), true),
        (&ada, the_account_of(&admin, GET_USER), false),
        (&ada, LIST_ENABLED.on(ANY_FEATURE), true),
        (&admin, an_order_of(&ada, CANCEL_ORDER), true),
        (&admin, role(), true),
        // Of what Ada holds in the tenant, though it names her account.
        (&admin, to_ada(), true),
        (&admin, the_account_of(&ada, GET_USER), false),
        (&admin, the_account_of(&ada, CHANGE_PASSWORD), false),
        (&admin, the_account_of(&admin, CHANGE_PASSWORD), true),
        (&admin, rollout(), false),
        // Their role is Acme's alone.
        (&in_globex, an_order_of(&ada, CANCEL_ORDER), false),
        (&in_globex, role(), false),
        (&in_globex, to_ada(), false),
        (&outside, role(), false),
        (&outside, rollout(), false),
        (&outside, the_account_of(&ada, GET_USER), false),
    ] {
        assert_eq!(harness.allows(who, &asks).await, may, "{who:?} {asks:?}");
    }
}

#[tokio::test]
async fn a_system_admin_reaches_what_is_a_tenants_only_by_a_policy_that_names_tenants() {
    let harness = Harness::with_tenants(MODULES).await;
    let (acme, globex) = (TenantId::generate(), TenantId::generate());
    let outside = harness.user_with(&["admin"]).await;
    let visiting = |tenant| outside.clone().visiting(tenant);
    let (in_acme, in_globex) = (visiting(acme), visiting(globex));
    // The same person, if Acme had them as a member, with no role there.
    let member = outside.clone().in_tenant(acme);
    let role = || PUT_ROLE.on("urn:bento::access:role/editor");

    for (who, asks, may) in [
        (&outside, role(), true),
        (&outside, SET_ROLLOUT.on(ANY_FEATURE), true),
        // Nobody has an order outside of a tenant.
        (&outside, an_order_of(&outside, GET_ORDER), false),
        (&in_acme, an_order(GET_ORDER), false),
        (&in_acme, an_order_of(&outside, GET_ORDER), false),
        (&in_acme, role(), false),
        (&in_acme, SET_ROLLOUT.on(ANY_FEATURE), true),
        (&member, an_order(GET_ORDER), false),
        (&member, an_order_of(&outside, GET_ORDER), true),
        (&member, role(), false),
    ] {
        assert_eq!(harness.allows(who, &asks).await, may, "{who:?} {asks:?}");
    }

    let reads = statement("Allow", "orders:GetOrder", "urn:bento:*:orders:order/*");
    give(&harness, Whom::Deployment, "admin", ("SupportReads", reads)).await;
    let its = format!("urn:bento:{acme}:orders:order/*");
    let cancels = statement("Allow", "orders:CancelOrder", &its);
    give(
        &harness,
        Whom::Deployment,
        "admin",
        ("CancelsInAcme", cancels),
    )
    .await;
    for (who, asks, may) in [
        (&in_acme, an_order(GET_ORDER), true),
        (&in_acme, an_order(CANCEL_ORDER), true),
        (&in_acme, role(), false),
        (&in_globex, an_order(GET_ORDER), true),
        (&in_globex, an_order(CANCEL_ORDER), false),
        (&outside, an_order(GET_ORDER), false),
    ] {
        assert_eq!(harness.allows(who, &asks).await, may, "{who:?} {asks:?}");
    }
}

#[tokio::test]
async fn what_the_deployment_denies_no_tenant_allows() {
    let harness = Harness::with_tenants(MODULES).await;
    let acme = TenantId::generate();
    let admin = member(&harness, acme, &["admin"]).await;
    assert!(harness.allows(&admin, &an_order(CANCEL_ORDER)).await);

    let nobody = statement("Deny", "orders:CancelOrder", "*");
    let held = ("NobodyCancels", nobody);
    give(&harness, Whom::Deployment, "authenticated", held).await;
    let all = statement("Allow", "*", "*");
    give(&harness, acme, "authenticated", ("Everything", all)).await;

    assert!(!harness.allows(&admin, &an_order(CANCEL_ORDER)).await);
    assert!(harness.allows(&admin, &an_order(GET_ORDER)).await);
}

#[tokio::test]
async fn a_tenant_decides_what_its_people_do_there_with_their_own_account() {
    let harness = Harness::with_tenants(MODULES).await;
    let (acme, globex) = (TenantId::generate(), TenantId::generate());
    let in_acme = member(&harness, acme, &[]).await;
    let outside = Actor::user(in_acme.user_id().unwrap());
    let in_globex = outside.clone().in_tenant(globex);
    let own = the_account_of(&outside, CHANGE_PASSWORD);

    take_off(&harness, acme, "authenticated", "UsersSelfService").await;
    take_off(&harness, acme, "authenticated", "OrdersSelfService").await;
    let quiet = statement("Deny", "features:*", "*");
    give(&harness, acme, "authenticated", ("NoFeatures", quiet)).await;

    assert!(!harness.allows(&in_acme, &own).await);
    assert!(harness.allows(&in_globex, &own).await);
    assert!(harness.allows(&outside, &own).await);
    let order = an_order_of(&outside, GET_ORDER);
    assert!(!harness.allows(&in_acme, &order).await);
    assert!(harness.allows(&in_globex, &order).await);
    // Which features there are is no tenant's to deny.
    let features = LIST_ENABLED.on(ANY_FEATURE);
    assert!(harness.allows(&in_acme, &features).await);
}

/// What belongs to the caller and does not name them, such as an app that they
/// let in, is their own account's once the use case says so.
#[tokio::test]
async fn a_use_case_says_what_else_is_the_callers_own() {
    let harness = Harness::with_tenants(MODULES).await;
    let acme = TenantId::generate();
    let ada = member(&harness, acme, &["admin"]).await;
    let another = the_account_of(&Actor::user(Uuid::now_v7()), CHANGE_PASSWORD);

    assert!(!harness.allows(&ada, &another).await);
    assert!(harness.allows(&ada, &another.on_own_account()).await);
}

#[tokio::test]
async fn a_policy_tests_the_roles_of_its_own_layer() {
    let harness = Harness::with_tenants(MODULES).await;
    let acme = TenantId::generate();
    let for_admins = |action: &str, resource: &str| {
        let mut document = statement("Allow", action, resource);
        document["Statement"]["Condition"] =
            json!({ "StringEquals": { "principal:Role": "admin" } });
        document
    };
    let above = for_admins("orders:CancelOrder", "urn:bento:*:orders:order/*");
    give(
        &harness,
        Whom::Deployment,
        "authenticated",
        ("Above", above),
    )
    .await;
    let within = for_admins("orders:GetOrder", "*");
    give(&harness, acme, "authenticated", ("Within", within)).await;
    take_off(&harness, acme, "admin", "AdministratorAccess").await;

    let admin_of_acme = member(&harness, acme, &["admin"]).await;
    let system_admin = harness.user_with(&["admin"]).await.in_tenant(acme);

    assert!(harness.allows(&admin_of_acme, &an_order(GET_ORDER)).await);
    assert!(
        !harness
            .allows(&admin_of_acme, &an_order(CANCEL_ORDER))
            .await
    );
    assert!(!harness.allows(&system_admin, &an_order(GET_ORDER)).await);
    assert!(harness.allows(&system_admin, &an_order(CANCEL_ORDER)).await);
}

#[tokio::test]
async fn a_policy_of_the_deployments_can_tell_the_tenant_that_the_caller_is_in() {
    let harness = Harness::with_tenants(MODULES).await;
    let (acme, globex) = (TenantId::generate(), TenantId::generate());
    let mut but_acme = statement("Deny", "features:ListEnabledFeatures", "*");
    but_acme["Statement"]["Condition"] =
        json!({ "StringEquals": { "principal:Tenant": acme.to_string() } });
    let held = ("NotInAcme", but_acme);
    give(&harness, Whom::Deployment, "authenticated", held).await;
    let asks = LIST_ENABLED.on(ANY_FEATURE);

    let person = harness.user_with(&[]).await;

    assert!(!harness.allows(&person.clone().in_tenant(acme), &asks).await);
    assert!(
        harness
            .allows(&person.clone().in_tenant(globex), &asks)
            .await
    );
    assert!(harness.allows(&person, &asks).await);
}

/// Whoever has an admin's power in a tenant has it by what is that tenant's.
/// Nobody is there without a token, and the settings list nobody of theirs.
#[tokio::test]
async fn an_operator_is_told_who_the_admins_of_a_tenant_are() {
    let harness = Harness::with_tenants(MODULES).await;
    let outside = harness.user_with(&["admin"]).await;
    let harness = harness.with_admins(&[&outside]).await;
    let (acme, globex) = (TenantId::generate(), TenantId::generate());
    let ada = member(&harness, acme, &["admin"]).await;
    let bob = member(&harness, globex, &["admin"]).await;
    for (role, name) in [("anonymous", "Nobodys"), ("authenticated", "Everybodys")] {
        let gives = statement("Allow", "access:AttachUserPolicy", "*");
        give(&harness, acme, role, (name, gives)).await;
    }
    let all = harness.use_cases.list_admins.clone();
    let of_a_tenant = all.of_a_tenant();
    let listed = async |list: &ListAdmins, whose: Option<TenantId>| {
        let mut view = AdminsView::default();
        let found = working_for(whose, list.execute(&mut view)).await;
        found.expect("the list");
        let admins = view.admins.into_iter();
        let admins: Vec<_> = admins.map(|admin| (admin.who, admin.on_the_list)).collect();
        (view.listed, admins)
    };
    let user = |actor: &Actor| {
        let id = actor.user_id().expect("a user");
        Who::Principal(Principal::User(id))
    };

    let everybody = Who::Everybody(RoleName::authenticated());
    assert_eq!(
        listed(&of_a_tenant, Some(acme)).await,
        (false, vec![(everybody, None), (user(&ada), None)])
    );
    assert_eq!(
        listed(&of_a_tenant, Some(globex)).await,
        (false, vec![(user(&bob), None)])
    );
    assert_eq!(
        listed(&all, None).await,
        (true, vec![(user(&outside), Some(true))])
    );
}

/// The settings list who may be an admin of the deployment. Each tenant has
/// admins of its own, whom nobody lists there.
#[tokio::test]
async fn the_list_of_who_may_be_an_admin_is_about_the_deployment_alone() {
    let harness = Harness::with_tenants(MODULES).await;
    let acme = TenantId::generate();
    let listed = harness.user_with(&["admin"]).await;
    let other = harness.user_with(&["admin"]).await;
    let of_acme = member(&harness, acme, &["admin"]).await;

    let harness = harness.with_admins(&[&listed]).await;

    let rollout = SET_ROLLOUT.on(ANY_FEATURE);
    assert!(harness.allows(&listed, &rollout).await);
    assert!(!harness.allows(&other, &rollout).await);
    assert!(harness.allows(&of_acme, &an_order(CANCEL_ORDER)).await);
    let role = PUT_ROLE.on("urn:bento::access:role/editor");
    assert!(harness.allows(&of_acme, &role).await);
    assert!(!harness.allows(&listed.in_tenant(acme), &role).await);
}

#[tokio::test]
async fn a_list_asks_about_each_item_as_about_one() {
    let harness = Harness::with_tenants(MODULES).await;
    let acme = TenantId::generate();
    let ada = member(&harness, acme, &[]).await;
    let all = [
        an_order_of(&ada, GET_ORDER),
        LIST_ENABLED.on(ANY_FEATURE),
        the_account_of(&ada, GET_USER),
        an_order(GET_ORDER),
    ];
    let authorizer = &harness.use_cases.authorizer;

    let (theirs, one) = all.split_at(3);
    assert_eq!(authorizer.first_denied(&ada, theirs).await.unwrap(), None);
    let denied = authorizer.first_denied(&ada, &all).await.unwrap();
    assert_eq!(denied.map(|(request, _)| request), one.first());
}

/// A bug, such as a token that names a tenant where there are none, must not
/// end in the deployment's own rights.
#[tokio::test]
async fn who_is_in_a_tenant_may_do_nothing_where_there_are_none() {
    let harness = Harness::new().await;
    let admin = harness.user_with(&["admin"]).await;
    let asks = an_order(GET_ORDER);
    assert!(harness.allows(&admin, &asks).await);

    let in_one = admin.in_tenant(TenantId::generate());
    let decided = harness.use_cases.authorizer.decide(&in_one, &asks).await;

    assert!(decided.is_err(), "{decided:?}");
}

#[tokio::test]
async fn a_tenants_policy_names_no_tenant_and_the_deployments_names_those_it_lets_people_into() {
    let harness = Harness::with_tenants(MODULES).await;
    let acme = TenantId::generate();
    let admin = member(&harness, acme, &["admin"]).await;
    let system_admin = harness.user_with(&["admin"]).await;
    let puts = async |actor: &Actor, action: &str, resource: &str| {
        let input = PutPolicyInput {
            description: String::new(),
            document: statement("Allow", action, resource),
        };
        let put = harness.use_cases.put_policy.execute(actor, "Mine", input);
        let put = working_for(Whom::from(actor.tenant()), put).await;
        put.err().map(|refused| refused.to_string())
    };
    let named = format!("urn:bento:{acme}:orders:order/*");

    let orders = "orders:GetOrder";
    // Whatever stands in the tenant's place, a tenant's policy is about the
    // tenant alone, so that `*` there says what nothing does.
    for resource in [
        "*",
        "urn:bento::orders:order/*",
        "urn:bento:*:orders:order/*",
    ] {
        assert_eq!(puts(&admin, orders, resource).await, None, "{resource}");
    }
    let refused = puts(&admin, orders, &named).await;
    assert!(refused.is_some(), "a tenant's admin named a tenant");
    for resource in ["*", "urn:bento:*:orders:order/*", &named] {
        let put = puts(&system_admin, orders, resource).await;
        assert_eq!(put, None, "{resource}");
    }
    // No order is the deployment's, and no account a tenant's: these would say
    // nothing.
    let users = "users:GetUser";
    for (action, resource, reason) in [
        (
            orders,
            "urn:bento::orders:order/*",
            "each order is a tenant's",
        ),
        (
            users,
            &format!("urn:bento:{acme}:users:user/*"),
            "each user is the deployment's",
        ),
    ] {
        let refused = puts(&system_admin, action, resource).await;
        let refused = refused.expect("a refusal");
        assert!(refused.contains("is about nothing"), "{refused}");
        assert!(refused.contains(reason), "{refused}");
    }
    for resource in ["urn:bento::users:user/*", "urn:bento:*:users:user/*"] {
        let put = puts(&system_admin, users, resource).await;
        assert_eq!(put, None, "{resource}");
    }

    let harness = Harness::new().await;
    let without = async |resource: &str| {
        let input = PutPolicyInput {
            description: String::new(),
            document: statement("Allow", orders, resource),
        };
        let put = &harness.use_cases.put_policy;
        put.execute(&Actor::system(), "Mine", input).await.is_ok()
    };
    assert!(without("urn:bento::orders:order/*").await);
    assert!(without("urn:bento:*:orders:order/*").await);
    assert!(!without(&named).await);
}
