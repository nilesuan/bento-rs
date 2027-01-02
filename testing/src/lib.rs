//! What the end-to-end tests of a program made with Bento share.
//!
//! [`TestApp`] is the program itself, with its real router, REST and GraphQL,
//! and its stores in memory: its tests sign users up, send requests, and look
//! at what came of them. The other modules hold the checks that a program's
//! tests run on its whole API, each called from a test of the program's:
//!
//! - [`refusals`]: every route and field refuses a caller whom no policy
//!   allows it, and changes nothing;
//! - [`queries`]: no list makes more queries for more rows, and how many each
//!   makes is committed;
//! - [`openapi`]: the REST API's document is the committed one, and follows
//!   the rules that every route does;
//! - [`schema`]: the GraphQL schema is the committed one;
//! - [`built_ins`]: so are the built-in roles and policies, and a module
//!   whose own change raises its revision;
//! - [`tls`]: the program asks Postgres for a post-quantum key exchange.
//!
//! Only a program's tests use this crate, as a dev-dependency of `server`
//! ([ADR 0201](../../docs/adr/0201-share-the-tests-helpers-as-a-package.md)).

// These are tests' helpers: a panic in one fails the test that called it, as
// it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

mod app;
pub mod built_ins;
mod database;
pub mod openapi;
pub mod queries;
pub mod refusals;
mod requests;
pub mod schema;
mod snapshots;
pub mod tls;
mod users;

pub use app::{CLIENT_IP_HEADER, MAX_DOWNLOADS, MAX_UPLOAD_BYTES, MAX_UPLOADS, Options, TestApp};
pub use database::Database;
pub use requests::{RawResponse, TestResponse, bearer, names};
pub use users::{ListCallers, PASSWORD, TestUser};
