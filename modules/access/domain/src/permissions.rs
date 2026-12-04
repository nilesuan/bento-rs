//! The permissions the access module checks.

use kernel::Permission;

/// See every role, and assign and revoke roles.
pub const MANAGE_ROLES: Permission = Permission::new("access.manage");
