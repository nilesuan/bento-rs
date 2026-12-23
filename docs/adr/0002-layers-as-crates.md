# 0002. Clean-architecture layers are crates, and a test enforces the rule

- Status: accepted
- Date: 2026-12-04
- Amended by [0082](0082-list-the-external-crates-that-inner-layers-may-use.md): the check names the external crates that inner layers may use, and refuses every other, rather than naming the framework crates they may not use

## Context

Clean architecture keeps business rules independent of frameworks and I/O, with dependencies pointing inward. Folders and conventions alone don't hold: sooner or later a handler queries the database or the domain imports sqlx, especially when many contributors, human or AI, work in parallel. Rust gives us a stronger tool than conventions: a crate can only use what its `Cargo.toml` declares.

## Decision

- Each layer of each module is its own crate: `contracts`, `domain`, `application`, `infrastructure`, `api`.
- A crate's directory determines its role. `xtask/src/architecture.rs` encodes which roles may depend on which, and which framework crates the inner layers may not use. `xtask/tests/architecture.rs` runs that check in every `cargo test`.
- Ports are traits in the domain, written with `#[async_trait]` and `Send + Sync` supertraits, and injected as `Arc<dyn Port>`. Native `async fn` in traits cannot be used through `dyn` yet. Generics would leak type parameters into every caller up to the router.
- Use cases are structs with an `execute` method, one per file, bundled per module (`UsersUseCases`) for injection.

## Consequences

- A forbidden dependency fails the build or the tests immediately, with a message that explains the fix.
- Use cases can be tested against in-memory adapters, with no database.
- More crates means more `Cargo.toml` files, and every new module needs registering. The guides cover that.
- Calls through ports cost a heap-allocated future and dynamic dispatch, which is negligible next to I/O.
- When `dyn`-compatible async traits stabilise, `async-trait` can be dropped without changing the design.
