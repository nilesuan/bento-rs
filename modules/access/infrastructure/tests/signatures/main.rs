//! What signatures are for (ADR 0182): what somebody else changed in the
//! database gives nobody anything, an honest change never signs it, nothing
//! that the database gives for something else is taken, and changes that are
//! made at the same moment all count. Ignored by default, like the contract's
//! Postgres runs.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

mod answers;
mod at_once;
mod both;
mod cleared;
mod forged;
mod tenants;
mod world;
