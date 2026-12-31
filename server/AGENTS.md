# The program

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too. `server` is this project's program: what it is called, and which modules it adds to Bento's own. What every program shares, such as the commands, the HTTP server and the workers, is [`framework`](https://github.com/nilesuan/bento-rs/blob/v0.5.0/framework/AGENTS.md) (rules 3 and 5).

```text
src/lib.rs             the program: its name, a line for each of its modules, and one for each other hook it uses (Bento)
src/main.rs            runs it: its commands are the framework's
src/<module>.rs        plugs a module in (Module): what it declares, its adapters, its bridges to other modules, and what `seed` places of it
schema.graphql         GraphQL schema snapshot (generated, committed)
openapi.json           the REST API's OpenAPI document (generated, committed)
built-ins.json         each module's built-in policies and their revision, and the built-in roles (generated, committed)
tests/api/             end-to-end REST and GraphQL tests (in-memory adapters), with what those of every program share, in `testing` (ADR 0201)
```

The example is [`src/orders.rs`](src/orders.rs), with a bridge to `users`.

## Commands

| What | Command |
| --- | --- |
| List the commands, or say how to use one | `cargo run -p server -- --help`, or `<command> --help` |
| Run only the background workers (jobs, email, the sweep of old rows) | `cargo run -p server -- work` |
| List each module's migrations, and which have run | `cargo run -p server -- migrations` |
| List the REST routes, and the GraphQL fields, of what is on | `cargo run -p server -- routes` |
| Give a user a role (the first admin), by the id they read at `GET /api/v1/users/me` | `cargo run -p server -- grant-role <user-id> admin` |
| Repair access after a lockout | `cargo run -p server -- attach-policy admin AdministratorAccess`, or `detach-policy <role> <policy>` |
| List the jobs that died, or show, retry or delete one | `cargo run -p server -- dead-jobs list`, or `dead-jobs show <id>`, `retry <id>` or `delete <id>` |
| Set who a feature is on for (`'{}'`: no one) | `cargo run -p server -- set-rollout identity:ConnectedApps '{"percent": 10}'` |
| Show the keys that encrypt and sign, or change them | `cargo run -p server -- keys list`, or `keys rotate <module>` or `--all`, or `keys relock` |
| Find someone, or correct their address or name | `cargo run -p server -- users find`, or `users find <id>`, or `users correct <id> --email` or `--name`: it asks for the address or the name |
| See what became of emails | `cargo run -p server -- emails list`, which asks for an address, or `emails list <id>`, or `emails list --failing` |
| Name each row that does not count, which something other than the server wrote | `cargo run -p server -- keys check`, or `keys check <module>` |
| Empty what a user, a role or a group holds whose row does not count | `cargo run -p server -- clear-grants access.principals <id>`, as `keys check` names it |
| List who is an admin, and through what | `cargo run -p server -- admins` |
| Fill an empty development database | `SEED_PASSWORD='<password>' cargo run -p server -- seed` |
| Update `built-ins.json`, once the module's `revision` is raised | `UPDATE_SNAPSHOTS=1 cargo test -p server --test api built_ins` |
| Read the emails the server sent | <http://localhost:8025> (Mailpit, started by `docker compose up -d`) |
| See the traces, metrics and logs | `docker compose --profile observability up -d`, run the server with `OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318`, then open Grafana at <http://localhost:3001> |

## Rules

- **No business rule lives here.** `server` names, chooses, wires and translates.
- **Each of the project's modules has a file in `src/`**, which implements `framework::Module` for it, and a `mod` and a `.module(…)` line in `src/lib.rs`: `cargo xtask new-module` writes them. The file has:
  - `manifest()`: what the module declares, its `MODULE_ACCESS`, `FEATURES`, `JOBS` and `MIGRATOR`. Nothing knows of one that is left out: policies may not name its actions, or its tables are never made. The module runs unless it is turned off, or as its manifest says ([Switches](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/architecture.md#switches));
  - `build(host)`: its adapters, on Postgres where `host.database` is `Some`, and in memory where it is `None`, as in tests and for `routes`; its use cases; and its `Parts`: the API, and the hooks that it uses. It reaches no service, since every command that uses the modules builds them;
  - its bridges: a port of its own answered with a contract, `host.users`, `host.notifier` or that of another module of the project's (`host.contract`). A bridge translates and delegates, nothing more, and is tested there, against the module it calls.
- **`src/` names no crate of Bento's own modules**, only what `framework` passes on of them: `cargo xtask architecture` refuses one.
- **A module that keeps users' data gives its `UserEraser`** (`Parts::user_eraser`, [ADR 0042](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/adr/0042-erase-a-user-in-every-module.md)). No check notices a module that gives none, so test it end to end: delete a user, and look for what is left of theirs.
- **A module that records changes gives its `change_records()`** (`Parts::change_records`, [ADR 0047](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/adr/0047-one-list-of-every-modules-changes.md)), so that its records are in admins' one list.
- **The name in `Service` is written out**, and is more than a label: comments in `src/lib.rs` say what a new one leaves behind.
- **End-to-end tests** run the whole application with in-memory adapters. `TestApp`, in `tests/api/support.rs`, is [`testing`](https://github.com/nilesuan/bento-rs/blob/v0.5.0/testing/src/lib.rs)'s, and helpers that several tests share go beside it:
  - start with `TestApp::in_memory()`;
  - then use `sign_up`, `admin`, `grant`, `get_as`, `post_as`, `graphql_as`, `run_jobs` and `emails`;
  - `advance(by)` moves the app's clock on, `now()` reads it, and `sweep()` deletes what is past its retention period, and queues the next day's sweep of unused file contents, as the `Sweeper` does;
  - every module and GraphQL are on, whatever `app.toml` says;
  - GraphiQL, introspection and the limits on requests are off, as in a deployment that sets none of them.

  A new route or GraphQL field gets a test there, for REST and for GraphQL, and a row in `tests/api/refusals.rs` for each action that it asks for, which checks that a caller whom no policy allows it is refused ([testing](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/testing.md#writing-tests)).
- **A route's own limits on requests** are given to `Bento::route_limits` in `src/lib.rs`, by method and route as the router declares it: its requests then count apart, in place of the default. One that names no route limits nothing ([ADR 0084](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/adr/0084-limit-requests-to-every-route.md)).
- **Every REST route is in the OpenAPI document** ([ADR 0078](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md)). A module's `router` returns an `OpenApiRouter`, and registers each route with `.routes(routes!(handler, …))`, from the handler's `#[utoipa::path]`, never with `.route(…)`, which serves a route the document lacks; its wire types derive `ToSchema`, its query structs `IntoParams`. The framework builds the document from the routers that it serves, with `web::ApiConventions`.
- **A module's `revision`**, in its `MODULE_ACCESS`, goes up by one in any pull request that changes a policy that it ships, or, in access's, a built-in role: an older build leaves what a later revision wrote ([ADR 0040](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)). The test `built_ins` refuses built-ins that changed under the same revision, a revision that went down, and a policy that moved to a module whose revision is too low. Once they are right, it writes `built-ins.json`, with `UPDATE_SNAPSHOTS=1`. Never edit that file by hand.
