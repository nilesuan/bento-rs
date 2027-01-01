//! What every REST route and GraphQL field asks its `Authorizer` for, and
//! that each refuses a caller whom no policy allows it, and changes nothing.
//!
//! `cargo xtask architecture` checks that a use case asks (ADR 0080), but not
//! what. One that asks for the wrong action, for the right one on the wrong
//! resource, or only after it has changed something lets a caller do what no
//! policy allows, and only a request shows it. So [`ASKS`] has a row for each
//! action that a route and its field ask for: a caller who may do everything
//! else is refused, and one who may do what the rows say, and no more, is let
//! through. An action, a route or a field that it leaves out fails.

use serde_json::json;
use testing::refusals::{
    Ask, Denied, Hidden, HiddenUnlessReadable, Table, World, ask, id, rest_only,
};

use crate::{
    connected_apps::{apps_of, connect},
    jobs::doomed,
    service_accounts::signed_in,
    support::TestApp,
};

/// All that this table says. A project's lists its own modules' actions,
/// routes and fields alone: those of the framework's own modules are here.
const TABLE: Table = Table {
    asks: ASKS,
    no_request_asks: NO_REQUEST_ASKS,
    ask_for_nothing: ASK_FOR_NOTHING,
    setup: SETUP,
    state: STATE,
};

/// What every route and field asks: a new one adds its rows here, one for
/// each action that its use case asks for.
const ASKS: &[Ask] = &[
    // access
    ask(
        "access:ListPolicies",
        "access:policy/*",
        Denied,
        "GET /api/v1/policies",
        "{ policies { name } }",
    ),
    ask(
        "access:GetPolicy",
        "access:policy/*",
        Denied,
        "GET /api/v1/policies",
        "{ policies { name } }",
    ),
    ask(
        "access:GetPolicy",
        "access:policy/Held",
        Denied,
        "GET /api/v1/policies/Held",
        r#"{ policy(name: "Held") { name } }"#,
    ),
    ask(
        "access:PutPolicy",
        "access:policy/Held",
        Denied,
        "PUT /api/v1/policies/Held",
        r#"mutation { putPolicy(name: "Held", input: { document: { Statement: [
            { Effect: "Allow", Action: "*", Resource: "*" }] } }) { name } }"#,
    )
    .with_body(
        r#"{ "document": { "Statement": [
            { "Effect": "Allow", "Action": "*", "Resource": "*" }] } }"#,
    ),
    ask(
        "access:DeletePolicy",
        "access:policy/Spare",
        Denied,
        "DELETE /api/v1/policies/Spare",
        r#"mutation { deletePolicy(name: "Spare") }"#,
    ),
    ask(
        "access:ListRoles",
        "access:role/*",
        Denied,
        "GET /api/v1/roles",
        "{ roles { name } }",
    ),
    ask(
        "access:PutRole",
        "access:role/held",
        Denied,
        "PUT /api/v1/roles/held",
        r#"mutation { putRole(name: "held", input: { description: "New." }) { name } }"#,
    )
    .with_body(r#"{ "description": "New." }"#),
    ask(
        "access:DeleteRole",
        "access:role/held",
        Denied,
        "DELETE /api/v1/roles/held",
        r#"mutation { deleteRole(name: "held") }"#,
    ),
    ask(
        "access:AttachRolePolicy",
        "access:role/held",
        Denied,
        "PUT /api/v1/roles/held/policies/Spare",
        r#"mutation { attachRolePolicy(role: "held", policy: "Spare") }"#,
    ),
    ask(
        "access:DetachRolePolicy",
        "access:role/held",
        Denied,
        "DELETE /api/v1/roles/held/policies/Held",
        r#"mutation { detachRolePolicy(role: "held", policy: "Held") }"#,
    ),
    ask(
        "access:AssignRole",
        "access:role/spare",
        Denied,
        "PUT /api/v1/users/<owner>/roles/spare",
        r#"mutation { assignRole(userId: "<owner>", role: "spare") }"#,
    ),
    ask(
        "access:AssignRole",
        "access:role/spare",
        Denied,
        "PUT /api/v1/service-accounts/<robot>/roles/spare",
        r#"mutation { assignServiceAccountRole(serviceAccountId: "<robot>", role: "spare") }"#,
    ),
    ask(
        "access:RevokeRole",
        "access:role/held",
        Denied,
        "DELETE /api/v1/users/<owner>/roles/held",
        r#"mutation { revokeRole(userId: "<owner>", role: "held") }"#,
    ),
    ask(
        "access:RevokeRole",
        "access:role/held",
        Denied,
        "DELETE /api/v1/service-accounts/<robot>/roles/held",
        r#"mutation { revokeServiceAccountRole(serviceAccountId: "<robot>", role: "held") }"#,
    ),
    ask(
        "access:AssignGroupRole",
        "access:role/spare",
        Denied,
        "PUT /api/v1/groups/held/roles/spare",
        r#"mutation { assignGroupRole(group: "held", role: "spare") }"#,
    ),
    ask(
        "access:RevokeGroupRole",
        "access:role/held",
        Denied,
        "DELETE /api/v1/groups/held/roles/held",
        r#"mutation { revokeGroupRole(group: "held", role: "held") }"#,
    ),
    ask(
        "access:ListUserRoles",
        "users:user/<owner>",
        Denied,
        "GET /api/v1/users/<owner>/roles",
        r#"{ userRoles(userId: "<owner>") { name } }"#,
    ),
    ask(
        "access:ListUserRoles",
        "identity:service-account/<robot>",
        Denied,
        "GET /api/v1/service-accounts/<robot>/roles",
        r#"{ serviceAccountRoles(serviceAccountId: "<robot>") { name } }"#,
    ),
    ask(
        "access:ListUserGroups",
        "users:user/<owner>",
        Denied,
        "GET /api/v1/users/<owner>/groups",
        r#"{ userGroups(userId: "<owner>") { name } }"#,
    ),
    ask(
        "access:ListUserGroups",
        "identity:service-account/<robot>",
        Denied,
        "GET /api/v1/service-accounts/<robot>/groups",
        r#"{ serviceAccountGroups(serviceAccountId: "<robot>") { name } }"#,
    ),
    ask(
        "access:ListUserPolicies",
        "users:user/<owner>",
        Denied,
        "GET /api/v1/users/<owner>/policies",
        r#"{ userPolicies(userId: "<owner>") { name } }"#,
    ),
    ask(
        "access:ListUserPolicies",
        "identity:service-account/<robot>",
        Denied,
        "GET /api/v1/service-accounts/<robot>/policies",
        r#"{ serviceAccountPolicies(serviceAccountId: "<robot>") { name } }"#,
    ),
    ask(
        "access:AttachUserPolicy",
        "users:user/<owner>",
        Denied,
        "PUT /api/v1/users/<owner>/policies/Spare",
        r#"mutation { attachUserPolicy(userId: "<owner>", policy: "Spare") }"#,
    ),
    ask(
        "access:AttachUserPolicy",
        "identity:service-account/<robot>",
        Denied,
        "PUT /api/v1/service-accounts/<robot>/policies/Spare",
        r#"mutation { attachServiceAccountPolicy(serviceAccountId: "<robot>", policy: "Spare") }"#,
    ),
    ask(
        "access:DetachUserPolicy",
        "users:user/<owner>",
        Denied,
        "DELETE /api/v1/users/<owner>/policies/Held",
        r#"mutation { detachUserPolicy(userId: "<owner>", policy: "Held") }"#,
    ),
    ask(
        "access:DetachUserPolicy",
        "identity:service-account/<robot>",
        Denied,
        "DELETE /api/v1/service-accounts/<robot>/policies/Held",
        r#"mutation { detachServiceAccountPolicy(serviceAccountId: "<robot>", policy: "Held") }"#,
    ),
    ask(
        "access:ListGroups",
        "access:group/*",
        Denied,
        "GET /api/v1/groups",
        "{ groups { name } }",
    ),
    ask(
        "access:PutGroup",
        "access:group/held",
        Denied,
        "PUT /api/v1/groups/held",
        r#"mutation { putGroup(name: "held", input: { description: "New." }) { name } }"#,
    )
    .with_body(r#"{ "description": "New." }"#),
    ask(
        "access:DeleteGroup",
        "access:group/held",
        Denied,
        "DELETE /api/v1/groups/held",
        r#"mutation { deleteGroup(name: "held") }"#,
    ),
    ask(
        "access:ListGroupMembers",
        "access:group/held",
        Denied,
        "GET /api/v1/groups/held/members",
        r#"{ groupMembers(group: "held") { nodes { id } } }"#,
    ),
    ask(
        "access:AddGroupMember",
        "access:group/spare",
        Denied,
        "PUT /api/v1/groups/spare/members/<owner>",
        r#"mutation { addGroupMember(group: "spare", memberId: "<owner>") }"#,
    ),
    ask(
        "access:RemoveGroupMember",
        "access:group/held",
        Denied,
        "DELETE /api/v1/groups/held/members/<owner>",
        r#"mutation { removeGroupMember(group: "held", memberId: "<owner>") }"#,
    ),
    ask(
        "access:AttachGroupPolicy",
        "access:group/held",
        Denied,
        "PUT /api/v1/groups/held/policies/Spare",
        r#"mutation { attachGroupPolicy(group: "held", policy: "Spare") }"#,
    ),
    ask(
        "access:DetachGroupPolicy",
        "access:group/held",
        Denied,
        "DELETE /api/v1/groups/held/policies/Held",
        r#"mutation { detachGroupPolicy(group: "held", policy: "Held") }"#,
    ),
    ask(
        "access:ListChanges",
        "access:change/*",
        Denied,
        "GET /api/v1/access/changes",
        "{ accessChanges { nodes { id } } }",
    ),
    // audit, whose one list asks what each module's own list does too
    ask(
        "audit:ListChanges",
        "audit:change/*",
        Denied,
        "GET /api/v1/audit/changes",
        "{ auditChanges { nodes { id } } }",
    ),
    ask(
        "access:ListChanges",
        "access:change/*",
        Denied,
        "GET /api/v1/audit/changes",
        "{ auditChanges { nodes { id } } }",
    ),
    ask(
        "identity:ListChanges",
        "identity:change/*",
        Denied,
        "GET /api/v1/audit/changes",
        "{ auditChanges { nodes { id } } }",
    ),
    // features
    ask(
        "features:ListFeatures",
        "features:feature/*",
        Denied,
        "GET /api/v1/features",
        "{ features { name } }",
    ),
    ask(
        "features:UpdateFeature",
        "features:feature/orders:Reorder",
        Denied,
        "PUT /api/v1/features/orders:Reorder",
        r#"mutation { updateFeature(name: "orders:Reorder", rollout: { percent: 50 }) { name } }"#,
    )
    .with_body(r#"{ "percent": 50 }"#),
    ask(
        "features:ListEnabledFeatures",
        "features:feature/*",
        Denied,
        "GET /api/v1/features/enabled",
        "{ enabledFeatures }",
    )
    .allowed_to_all_by("FeaturesSelfService"),
    // files, whose content goes over REST only: a GraphQL request is JSON
    rest_only(
        "files:UploadFile",
        "files:file/<new>",
        Denied,
        "POST /api/v1/files?name=new.txt",
    )
    .with_body("{}")
    .allowed_to_all_by("FilesSelfService"),
    ask(
        "files:GetFile",
        "files:file/<file>",
        Hidden("files.not_found"),
        "GET /api/v1/files/<file>",
        r#"{ file(id: "<file>") { name } }"#,
    ),
    rest_only(
        "files:GetFile",
        "files:file/<file>",
        Hidden("files.not_found"),
        "GET /api/v1/files/<file>/content",
    ),
    ask(
        "files:ListFiles",
        "files:file/*",
        Denied,
        "GET /api/v1/files?ownerId=<owner>",
        r#"{ files(ownerId: "<owner>") { nodes { name } } }"#,
    ),
    ask(
        "files:GetFile",
        "files:file/*",
        Denied,
        "GET /api/v1/files?ownerId=<owner>",
        r#"{ files(ownerId: "<owner>") { nodes { name } } }"#,
    ),
    ask(
        "files:DeleteFile",
        "files:file/<file>",
        HiddenUnlessReadable("files.not_found"),
        "DELETE /api/v1/files/<file>",
        r#"mutation { deleteFile(id: "<file>") }"#,
    ),
    // identity
    ask(
        "identity:ListServiceAccounts",
        "identity:service-account/*",
        Denied,
        "GET /api/v1/service-accounts",
        "{ serviceAccounts { nodes { name } } }",
    ),
    ask(
        "identity:GetServiceAccount",
        "identity:service-account/*",
        Denied,
        "GET /api/v1/service-accounts",
        "{ serviceAccounts { nodes { name } } }",
    ),
    ask(
        "identity:CreateServiceAccount",
        "identity:service-account/*",
        Denied,
        "POST /api/v1/service-accounts",
        r#"mutation { createServiceAccount(input: { name: "new" }) { id } }"#,
    )
    .with_body(r#"{ "name": "new" }"#),
    ask(
        "identity:GetServiceAccount",
        "identity:service-account/<robot>",
        Denied,
        "GET /api/v1/service-accounts/<robot>",
        r#"{ serviceAccount(id: "<robot>") { name } }"#,
    ),
    ask(
        "identity:DeleteServiceAccount",
        "identity:service-account/<robot>",
        Denied,
        "DELETE /api/v1/service-accounts/<robot>",
        r#"mutation { deleteServiceAccount(id: "<robot>") }"#,
    ),
    ask(
        "identity:ListClientSecrets",
        "identity:service-account/<robot>",
        Denied,
        "GET /api/v1/service-accounts/<robot>/secrets",
        r#"{ clientSecrets(serviceAccountId: "<robot>") { id } }"#,
    ),
    ask(
        "identity:CreateClientSecret",
        "identity:service-account/<robot>",
        Denied,
        "POST /api/v1/service-accounts/<robot>/secrets",
        r#"mutation { createClientSecret(serviceAccountId: "<robot>") { id } }"#,
    )
    .with_body("{}"),
    ask(
        "identity:RevokeClientSecret",
        "identity:service-account/<robot>",
        Denied,
        "DELETE /api/v1/service-accounts/<robot>/secrets/<secret>",
        r#"mutation { revokeClientSecret(serviceAccountId: "<robot>", secretId: "<secret>") }"#,
    ),
    ask(
        "identity:ListChanges",
        "identity:change/*",
        Denied,
        "GET /api/v1/identity/changes",
        "{ identityChanges { nodes { id } } }",
    ),
    ask(
        "identity:ChangePassword",
        "users:user/${principal:Id}",
        Denied,
        "POST /api/v1/auth/change-password",
        r#"mutation { changePassword(input: {
            currentPassword: "<password>", newPassword: "<new password>" }) { userId } }"#,
    )
    .with_body(r#"{ "currentPassword": "<password>", "newPassword": "<new password>" }"#)
    .allowed_to_all_by("IdentityUserSelfService"),
    // Not of the caller, but of the person whose password it sends, here its
    // own. REST only, since it takes the query that the app opened the page
    // with.
    rest_only(
        "identity:ConnectApp",
        "identity:connected-app/*",
        Denied,
        "POST /api/v1/auth/authorize?response_type=code&code_challenge_method=S256\
         &client_id=https%3A%2F%2Fclaude.ai%2Foauth%2Fclient\
         &redirect_uri=https%3A%2F%2Fclaude.ai%2Fcallback\
         &code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM\
         &resource=https%3A%2F%2Fapi.example.com%2Fmcp",
    )
    .with_body(r#"{ "email": "<caller>", "password": "correct horse battery staple" }"#)
    .allowed_to_all_by("IdentityConnectedApps"),
    ask(
        "identity:ListConnectedApps",
        "identity:connected-app/*",
        Denied,
        "GET /api/v1/auth/connected-apps?userId=<owner>",
        r#"{ connectedApps(userId: "<owner>") { nodes { host } } }"#,
    ),
    ask(
        "identity:DisconnectApp",
        "identity:connected-app/<app>",
        HiddenUnlessReadable("identity.unknown_connected_app"),
        "DELETE /api/v1/auth/connected-apps/<app>",
        r#"mutation { disconnectApp(id: "<app>") }"#,
    ),
    // jobs
    ask(
        "jobs:ListDeadJobs",
        "jobs:dead-job/*",
        Denied,
        "GET /api/v1/jobs/dead",
        "{ deadJobs { nodes { id } } }",
    ),
    ask(
        "jobs:GetDeadJob",
        "jobs:dead-job/*",
        Denied,
        "GET /api/v1/jobs/dead",
        "{ deadJobs { nodes { id } } }",
    ),
    ask(
        "jobs:GetDeadJob",
        "jobs:dead-job/<job>",
        Hidden("jobs.not_found"),
        "GET /api/v1/jobs/dead/<job>",
        r#"{ deadJob(id: "<job>") { id } }"#,
    ),
    ask(
        "jobs:RetryDeadJob",
        "jobs:dead-job/<job>",
        HiddenUnlessReadable("jobs.not_found"),
        "POST /api/v1/jobs/dead/<job>/retry",
        r#"mutation { retryDeadJob(id: "<job>") }"#,
    ),
    ask(
        "jobs:DeleteDeadJob",
        "jobs:dead-job/<job>",
        HiddenUnlessReadable("jobs.not_found"),
        "DELETE /api/v1/jobs/dead/<job>",
        r#"mutation { deleteDeadJob(id: "<job>") }"#,
    ),
    // orders
    ask(
        "orders:PlaceOrder",
        "orders:order/*",
        Denied,
        "POST /api/v1/orders",
        "mutation { placeOrder(input: { totalCents: 100 }) { id } }",
    )
    .with_body(r#"{ "totalCents": 100 }"#)
    .allowed_to_all_by("OrdersSelfService"),
    ask(
        "orders:GetOrder",
        "orders:order/<order>",
        Hidden("orders.not_found"),
        "GET /api/v1/orders/<order>",
        r#"{ order(id: "<order>") { status } }"#,
    ),
    ask(
        "orders:ListOrders",
        "orders:order/*",
        Denied,
        "GET /api/v1/orders?customerId=<owner>",
        r#"{ orders(customerId: "<owner>") { nodes { id } } }"#,
    ),
    ask(
        "orders:GetOrder",
        "orders:order/*",
        Denied,
        "GET /api/v1/orders?customerId=<owner>",
        r#"{ orders(customerId: "<owner>") { nodes { id } } }"#,
    ),
    ask(
        "orders:CancelOrder",
        "orders:order/<order>",
        HiddenUnlessReadable("orders.not_found"),
        "POST /api/v1/orders/<order>/cancel",
        r#"mutation { cancelOrder(id: "<order>") { status } }"#,
    ),
    ask(
        "orders:GetOrder",
        "orders:order/<order>",
        Hidden("orders.not_found"),
        "POST /api/v1/orders/<order>/reorder",
        r#"mutation { reorder(id: "<order>") { id } }"#,
    ),
    ask(
        "orders:PlaceOrder",
        "orders:order/*",
        HiddenUnlessReadable("orders.not_found"),
        "POST /api/v1/orders/<order>/reorder",
        r#"mutation { reorder(id: "<order>") { id } }"#,
    )
    .allowed_to_all_by("OrdersSelfService"),
    // users
    ask(
        "users:GetUser",
        "users:user/${principal:Id}",
        Hidden("users.not_found"),
        "GET /api/v1/users/me",
        "{ me { name } }",
    )
    .allowed_to_all_by("UsersSelfService"),
    ask(
        "users:GetUser",
        "users:user/<owner>",
        Hidden("users.not_found"),
        "GET /api/v1/users/<owner>",
        r#"{ user(id: "<owner>") { name } }"#,
    ),
    ask(
        "users:ListUsers",
        "users:user/*",
        Denied,
        "GET /api/v1/users",
        "{ users { nodes { name } } }",
    ),
    ask(
        "users:GetUser",
        "users:user/*",
        Denied,
        "GET /api/v1/users",
        "{ users { nodes { name } } }",
    ),
    ask(
        "users:DeleteUser",
        "users:user/<owner>",
        HiddenUnlessReadable("users.not_found"),
        "DELETE /api/v1/users/<owner>",
        r#"mutation { deleteUser(id: "<owner>") }"#,
    ),
];

/// The actions that no request asks for, such as those that only the system
/// or a bridge asks for, each with the reason (ADR 0033).
const NO_REQUEST_ASKS: &[(&str, &str)] = &[
    (
        "jobs:ReceiveWebhook",
        "no module of this server's declares a webhook: framework/tests/hooks/webhooks.rs has one \
         that does",
    ),
    (
        "users:CorrectUser",
        "an operator corrects a user, with the `users correct` command",
    ),
];

/// The routes that ask for no action, and their GraphQL fields, each with
/// the reason: identity's flows that prove who the caller is (ADR 0033).
const ASK_FOR_NOTHING: &[(&str, Option<&str>, &str)] = &[
    (
        "POST /api/v1/auth/sign-up",
        Some("signUp"),
        "makes the account that the caller then is",
    ),
    (
        "POST /api/v1/auth/sign-in",
        Some("signIn"),
        "proves who the caller is with a password",
    ),
    (
        "POST /api/v1/auth/refresh",
        Some("refreshSession"),
        "proves it with a refresh token",
    ),
    (
        "POST /api/v1/auth/sign-out",
        Some("signOut"),
        "ends the session of a refresh token",
    ),
    (
        "POST /api/v1/auth/sign-out-others",
        Some("signOutOtherSessions"),
        "ends the other sessions of the user whose refresh token it is",
    ),
    (
        "POST /api/v1/auth/verify-email",
        Some("verifyEmail"),
        "proves it with the token of an emailed link",
    ),
    (
        "POST /api/v1/auth/resend-verification",
        Some("resendEmailVerification"),
        "emails the caller's own address, and needs a signed-in user",
    ),
    (
        "POST /api/v1/auth/request-password-reset",
        Some("requestPasswordReset"),
        "emails the account's own address, and says nothing of it to the caller",
    ),
    (
        "POST /api/v1/auth/reset-password",
        Some("resetPassword"),
        "proves it with the token of an emailed link",
    ),
    (
        "POST /api/v1/auth/token",
        None,
        "proves which service account the caller is with a client secret, or which app that a \
         person let in, with a code or a refresh token",
    ),
    (
        "GET /api/v1/auth/authorize",
        None,
        "says which app asks a person for their account, before they sign in",
    ),
    (
        "POST /api/v1/incoming-webhooks/{name}",
        None,
        "answers 404 for each name, as long as no module declares a webhook",
    ),
];

/// What an admin sets up before each request: a role, a group and a policy
/// that others hold, one of each to spare, and the feature that `reorder`
/// needs.
const SETUP: &[(&str, Option<&str>)] = &[
    ("PUT /api/v1/policies/Held", Some(READ_USERS)),
    ("PUT /api/v1/policies/Spare", Some(READ_USERS)),
    ("PUT /api/v1/roles/held", Some("{}")),
    ("PUT /api/v1/roles/held/policies/Held", None),
    ("PUT /api/v1/roles/spare", Some("{}")),
    ("PUT /api/v1/groups/held", Some("{}")),
    ("PUT /api/v1/groups/held/roles/held", None),
    ("PUT /api/v1/groups/held/policies/Held", None),
    ("PUT /api/v1/groups/held/members/<owner>", None),
    ("PUT /api/v1/groups/held/members/<robot>", None),
    ("PUT /api/v1/groups/spare", Some("{}")),
    ("PUT /api/v1/users/<owner>/roles/held", None),
    ("PUT /api/v1/users/<owner>/policies/Held", None),
    ("PUT /api/v1/service-accounts/<robot>/roles/held", None),
    ("PUT /api/v1/service-accounts/<robot>/policies/Held", None),
    (
        "PUT /api/v1/features/orders:Reorder",
        Some(r#"{ "everyone": true }"#),
    ),
];

const READ_USERS: &str = r#"{ "document": { "Statement": [
    { "Effect": "Allow", "Action": "users:GetUser", "Resource": "*" }] } }"#;

/// What an admin reads before and after the requests, to see what they
/// changed. [`Table::check_requests`] adds what no admin can read, such as
/// who is still signed in, and the emails sent.
const STATE: &[&str] = &[
    "/api/v1/policies",
    "/api/v1/roles",
    "/api/v1/groups",
    "/api/v1/groups/held/members",
    "/api/v1/groups/spare/members",
    "/api/v1/users",
    "/api/v1/users/<owner>/roles",
    "/api/v1/users/<owner>/policies",
    "/api/v1/service-accounts",
    "/api/v1/service-accounts/<robot>/roles",
    "/api/v1/service-accounts/<robot>/policies",
    "/api/v1/service-accounts/<robot>/secrets",
    "/api/v1/auth/connected-apps?userId=<owner>",
    "/api/v1/auth/connected-apps?userId=<plain>",
    "/api/v1/auth/connected-apps?userId=<broad>",
    "/api/v1/auth/connected-apps?userId=<allowed>",
    "/api/v1/features",
    "/api/v1/files?ownerId=<owner>",
    "/api/v1/files?ownerId=<plain>",
    "/api/v1/files?ownerId=<broad>",
    "/api/v1/files?ownerId=<allowed>",
    "/api/v1/orders?customerId=<owner>",
    "/api/v1/orders?customerId=<plain>",
    "/api/v1/orders?customerId=<broad>",
    "/api/v1/orders?customerId=<allowed>",
    "/api/v1/jobs/dead",
    "/api/v1/audit/changes?limit=100",
];

/// An app where someone else, `owner`, has one of everything that the rows
/// name: `<order>` and the like stand for their ids.
async fn world() -> World {
    let app = TestApp::with_apps().await;
    let admin = app.admin("admin@example.com").await;
    let owner = app.sign_up("owner@example.com").await;

    let order = app.seed_order(&owner, 1250).await.to_string();
    let files = "/api/v1/files?name=notes.txt";
    let file = id(app.upload_as(&owner, files, None, b"Notes.").await);
    connect(&app, &owner).await;
    let connected = apps_of(&app, &owner).await[0]["id"].clone();
    let connected = connected.as_str().expect("an id").to_owned();
    let robots = "/api/v1/service-accounts";
    let robot = json!({ "name": "robot" });
    let robot = id(app.post_as(&admin, robots, robot).await);
    let secrets = format!("{robots}/{robot}/secrets");
    let secret = app.post_as(&admin, &secrets, json!({})).await;
    let client_secret = secret.body["clientSecret"].as_str().expect("the secret");
    let robot = signed_in(&app, &robot, client_secret).await;
    let job = doomed(&app).await;
    app.run_jobs().await;
    let ids = vec![
        ("<robot>", robot.id.clone()),
        ("<order>", order),
        ("<file>", file),
        ("<app>", connected),
        ("<secret>", id(secret)),
        ("<job>", job),
    ];

    World::new(app, admin, owner, ids).with_session(
        "the robot's session",
        robot,
        "/api/v1/service-accounts/<robot>",
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn each_action_refuses_a_caller_whom_no_policy_allows_it() {
    TABLE.check_requests(world).await;
}

#[test]
fn every_action_has_a_request_that_is_refused() {
    TABLE.check_every_action(&server::program());
}

/// Two routes can ask for one action, and either can ask for it wrongly, so
/// each has a row, not only each action.
#[tokio::test]
async fn every_route_and_field_has_a_row() {
    TABLE.check_every_route_and_field(&server::program()).await;
}
