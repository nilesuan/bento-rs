//! What the audit module asks the authorizer (`kernel::Authorizer`).
//!
//! A record of who holds what is itself sensitive, so no built-in policy
//! allows listing them but `AdministratorAccess`, which allows every
//! action. The access module checks every policy against [`MODULE_ACCESS`].

use kernel::{Action, ModuleAccess, ResourceType};

/// Listing every module's records of changes, as one list.
pub const LIST_CHANGES: Action = Action::new("audit:ListChanges");

/// Every module's records of changes: what listing acts on.
pub const ALL_CHANGES: &str = kernel::urn!("audit", "change", "*");

pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {
    module: "audit",
    actions: &[LIST_CHANGES],
    resource_types: &[ResourceType::new("change").of_both()],
    condition_keys: &[],
    policies: &[],
    revision: 1,
    retired_policies: &[],
};
