//! Users domain: what a user is and the rules it follows.
//!
//! No I/O and no frameworks. Anything the domain needs from the outside
//! world is a trait here ([`UserRepository`], [`Erasures`]), implemented in
//! `users-infrastructure`, or, for what another module has
//! ([`UserSessions`], [`ServiceAccounts`]), answered by that module through
//! a bridge in the server.

pub mod authorization;
mod email;
mod error;
pub mod jobs;
mod name;
mod ports;
mod user;

pub use email::Email;
pub use error::{SessionsNotEnded, UserError};
pub use name::UserName;
pub use ports::{
    ChangeLog, Erasure, Erasures, LastPass, OfServiceAccount, ServiceAccounts, UserRepository,
    UserSessions,
};
pub use user::{Corrected, Correction, StoredAddress, User, UserId};
