//! Users domain: what a user is and the rules it follows.
//!
//! No I/O and no frameworks. Anything the domain needs from the outside
//! world is a trait here ([`UserRepository`]), implemented in
//! `users-infrastructure`.

mod email;
mod error;
mod name;
pub mod permissions;
mod ports;
mod user;

pub use email::Email;
pub use error::UserError;
pub use name::UserName;
pub use ports::UserRepository;
pub use user::{User, UserId};
