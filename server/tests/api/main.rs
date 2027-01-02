//! End-to-end tests of the HTTP surface: the real router, REST and GraphQL,
//! with in-memory adapters, so no database is needed. One test binary with
//! one module per area keeps linking fast.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

mod access;
mod attempts;
mod built_ins;
mod changes;
mod connected_apps;
mod cors;
mod emails;
mod erasure;
mod features;
mod files;
mod graphiql;
mod graphql;
mod hosts;
mod http;
mod identity;
mod jobs;
mod openapi;
mod orders;
mod pages;
mod provider;
mod queries;
mod rate_limits;
mod read_your_writes;
mod refusals;
mod rest;
mod retention;
mod routes;
mod schema;
mod seed;
mod service_accounts;
mod support;
mod tls;
