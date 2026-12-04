//! The permissions the users module checks. The access module grants them
//! to roles.

use kernel::Permission;

/// List every user.
pub const LIST_USERS: Permission = Permission::new("users.list");

/// Read any user, not only yourself.
pub const READ_ANY_USER: Permission = Permission::new("users.read_any");
