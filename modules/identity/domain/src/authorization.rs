//! What the identity module tells the access module: the actions its own
//! use cases ask about, and the policies it ships (in `policies/`).
//!
//! Signing up and in need no permission: the caller has no identity yet.
//! What is asked about is what a signed-in user changes about how they sign
//! in, their password so far (ADR 0155), and which apps they connect to their
//! account (ADR 0165), the managing of service accounts, and reading the
//! record of who changed what (ADR 0041).

use kernel::{AccessRequest, Action, BuiltInPolicy, ConditionKey, ModuleAccess};
use uuid::Uuid;

use crate::{ConnectedApp, SessionId};

/// Changing one's own password while signed in (ADR 0155). It acts on the
/// [`user`]. Setting a new one with a reset link asks nothing (ADR 0033).
pub const CHANGE_PASSWORD: Action = Action::new("identity:ChangePassword");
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

/// Letting an app into one's account: asked once the password has shown
/// whose it is.
pub const CONNECT_APP: Action = Action::new("identity:ConnectApp");
pub const LIST_CONNECTED_APPS: Action = Action::new("identity:ListConnectedApps");
pub const DISCONNECT_APP: Action = Action::new("identity:DisconnectApp");

/// Whose account the app is connected to, or whose apps are listed.
/// `"${principal:Id}"` in a condition means the caller.
pub const OWNER_ID: ConditionKey = ConditionKey::new("identity:OwnerId");

/// `urn:bento::users:user/<id>`: what a user's changes to how they sign in
/// act on. The users module's name for the user, which the access module
/// uses too, for their roles, groups and policies.
pub fn user(id: Uuid) -> String {
    kernel::urn("users", "user", id)
}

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

/// Every connected app: what connecting and listing them act on.
pub const ALL_CONNECTED_APPS: &str = kernel::urn!("identity", "connected-app", "*");

/// `urn:bento::identity:connected-app/<id>`: what disconnecting an app acts
/// on.
pub fn connected_app(id: SessionId) -> String {
    kernel::urn("identity", "connected-app", id.as_uuid())
}

/// A request to perform `action` on `app`, with its fact: whose it is.
pub fn on_connected_app(action: Action, app: &ConnectedApp) -> AccessRequest {
    action
        .on(connected_app(app.id()))
        .with(OWNER_ID, app.user_id())
}

/// A request to perform `action` on every app, [`ALL_CONNECTED_APPS`], that
/// is, or is about to be, connected to the account of the user `owner_id`.
pub fn on_apps_of(owner_id: Uuid, action: Action) -> AccessRequest {
    action.on(ALL_CONNECTED_APPS).with(OWNER_ID, owner_id)
}

/// Every record of a change to service accounts, their secrets and
/// connected apps: what listing them acts on.
pub const ALL_CHANGES: &str = kernel::urn!("identity", "change", "*");

pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {
    module: "identity",
    actions: &[
        CHANGE_PASSWORD,
        LIST_SERVICE_ACCOUNTS,
        CREATE_SERVICE_ACCOUNT,
        GET_SERVICE_ACCOUNT,
        DELETE_SERVICE_ACCOUNT,
        LIST_CLIENT_SECRETS,
        CREATE_CLIENT_SECRET,
        REVOKE_CLIENT_SECRET,
        LIST_CHANGES,
        CONNECT_APP,
        LIST_CONNECTED_APPS,
        DISCONNECT_APP,
    ],
    resource_types: &[
        "service-account",
        "client-secret",
        "change",
        "connected-app",
    ],
    condition_keys: &[OWNER_ID],
    policies: &[
        // Apart from the service accounts' policy, since a start attaches a
        // policy only as it creates it (ADR 0155): what users may change
        // about how they sign in, of which more is to come, goes here.
        BuiltInPolicy {
            name: "IdentityUserSelfService",
            description: "For users: change your own password.",
            document: include_str!("../policies/IdentityUserSelfService.json"),
            attach_to: &["authenticated"],
        },
        // Of its own too: whoever detaches it, so that users connect no app,
        // leaves them the rest.
        BuiltInPolicy {
            name: "IdentityConnectedApps",
            description: "For users: connect apps to your own account, and list and disconnect \
                          them.",
            document: include_str!("../policies/IdentityConnectedApps.json"),
            attach_to: &["authenticated"],
        },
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
    revision: 3,
    retired_policies: &[],
};

#[cfg(test)]
mod tests {
    use kernel::Timestamp;

    use super::*;
    use crate::{AppAddress, CodeChallenge, Connection, ReturnAddress};

    #[test]
    fn requests_about_an_app_say_whose_it_is() {
        let ada = Uuid::now_v7();
        let asked = Connection {
            address: AppAddress::parse("https://claude.ai/oauth/client").unwrap(),
            name: None,
            resource: "https://api.example.com/mcp".to_owned(),
            return_address: ReturnAddress::parse("https://claude.ai/callback").unwrap(),
            challenge: CodeChallenge::from_slice(&[7; 32]).unwrap(),
        };
        let (app, _, _) = ConnectedApp::connect(ada, asked, Timestamp::now());

        let one = on_connected_app(DISCONNECT_APP, &app);
        let all = on_apps_of(ada, LIST_CONNECTED_APPS);

        assert_eq!(
            one.resource(),
            format!("urn:bento::identity:connected-app/{}", app.id().as_uuid())
        );
        assert_eq!(all.resource(), ALL_CONNECTED_APPS, "it names no app");
        for request in [one, all] {
            assert_eq!(request.values(OWNER_ID), Some(&[ada.to_string()][..]));
        }
    }
}
