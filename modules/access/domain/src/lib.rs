//! Access domain (authorization): IAM-style policies, the roles they are
//! attached to, and how they are evaluated.
//!
//! - A **policy** is a JSON document of statements, in the grammar of AWS
//!   IAM: each statement allows or denies **actions** (`orders:CancelOrder`)
//!   on **resources** (`urn:bento::orders:order/*`), optionally under **conditions**
//!   (`StringEquals orders:CustomerId ${principal:Id}`).
//! - A **role** is who policies apply to. Users are given roles; every
//!   signed-in user also holds `authenticated`, every anonymous caller
//!   `anonymous`.
//! - A **group** holds users. Its members hold the roles given to it, and
//!   the policies attached to it apply to them. A policy may also be
//!   attached to one user.
//! - **Evaluation** denies by default; any matching `Deny` wins over any
//!   `Allow`. Use cases never see this: they ask `kernel::Authorizer`,
//!   which the access application layer implements.

mod admins;
pub mod authorization;
mod built_in;
mod catalog;
mod condition;
mod document;
mod error;
mod evaluation;
mod glob;
mod group;
mod holder;
mod id;
mod layers;
mod pattern;
mod policy;
mod ports;
mod principal;
mod role;
mod shipped;
mod stored;

pub use admins::{Admins, Power, Powers};
pub use built_in::Synced;
pub use catalog::Catalog;
pub use document::{Effect, PolicyDocument, VERSION};
pub use error::{AccessError, DoesNotCount};
pub use evaluation::{
    Asked, CURRENT_TIME, Context, GLOBAL_KEYS, Layer, PRINCIPAL_GROUP, PRINCIPAL_ID,
    PRINCIPAL_ROLE, PRINCIPAL_TENANT, SOURCE_IP, Verdict, evaluate,
};
pub use group::{Group, GroupName, Member};
pub use holder::{BrokenHolder, Emptied, EmptyHolder, GrantKind, HolderId, TakenAway};
pub use id::{GroupId, PolicyId, RoleId};
pub use layers::Whose;
pub use policy::{MAX_DESCRIPTION_CHARS, Policy, PolicyName};
pub use ports::{
    CallerPolicies, ChangeLog, GrantRepository, GroupRepository, KnownPrincipals, Layers,
    PolicyRepository, PolicySource, RoleRepository,
};
pub use principal::Principal;
pub use role::{Role, RoleName};
pub use shipped::Shipped;
pub use stored::{Holds, Standing, Stored, StoredGrants, StoredPolicy};
