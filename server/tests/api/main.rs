//! End-to-end tests of the HTTP surface: the real router, REST and GraphQL,
//! with in-memory adapters, so no database is needed. One test binary with
//! one module per area keeps linking fast.

mod access;
mod attempts;
mod built_ins;
mod changes;
mod cors;
mod erasure;
mod features;
mod files;
mod graphql;
mod http;
mod identity;
mod jobs;
mod provider;
mod rest;
mod retention;
mod schema;
mod service_accounts;
mod support;
