//! Files transport adapters: REST routes ([`router`]), which upload and
//! download contents, and the files part of the GraphQL schema
//! ([`FilesQuery`], [`FilesMutation`]), which reads and deletes records.

mod dto;
mod graphql;
mod places;
mod rest;

pub use dto::FileDto;
pub use graphql::{FilesMutation, FilesQuery};
pub use rest::{FileLimits, router};
