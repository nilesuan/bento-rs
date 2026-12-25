# 0082. List the external crates that inner layers may use, and refuse the rest

- Status: accepted
- Date: 2026-12-22
- Amends [0002](0002-layers-as-crates.md)
- Amended by [0107](0107-refuse-stds-own-io-in-inner-layers.md): std's own I/O, which this check does not read, is refused by an ast-grep rule
- Amended by [0134](0134-plug-modules-in-through-one-trait.md): a project lists the crates that its own modules' inner layers need in its root `Cargo.toml`, beside `INNER_CRATES`

## Context

Rule 2 keeps "axum, async-graphql, sqlx, tokio, tower or any other I/O crate" out of the inner layers: `shared/kernel`, and each module's `contracts`, `domain` and `application`. [ADR 0002](0002-layers-as-crates.md) made `cargo xtask architecture`, which `cargo test` runs, its guard: `xtask/src/architecture.rs` encodes "which framework crates the inner layers may not use", and "a forbidden dependency fails the build or the tests immediately".

That guard was a deny list, `FRAMEWORK_CRATES`, matched by name against each crate's direct dependencies, as `cargo metadata --no-deps` gives them. An inner crate failed only for a crate that the list named, so the check failed open: a crate that nobody thought to add passed. #207 found, on `main` at `5e05e83`, and it still held at `0863c75`, on 2026-12-22:

- **Nine crates for I/O, transport or a framework that the workspace uses were not on it**: `redis`, `object_store` and `aws-sdk-sesv2`, the clients of Redis, S3 and SES, which `shared/platform` and three infrastructure crates use; `rustls` (TLS), `dotenvy` (reads `.env`), `tempfile` (temporary files), `http-body-util` (HTTP bodies), `async-graphql-value` (GraphQL's values) and `tracing-subscriber` (subscribers).
- **A domain could use them.** With `redis.workspace = true` in `modules/users/domain/Cargo.toml`, `cargo xtask architecture` printed "architecture: ok" and exited 0, though `cargo tree -p users-domain -e normal -i tokio` showed tokio through redis. With the nine at once, it passed too. With tokio, it failed.
- **No inner crate used them.** The 23 inner crates of the 43 members named eleven crates from outside the workspace, all as normal dependencies: async-trait, base64, getrandom, hmac, serde, serde_json, sha2, thiserror, time, tracing and uuid. Since #277, access's domain also names `vstd`, Verus's library, for its proofs ([ADR 0091](0091-prove-what-tests-cannot-cover-with-verus.md)), which makes twelve. No member had a build dependency.
- **No unit test covered the rule.** `xtask/tests/architecture.rs` ran the check on the workspace alone, which passed whether or not the list was complete.

The alternatives, from #207:

1. **Do nothing**, and let review keep such crates out.
2. **Add the nine names.** That fixes today's gap, and the next crate slips past the same way.
3. **An allow list for inner layers**: the crates they may use, each with its reason. It fails closed, and outer layers and dev-dependencies need no list.
4. **Classify every external crate**: option 2, and a list of all the others, which inner layers may then use. Each new crate in any layer, such as those that #59, #63 and #67 add to outer layers, would need classifying, and anyhow, argon2, jsonwebtoken, serde_urlencoded and syn, which only outer crates use, would become allowed in inner ones.

## Decision

- **Inner layers use only the external crates on `INNER_CRATES`**, in [`xtask/src/architecture.rs`](../../xtask/src/architecture.rs). A crate from outside the workspace that an inner crate names as a normal or a build dependency, and that the list does not name, fails `cargo xtask architecture`, and so `cargo test`. Each entry names a crate and what the inner layers use it for. The list starts with the eleven crates above.
- **getrandom and uuid stay on it**, though they read the operating system's random number generator and clock: reading them reaches no service, and needs no setting or runtime. The domains make UUIDv7 IDs ([ADR 0028](0028-uuid-primary-keys.md)), which read both, and uuid's `v7` brings getrandom anyway, so identity's secret tokens add no I/O that uuid did not.
- **`FRAMEWORK_CRATES` stays, and gains the nine.** It no longer decides whether an inner layer may use a crate, since none of its crates is on `INNER_CRATES`: it picks the message. A crate on it gets "brings I/O or a framework into an inner layer", and the port to define instead. Any other unlisted crate gets a message that names `INNER_CRATES` and this ADR, and says how a crate joins. Telemetry's crates stay on it by name, as [ADR 0017](0017-observability.md) says. No crate is on both lists, and a test checks that.
- **A crate joins `INNER_CRATES` in the pull request that needs it**, when it does no I/O and brings no framework, itself or through the crates it brings, with a line that says what the inner layers use it for. That pull request needs no ADR of its own: this one decides for every crate that meets the condition, which makes it the exception to "Write the ADR first" in [xtask/AGENTS.md](../../xtask/AGENTS.md). A crate that does not meet it never joins: an inner layer that needs one defines a port, and an adapter uses the crate. Changing the condition, or letting an inner layer use a crate that does I/O, takes an ADR of its own.
- **The decision is one function** of the crate's role, the dependency's name and its kind, normal, build or dev, tested next to the rule, as is the check of a small workspace.
- **Out of scope, as before**: dev-dependencies, which tests use, such as tokio and proptest, are held only to the rule that a module never depends on another; and the dependencies of dependencies, which the check does not read, so listing a crate vouches for what it brings.
- **This change comes before #57**, which may add `bytes` and `futures-core` to the files domain, and then lists them if it does.

## Consequences

- An inner crate that uses a crate that nobody vouched for fails, whether or not anyone thought to name it: redis, object_store, aws-sdk-sesv2 and the next client of a service among them. The template's own crates pass as they are.
- A pull request that gives an inner layer a new external crate fails until it lists the crate, and the message says where and how. Its review then reads one line, with its reason.
- A crate that does I/O, once put on `INNER_CRATES`, passes: each entry rests on the review of its line. So does what the check does not read: a feature or a later version of a listed crate that brings I/O, a crate that one of them brings, and std's own I/O, such as `std::fs`, `std::net`'s sockets and `std::process`.
- Outer layers and tests take new crates as before, with no list to keep.
- A project made from the template whose inner crate uses an external crate missing from `INNER_CRATES` fails the check once it takes the change. It adds the crate, with its reason, if the crate does no I/O and brings no framework, and moves the use behind a port otherwise.
