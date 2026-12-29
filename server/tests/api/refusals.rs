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

use std::collections::BTreeSet;

use axum::{
    body::Body,
    http::{Method, header},
};
use kernel::URN_PREFIX;
use serde_json::{Value, json};
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::{
    connected_apps::{apps_of, connect},
    jobs::doomed,
    openapi::{document, operations},
    service_accounts::signed_in,
    support::{PASSWORD, TestApp, TestResponse, TestUser, names},
};

/// A REST route, and the GraphQL field that does the same, with one action
/// that they ask for. A route that asks for two has a row for each.
///
/// `<order>` and the like stand for the ids of what [`World`] holds, and
/// `<password>` for the one that every caller has, `<caller>` for the email
/// of whoever sends the request.
#[derive(Clone, Copy)]
struct Ask {
    action: &'static str,
    /// The resource it is asked on, after `urn:bento::`: someone else's, every
    /// one of a type (`orders:order/*`), the caller's own, or the one that the
    /// request makes (`files:file/<new>`).
    resource: &'static str,
    refusal: Refusal,
    /// The method and the path.
    rest: &'static str,
    /// The route's body, if it takes one.
    body: Option<&'static str>,
    /// `None` where only REST does it.
    graphql: Option<&'static str>,
    /// The built-in policy that allows every user this, if one does. It is
    /// detached first.
    self_service: Option<&'static str>,
}

/// How a use case refuses: which of the `Authorizer`'s methods it asks with.
#[derive(Clone, Copy)]
enum Refusal {
    /// `authorize`: 403.
    Denied,
    /// `authorize_or_hide`: 404 with this code, as if there were no such
    /// resource.
    Hidden(&'static str),
    /// `authorize_or_hide_unless_readable`: the same 404, but 403 for a
    /// caller who may read the resource.
    HiddenUnlessReadable(&'static str),
}

use Refusal::{Denied, Hidden, HiddenUnlessReadable};

const fn ask(
    action: &'static str,
    resource: &'static str,
    refusal: Refusal,
    rest: &'static str,
    graphql: &'static str,
) -> Ask {
    Ask {
        graphql: Some(graphql),
        ..rest_only(action, resource, refusal, rest)
    }
}

const fn rest_only(
    action: &'static str,
    resource: &'static str,
    refusal: Refusal,
    rest: &'static str,
) -> Ask {
    Ask {
        action,
        resource,
        refusal,
        rest,
        body: None,
        graphql: None,
        self_service: None,
    }
}

impl Ask {
    const fn with_body(self, body: &'static str) -> Self {
        Self {
            body: Some(body),
            ..self
        }
    }

    const fn allowed_to_all_by(self, policy: &'static str) -> Self {
        Self {
            self_service: Some(policy),
            ..self
        }
    }
}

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
const NO_REQUEST_ASKS: &[(&str, &str)] = &[];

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
/// changed. [`World::state`] adds what no admin can read.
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

/// An app where someone else has one of everything that the rows name, and
/// the callers who send the requests of one row.
struct World {
    app: TestApp,
    admin: TestUser,
    /// Has the order and the file, and let an app in.
    owner: TestUser,
    /// A service account, signed in.
    robot: TestUser,
    /// May do what every user may.
    plain: TestUser,
    /// May do everything but what the row asks. A use case that asks for
    /// another action, or on another resource, lets them through.
    broad: TestUser,
    /// May do what the request's rows ask, and nothing else, not even what
    /// every user may. A use case that asks for anything else refuses them.
    allowed: TestUser,
    /// What stands for each id or password in a row, and what it is.
    ids: Vec<(&'static str, String)>,
}

impl World {
    async fn new(ask: &Ask) -> Self {
        let app = TestApp::with_apps().await;
        let admin = app.admin("admin@example.com").await;
        let owner = app.sign_up("owner@example.com").await;
        let plain = app.sign_up("plain@example.com").await;
        let broad = app.sign_up("broad@example.com").await;
        let allowed = app.sign_up("allowed@example.com").await;

        let id = |made: TestResponse| made.body["id"].as_str().expect("an id").to_owned();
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
            ("<owner>", owner.id.clone()),
            ("<robot>", robot.id.clone()),
            ("<plain>", plain.id.clone()),
            ("<broad>", broad.id.clone()),
            ("<allowed>", allowed.id.clone()),
            ("<order>", order),
            ("<file>", file),
            ("<app>", connected),
            ("<secret>", id(secret)),
            ("<job>", job),
            // For a policy: any id, which is 36 characters long, and no `*`.
            ("<new>", "?".repeat(36)),
            ("<password>", PASSWORD.to_owned()),
            ("<new password>", Uuid::now_v7().to_string()),
        ];
        let world = Self {
            app,
            admin,
            owner,
            robot,
            plain,
            broad,
            allowed,
            ids,
        };

        for (request, body) in SETUP {
            world.set_up(request, *body).await;
        }
        if let Some(policy) = ask.self_service {
            let attached = format!("/api/v1/roles/authenticated/policies/{policy}");
            world.set_up(&format!("DELETE {attached}"), None).await;
        }
        let (all_but, only) = (world.all_but(ask), world.only(ask));
        world.allow(&world.broad, "Broad", all_but).await;
        world.allow(&world.allowed, "Allowed", only).await;
        world
    }

    /// Statements that allow everything but what `ask` asks.
    fn all_but(&self, ask: &Ask) -> Value {
        json!([
            { "Effect": "Allow", "NotAction": ask.action, "Resource": "*" },
            { "Effect": "Allow", "Action": ask.action, "NotResource": self.urn(ask) },
        ])
    }

    /// Statements that allow what the rows of `ask`'s request ask, and deny
    /// everything else, also what the built-in policies allow every user.
    fn only(&self, ask: &Ask) -> Value {
        let rows: Vec<&Ask> = ASKS.iter().filter(|row| row.rest == ask.rest).collect();
        let actions: BTreeSet<&str> = rows.iter().map(|row| row.action).collect();
        let mut statements = vec![
            json!({ "Effect": "Allow", "Action": "*", "Resource": "*" }),
            json!({ "Effect": "Deny", "NotAction": actions, "Resource": "*" }),
        ];
        for action in actions {
            let same = rows.iter().filter(|row| row.action == action);
            let on: Vec<String> = same.map(|row| self.urn(row)).collect();
            statements.push(json!({ "Effect": "Deny", "Action": action, "NotResource": on }));
        }
        statements.into()
    }

    /// Gives `user` a policy of their own.
    async fn allow(&self, user: &TestUser, policy: &str, statements: Value) {
        let document = json!({ "document": { "Statement": statements } }).to_string();
        let put = format!("PUT /api/v1/policies/{policy}");
        self.set_up(&put, Some(&document)).await;
        let attach = format!("PUT /api/v1/users/{}/policies/{policy}", user.id);
        self.set_up(&attach, None).await;
    }

    /// The resource that `ask` is asked on, for a policy, where a `*` would
    /// match every id too: `${*}` matches only the `*` of a list.
    fn urn(&self, ask: &Ask) -> String {
        let resource = self.fill(ask.resource).replace('*', "${*}");
        format!("{URN_PREFIX}:{resource}")
    }

    async fn set_up(&self, request: &str, body: Option<&str>) {
        let (answer, got) = self.rest(&self.admin, request, body).await;
        assert_eq!(answer, DONE, "{request}: {got}");
    }

    /// Sends `request` as `user`. Returns [`DONE`], or how it was refused,
    /// and the body.
    async fn send(&self, user: &TestUser, request: Request) -> (String, Value) {
        match request {
            Request::Rest(request, body) => self.rest(user, request, body).await,
            Request::GraphQl(operation) => self.graphql(user, operation).await,
        }
    }

    /// Refusals read `403 authorization.denied`.
    async fn rest(&self, user: &TestUser, request: &str, body: Option<&str>) -> (String, Value) {
        let request = self.fill(request);
        let (method, path) = request.split_once(' ').expect("a method and a path");
        let bearer = format!("Bearer {}", user.access_token);
        let mut headers = vec![(header::AUTHORIZATION, bearer)];
        if body.is_some() {
            headers.push((header::CONTENT_TYPE, "application/json".to_owned()));
        }
        let method = Method::from_bytes(method.as_bytes()).expect("a method");
        let body = body.unwrap_or_default().replace("<caller>", &user.email);
        let body = Body::from(self.fill(&body));
        let response = self.app.send_raw(method, path, body, &headers).await;
        // A file's content is not JSON: `null` stands for it.
        let body: Value = serde_json::from_slice(&response.body).unwrap_or_default();
        let answer = if response.status.is_success() {
            DONE.to_owned()
        } else {
            let code = body["code"].as_str().unwrap_or_default();
            format!("{} {code}", response.status.as_u16())
        };
        (answer, body)
    }

    /// Refusals read `FORBIDDEN authorization.denied`, or `null`.
    async fn graphql(&self, user: &TestUser, operation: &str) -> (String, Value) {
        let operation = self.fill(operation);
        let body = self.app.graphql_as(user, &operation, json!({})).await;
        let value = body["data"]
            .as_object()
            .and_then(|fields| fields.values().next());
        let answer = if let Some(error) = body["errors"].get(0) {
            let text = |key: &str| error["extensions"][key].as_str().unwrap_or_default();
            format!("{} {}", text("code"), text("reason"))
        } else if value.is_none_or(Value::is_null) {
            "null".to_owned()
        } else {
            DONE.to_owned()
        };
        (answer, body)
    }

    /// `text`, with each id and password in place of what stands for it.
    fn fill(&self, text: &str) -> String {
        self.ids
            .iter()
            .fold(text.to_owned(), |text, (name, id)| text.replace(name, id))
    }

    /// Whatever a request could change: what an admin reads, which is a 404
    /// for what it deleted; whether others are still signed in, and each
    /// caller still signs in with the password that they signed up with; how
    /// many jobs it queued; and how many emails were sent and files' contents
    /// stored.
    async fn state(&self) -> Vec<(&'static str, Value)> {
        let mut state = Vec::new();
        for path in STATE {
            let read = self.app.get_as(&self.admin, &self.fill(path)).await;
            state.push((*path, read.body));
        }
        let owner = self.app.get_as(&self.owner, "/api/v1/users/me").await;
        state.push(("the owner's session", owner.body));
        let itself = self.fill("/api/v1/service-accounts/<robot>");
        let robot = self.app.get_as(&self.robot, &itself).await;
        state.push(("the robot's session", robot.body));
        for caller in [&self.plain, &self.broad, &self.allowed] {
            let signed_in = self.app.sign_in(&caller.email, PASSWORD).await;
            let status = signed_in.status.as_u16();
            state.push(("whether a caller's password works", json!(status)));
        }
        state.push(("the jobs", json!(self.app.run_jobs().await)));
        state.push(("the emails", json!(self.app.emails().await.len())));
        state.push(("the files' contents", json!(self.app.file_contents())));
        state
    }
}

/// What answers a request that was let through: a 2xx, or a field's value.
const DONE: &str = "done";

/// One request of a row.
#[derive(Clone, Copy)]
enum Request {
    /// The method and the path, and the body.
    Rest(&'static str, Option<&'static str>),
    GraphQl(&'static str),
}

impl Request {
    /// Whether it changes something.
    fn writes(self) -> bool {
        match self {
            Self::Rest(request, _) => !request.starts_with("GET "),
            Self::GraphQl(operation) => operation.starts_with("mutation"),
        }
    }
}

impl Ask {
    fn requests(&self) -> impl Iterator<Item = Request> {
        let graphql = self.graphql.map(Request::GraphQl);
        [Request::Rest(self.rest, self.body)]
            .into_iter()
            .chain(graphql)
    }
}

impl Refusal {
    /// What refuses a caller who may read the resource, or who may not, over
    /// REST and over GraphQL. A query for one thing is `null` when there is
    /// none that its caller may read.
    fn answers(self, may_read: bool) -> Vec<String> {
        match self {
            Hidden(code) => vec![
                format!("404 {code}"),
                format!("NOT_FOUND {code}"),
                "null".to_owned(),
            ],
            HiddenUnlessReadable(code) if !may_read => Hidden(code).answers(may_read),
            Denied | HiddenUnlessReadable(_) => vec![
                "403 authorization.denied".to_owned(),
                "FORBIDDEN authorization.denied".to_owned(),
            ],
        }
    }
}

/// Sends `request` as callers whom no policy allows what `ask` says, then as
/// one whom a policy does. Says what was wrong, if anything was.
async fn check(ask: &'static Ask, request: Request) -> Result<(), String> {
    let world = World::new(ask).await;
    let (Request::Rest(text, _) | Request::GraphQl(text)) = request;
    let wrong = |what: String| Err(format!("{}: {text}: {what}", ask.action));

    let before = world.state().await;
    for (caller, may, may_read) in [
        (&world.plain, "what every user may", false),
        (&world.broad, "everything but this", true),
    ] {
        let answers = ask.refusal.answers(may_read);
        let (answer, body) = world.send(caller, request).await;
        if !answers.contains(&answer) {
            return wrong(format!(
                "a caller who may do {may} got {answer}, not {}: {body}",
                answers.join(" or ")
            ));
        }
    }
    let after = world.state().await;
    let mut both = before.iter().zip(&after);
    if let Some(((what, before), (_, after))) = both.find(|(before, after)| before != after) {
        return wrong(format!(
            "was refused, but changed {what} from {before} to {after}"
        ));
    }

    // So the request is right, what it names is there, only the policies
    // refused it, and the state shows what it changes.
    let (answer, body) = world.send(&world.allowed, request).await;
    if answer != DONE {
        return wrong(format!(
            "a caller who may do only what its rows in ASKS say got {answer}: {body}"
        ));
    }
    if request.writes() && world.state().await == after {
        return wrong("changed nothing that STATE reads: add what shows it".to_owned());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn each_action_refuses_a_caller_whom_no_policy_allows_it() {
    let mut checks = JoinSet::new();
    for ask in ASKS {
        for request in ask.requests() {
            checks.spawn(check(ask, request));
        }
    }

    let answers = checks.join_all().await;

    let mut wrong: Vec<String> = answers.into_iter().filter_map(Result::err).collect();
    wrong.sort_unstable();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Fails, naming them, unless `listed` here is what the app has. `fix` says
/// what to do about one that is missing.
fn assert_same(what: &str, has: &BTreeSet<String>, listed: &BTreeSet<String>, fix: &str) {
    let missing: Vec<&String> = has.difference(listed).collect();
    assert!(
        missing.is_empty(),
        "server/tests/api/refusals.rs leaves out the {what} {missing:?}: {fix}"
    );
    let unknown: Vec<&String> = listed.difference(has).collect();
    assert!(
        unknown.is_empty(),
        "server/tests/api/refusals.rs lists the {what} {unknown:?}, which no module has"
    );
}

#[test]
fn every_action_has_a_request_that_is_refused() {
    let declared = server::program()
        .catalog()
        .expect("the catalog")
        .actions()
        .map(|action| action.name().to_owned())
        .collect();

    let asked = ASKS.iter().map(|ask| ask.action);
    let listed = asked
        .chain(NO_REQUEST_ASKS.iter().map(|(action, _)| *action))
        .map(str::to_owned)
        .collect();
    let fix = "add to ASKS the requests that ask for each, or, if none does, add it to \
               NO_REQUEST_ASKS with the reason";
    assert_same("actions", &declared, &listed, fix);
}

/// Two routes can ask for one action, and either can ask for it wrongly, so
/// each has a row, not only each action.
#[tokio::test]
async fn every_route_and_field_has_a_row() {
    let routes: BTreeSet<String> = operations(&document().await)
        .into_iter()
        .map(|(path, method, _)| format!("{} {path}", method.to_uppercase()))
        .collect();
    let introspection =
        "{ __schema { queryType { fields { name } } mutationType { fields { name } } } }";
    let schema = TestApp::with_graphql(false, true)
        .await
        .graphql(introspection, json!({}))
        .await;
    let root = &schema["data"]["__schema"];
    let fields = names(&root["queryType"]["fields"])
        .into_iter()
        .chain(names(&root["mutationType"]["fields"]))
        .map(str::to_owned)
        .collect();

    let fix = "add to ASKS a row for each action that it asks for, or, if it asks for none, add \
               it to ASK_FOR_NOTHING with the reason";
    let asked = ASKS.iter().map(|ask| route(&routes, ask.rest));
    let exempt = ASK_FOR_NOTHING
        .iter()
        .map(|(route, _, _)| (*route).to_owned());
    assert_same("routes", &routes, &asked.chain(exempt).collect(), fix);
    let asked = ASKS.iter().filter_map(|ask| ask.graphql.map(field));
    let exempt = ASK_FOR_NOTHING.iter().filter_map(|(_, field, _)| *field);
    let listed = asked.chain(exempt).map(str::to_owned).collect();
    assert_same("fields", &fields, &listed, fix);
}

/// The route of `routes` that `request` reaches: of those whose parameters
/// it fills, the one with the fewest, as the router picks it.
fn route(routes: &BTreeSet<String>, request: &str) -> String {
    let path = request.split('?').next().unwrap_or_default();
    routes
        .iter()
        .filter(|route| {
            route.split('/').count() == path.split('/').count()
                && route
                    .split('/')
                    .zip(path.split('/'))
                    .all(|(route, path)| route == path || route.starts_with('{'))
        })
        .min_by_key(|route| route.matches('{').count())
        .cloned()
        .unwrap_or_else(|| path.to_owned())
}

/// The field of `Query` or `Mutation` that `operation` selects.
fn field(operation: &'static str) -> &'static str {
    let (_, selection) = operation.split_once('{').expect("a selection");
    let mut words = selection.split(|letter: char| !letter.is_alphanumeric());
    words.find(|word| !word.is_empty()).unwrap_or_default()
}
