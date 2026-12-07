//! Audit transport adapters: the REST route ([`router`]) and the audit part
//! of the GraphQL schema ([`AuditQuery`]).

mod graphql;
mod rest;

pub use graphql::AuditQuery;
pub use rest::router;
