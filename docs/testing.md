# Testing

`cargo test --workspace` runs everything except the Postgres tests in a few seconds, with no database and no network. Fast feedback is the point: agents and humans can run it after every change.

## Levels

| Level | Where | Proves | Needs |
| --- | --- | --- | --- |
| Domain | `modules/*/domain/src/*.rs`, in `#[cfg(test)]` modules | rules and invariants | nothing |
| Use case | `modules/*/application/src/*.rs` | orchestration, against in-memory adapters and fakes | nothing |
| Adapter | `modules/*/infrastructure/tests/postgres.rs` | SQL and row mapping, against real Postgres | `DATABASE_URL` |
| API | `server/tests/api/` | routes, status codes, wire format, error format, GraphQL | nothing |
| Schema snapshot | `server/tests/api/schema.rs` | GraphQL contract changes are deliberate | nothing |
| Architecture | `xtask/tests/architecture.rs` | the dependency rule and the migration layout | nothing |

Test each behaviour at the lowest level that can show it. A validation rule is a domain test. "Another customer's order is not found" is a use-case test, with actors built by hand (`Actor::user(id, ["orders.read_any"])`). "Sign-up with a taken email is a 409 with code `users.email_taken`" is an API test.

## Commands

```sh
cargo test --workspace                      # everything except Postgres
cargo test -p users-domain                  # one crate
cargo test -p server --test api rest        # API tests whose name contains "rest"

docker compose up -d                        # Postgres for the adapter tests
DATABASE_URL=postgres://bento:bento@localhost:5432/bento \
  cargo test --workspace -- --include-ignored

UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema   # accept a GraphQL schema change
```

CI runs the full suite, Postgres tests included.

## Writing tests

- Name tests as sentences about behaviour: `an_order_can_be_cancelled_once`.
- Separate arrange, act and assert with blank lines.
- Pin time with `kernel::FixedClock`.
- Use the in-memory adapters from the infrastructure crates. For a port without one, write a small fake in the test module (see `KnownCustomers` in `orders-application`).
- For API tests, start with `TestApp::in_memory()` and use the helpers in `server/tests/api/support.rs`:
  - `sign_up(email)` returns a `TestUser` with an id and tokens; `admin(email)` and `user_with_role(email, role)` give them a role first, as `bento grant-role` does.
  - `get_as`, `post_as`, `put_as`, `delete_as` and `graphql_as` send the user's access token; `get`, `post` and `graphql` are anonymous; `send` sets any `Authorization` header.
  - `refresh(user)` exchanges the refresh token, for example after a role change.
  - `emails()` delivers the queued emails, as the server's worker does, and returns them; `emailed_token(to, "verify-email")` finds the token in the last such link.
- To test a role or permission, test both sides: someone who holds it succeeds, and someone who does not gets a 403 (or a 404 for another person's data).
- Postgres tests use `#[sqlx::test(migrator = "<crate>::MIGRATOR")]`, which gives each test a fresh database with the module's migrations, and `#[ignore = "needs DATABASE_URL; run with --include-ignored"]` so the default run needs no database.
- `unwrap()` is fine in tests (see `clippy.toml`). Prefer `expect("what was expected")` in helpers, where the message helps.
