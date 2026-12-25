//! What the identity module tells the access module: the actions its own
//! use cases ask about, and the policies it ships (in `policies/`).
//!
//! Signing up and in need no permission: the caller has no identity yet.
//! What is asked about is the managing of service accounts, and reading
//! the record of who managed them (ADR 0041).

use kernel::{Action, BuiltInPolicy, ModuleAccess};
use uuid::Uuid;

pub const LIST_SERVICE_ACCOUNTS: Action = Action::new("identity:ListServiceAccounts");
pub const CREATE_SERVICE_ACCOUNT: Action = Action::new("identity:CreateServiceAccount");
pub const GET_SERVICE_ACCOUNT: Action = Action::new("identity:GetServiceAccount");
pub const DELETE_SERVICE_ACCOUNT: Action = Action::new("identity:DeleteServiceAccount");
pub const LIST_CLIENT_SECRETS: Action = Action::new("identity:ListClientSecrets");
pub const CREATE_CLIENT_SECRET: Action = Action::new("identity:CreateClientSecret");
pub const REVOKE_CLIENT_SECRET: Action = Action::new("identity:RevokeClientSecret");
/// Reading who created and deleted service accounts, and created and
/// revoked their client secrets, and when (ADR 0041). No built-in policy
/// allows it but `AdministratorAccess`.
pub const LIST_CHANGES: Action = Action::new("identity:ListChanges");

/// Every service account: what listing and creating them act on.
pub const ALL_SERVICE_ACCOUNTS: &str = kernel::urn!("identity", "service-account", "*");

/// `urn:bento::identity:service-account/<id>`: what getting and deleting a service
/// account, and managing its secrets, act on. The access module names it
/// the same way, for its roles, groups and policies.
pub fn service_account(id: Uuid) -> String {
    kernel::urn("identity", "service-account", id)
}

/// `urn:bento::identity:client-secret/<id>`: a client secret, as the record
/// of its creation and revocation names it. What managing a secret acts on
/// is its service account.
pub fn client_secret(id: Uuid) -> String {
    kernel::urn("identity", "client-secret", id)
}

/// Every record of a change to service accounts and their secrets: what
/// listing them acts on.
pub const ALL_CHANGES: &str = kernel::urn!("identity", "change", "*");

pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {
    module: "identity",
    actions: &[
        LIST_SERVICE_ACCOUNTS,
        CREATE_SERVICE_ACCOUNT,
        GET_SERVICE_ACCOUNT,
        DELETE_SERVICE_ACCOUNT,
        LIST_CLIENT_SECRETS,
        CREATE_CLIENT_SECRET,
        REVOKE_CLIENT_SECRET,
        LIST_CHANGES,
    ],
    resource_types: &["service-account", "client-secret", "change"],
    condition_keys: &[],
    policies: &[
        BuiltInPolicy {
            name: "IdentitySelfService",
            description: "For service accounts: see your own account, and rotate your own \
                          client secrets.",
            document: include_str!("../policies/IdentitySelfService.json"),
            attach_to: &["service"],
        },
        BuiltInPolicy {
            name: "IdentityReadOnlyAccess",
            description: "See every service account, and when its client secrets expire.",
            document: include_str!("../policies/IdentityReadOnlyAccess.json"),
            attach_to: &[],
        },
    ],
    revision: 1,
    retired_policies: &[],
};
