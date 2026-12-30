//! The binary, beside somebody who can write to its database, and has nothing
//! else. Issue #462 lists 15 ways to make oneself an admin like that, all
//! tried on the real server before it signed or encrypted what says who
//! somebody is and what they may do (ADR 0182). They are tried here again
//! ([`ways`]), on a server with `APP_ENCRYPTION=off`, where they still work,
//! and on one with the default, where they give nothing and the log names the
//! row. What was right once counts until the keys have changed, which refuses
//! nobody else ([`keys`]), and commands find what does not count and put it
//! right ([`repair`]).
//!
//! One of the 15 is not here, the 11th: whoever puts their own address on an
//! admin's account is sent the link that resets its password. The addresses
//! are the users module's, which neither signs nor encrypts them yet (#461).
//! So whoever adds a user with the id of a service account gets in too, and
//! `bento admins` marks such an id (`server/tests/admins.rs`).

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]
#![cfg(unix)]

#[path = "../support/database.rs"]
mod database;
#[path = "../support/http.rs"]
mod http;
mod keys;
mod repair;
mod ways;
mod world;
