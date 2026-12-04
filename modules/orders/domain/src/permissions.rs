//! The permissions the orders module checks. The access module grants them
//! to roles. Customers need none to work with their own orders.

use kernel::Permission;

/// Read any customer's orders.
pub const READ_ANY_ORDER: Permission = Permission::new("orders.read_any");

/// Cancel any customer's orders.
pub const CANCEL_ANY_ORDER: Permission = Permission::new("orders.cancel_any");
