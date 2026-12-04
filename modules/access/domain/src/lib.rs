//! Access domain (authorization): roles and the permissions they grant.
//!
//! A permission is something a module checks (`orders.read_any`, declared
//! in that module's domain). A role is a named set of grants, defined in a
//! migration. Users hold roles. The identity module puts the grants of a
//! user's roles in their access token, and use cases check them through
//! [`kernel::Actor`].

mod error;
pub mod permissions;
mod ports;
mod role;

pub use error::AccessError;
pub use ports::{KnownUsers, RoleRepository};
pub use role::{Role, RoleName};
