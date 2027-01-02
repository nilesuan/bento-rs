//! End-to-end tests of the whole program: its real router, over REST and
//! GraphQL, with its modules' stores in memory, so that none needs a
//! database, but the one that counts queries. A module per area, in one test
//! binary, which links fast.

// These are tests: a panic in one, or in a helper of one, fails that test, as
// it should.
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

mod built_ins;
mod openapi;
// example:start
mod orders;
// example:end
mod queries;
mod refusals;
mod schema;
mod support;
mod tls;
