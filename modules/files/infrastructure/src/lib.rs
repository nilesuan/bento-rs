//! Adapters for the files domain's ports.
//!
//! - [`FileRepository`](files_domain::FileRepository), for records, and
//!   [`ChangeLog`](files_domain::ChangeLog), for the records of their
//!   deletions by someone other than their owner: [`PgFileRepository`] and
//!   [`InMemoryFileRepository`], each of both.
//! - [`BlobStore`](files_domain::BlobStore), for contents:
//!   [`LocalBlobStore`] (a directory), [`S3BlobStore`] (S3, and services
//!   with the same API) and [`InMemoryBlobStore`].
//!
//! `tests/contract.rs` runs the same checks against every adapter of a
//! port: passing them is what lets one replace another.

mod local;
mod memory;
mod postgres;
mod s3;

pub use local::LocalBlobStore;
pub use memory::{InMemoryBlobStore, InMemoryFileRepository};
pub use postgres::{ENCRYPTED, PgFileRepository, TABLES};
pub use s3::{S3BlobStore, S3Settings};

use sqlx::migrate::Migrator;

/// The files module's migrations (`migrations/`, embedded at compile time).
/// Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
