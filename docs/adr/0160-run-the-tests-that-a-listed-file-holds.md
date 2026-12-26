# 0160. Run the tests that a listed file holds, in its own package

- Status: accepted
- Date: 2026-12-26
- Amends [0045](0045-test-in-tiers.md): a file that an integration lists also calls, in its own package, for the tests of each integration whose tests it holds

## Context

[ADR 0045](0045-test-in-tiers.md) has `cargo xtask affected` choose the integration tests that a pull request runs from each changed file. Its first rule: "A file that an integration lists calls for the tests of the integrations that list it, and no other's." That keeps a change to an adapter from running every test that is built from it, and a change to `shared/platform/src/resources.rs`, which the `binary` integration lists, from running the Postgres tests of every package built from `platform`.

The rule did not foresee a listed file that holds tests of another integration. `resources.rs` holds 17 of `platform`'s Postgres tests, under `resources::tests::postgres::`, and 1 Redis test. A pull request that changed it alone ran none of them: they first ran on `main`, after the merge, so a change that broke one could merge green and turn `main` red (#447). Pull request #438 changed one of those Postgres tests, and `cache.rs`, which Redis's integration lists: its Integration tests job ran 5 of `platform`'s library tests, the file's Redis test among them, and none under `resources::tests::postgres::`. The module doc of `xtask/src/integrations.rs` said that a change calls for an integration's tests when it changes "a file that holds one of its tests", which the code read only for a file that no integration lists.

`resources.rs` is the only such file today: of every Rust file that an integration lists, it alone holds tests of an integration that does not list it, by the reasons of its `#[ignore]`s.

## Decision

- **A changed Rust file that an integration lists calls for the tests of the integrations that list it, in each package that the change reaches, as before, and for those of each integration whose tests it holds, in its own package alone.** What it holds is read as for any other file (`held_in`), from the file as the change leaves it.
- **Its own package alone**, since the binary lists `resources.rs` so that a change to it does not run the Postgres tests of every package built from `platform`. The tests that the file holds are all in its package.
- Listing `resources.rs` under `postgres` and `redis` too, or under none, was not taken: either would run the Postgres tests of every package built from `platform` for each change to it. Moving its tests to a file of their own was not taken either: the rule would still leave out the next file like it.

## Consequences

- A change to `resources.rs` alone now runs the binary's tests in `server`, as before, and `postgres::` and `redis::` in `platform`, in a run of its own, since `server` holds Postgres's tests too: `cargo xtask affected` prints `cargo test -p platform -- --ignored postgres:: redis::` beside `cargo test -p server -- --ignored binary::`. It starts Valkey besides Postgres.
- A listed file that holds only the tests of an integration that lists it, such as the RabbitMQ adapter or `cache.rs`, and one that holds none, such as a helper of the binary's tests, call for what they did. A file of tests that an integration lists, and that holds another's tests, calls for them too, in its package: a Postgres test in `server/tests/support/` would run with the binary's.
- A test of `select` (`a_listed_file_calls_for_the_tests_that_it_holds_in_its_own_package`) shows `resources.rs`, the RabbitMQ adapter and such a file of tests, and fails without the change. The tests of `select` that were there pass unchanged.
