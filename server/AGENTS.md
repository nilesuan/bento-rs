# The program

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too. `server` is this project's program: what it is called, and which modules it adds to Bento's own. What every program shares, such as the commands, the HTTP server and the workers, is [`framework`](../framework/AGENTS.md) (rules 3 and 5).

```text
src/lib.rs             the program: its name, a line for each of its modules, and one for each other hook it uses (Bento)
src/main.rs            runs it: its commands are the framework's
src/<module>.rs        plugs a module in (Module): what it declares, its adapters, its bridges to other modules, and what `seed` places of it
schema.graphql         GraphQL schema snapshot (generated, committed)
openapi.json           the REST API's OpenAPI document (generated, committed)
built-ins.json         each module's built-in policies and their revision, and the built-in roles (generated, committed)
queries.txt            how many queries each list makes of the database (generated, committed)
tests/api/             end-to-end REST and GraphQL tests (in-memory adapters), with what those of every program share, in `testing` (ADR 0201)
```

The example is [`src/orders.rs`](src/orders.rs), with a bridge to `users`.

## Commands

| What | Command |
| --- | --- |
| List the commands, or say how to use one | `cargo run -p server -- --help`, or `<command> --help` |
| Run only the background workers (jobs, email, schedules, the sweep of old rows) | `cargo run -p server -- work` |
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
| Update `queries.txt`, once a list is new or makes more or fewer queries | `DATABASE_URL=postgres://bento:bento@localhost:5432/bento UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- --ignored queries` |
| Read the emails the server sent | <http://localhost:8025> (Mailpit, started by `docker compose up -d`) |
| See the traces, metrics and logs | `docker compose --profile observability up -d`, run the server with `OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318`, then open Grafana at <http://localhost:3001> |

## Rules

- **No business rule lives here.** `server` names, chooses, wires and translates.
- **Each of the project's modules has a file in `src/`**, which implements `framework::Module` for it, and a `mod` and a `.module(…)` line in `src/lib.rs`: `cargo xtask new-module` writes them. The file has:
  - `manifest()`: what the module declares, its `MODULE_ACCESS`, `FEATURES`, `JOBS`, `SCHEDULES` and `MIGRATOR`. Nothing knows of one that is left out: policies may not name its actions, or its tables are never made. The module runs unless it is turned off, or as its manifest says ([Switches](../docs/architecture.md#switches));
  - `build(host)`: its adapters, on Postgres where `host.database` is `Some`, and in memory where it is `None`, as in tests and for `routes`; its use cases; and its `Parts`: the API, and the hooks that it uses. It reaches no service, since every command that uses the modules builds them;
  - its bridges: a port of its own answered with a contract, `host.users`, `host.notifier` or that of another module of the project's (`host.contract`). A bridge translates and delegates, nothing more, and is tested there, against the module it calls.
- **`src/` names no crate of Bento's own modules**, only what `framework` passes on of them: `cargo xtask architecture` refuses one.
- **A module that keeps users' data gives its `UserEraser`** (`Parts::user_eraser`, [ADR 0042](../docs/adr/0042-erase-a-user-in-every-module.md)). No check notices a module that gives none, so test it end to end: delete a user, and look for what is left of theirs.
- **A module that records changes gives its `change_records()`** (`Parts::change_records`, [ADR 0047](../docs/adr/0047-one-list-of-every-modules-changes.md)), so that its records are in admins' one list.
- **The name in `Service` is written out**, and is more than a label: comments in `src/lib.rs` say what a new one leaves behind.
- **End-to-end tests** run the whole application with in-memory adapters. `TestApp`, in `tests/api/support.rs`, is [`testing`](../testing/src/lib.rs)'s, and helpers that several tests share go beside it:
  - start with `TestApp::in_memory()`;
  - then use `sign_up`, `admin`, `grant`, `get_as`, `post_as`, `graphql_as`, `run_jobs` and `emails`;
  - `advance(by)` moves the app's clock on, `now()` reads it, and `sweep()` deletes what is past its retention period, and queues the next day's sweep of unused file contents, as the `Sweeper` does. `queue_scheduled_jobs()` queues what a [schedule](../docs/guides/run-work-in-the-background.md#run-a-job-on-a-schedule) has due by then;
  - every module and GraphQL are on, whatever `app.toml` says;
  - GraphiQL, introspection and the limits on requests are off, as in a deployment that sets none of them.

  A new route or GraphQL field gets a test there, for REST and for GraphQL, and a row in `tests/api/refusals.rs` for each action that it asks for, which checks that a caller whom no policy allows it is refused ([testing](../docs/testing.md#writing-tests)). A new list also gets a row in `tests/api/queries.rs`, which checks that it makes no more queries for 20 rows than for 2 ([ADR 0235](../docs/adr/0235-keep-how-many-queries-each-list-makes.md)).
- **A route's own limits on requests** are given to `Bento::route_limits` in `src/lib.rs`, by method and route as the router declares it: its requests then count apart, in place of the default. One that names no route limits nothing ([ADR 0084](../docs/adr/0084-limit-requests-to-every-route.md)).
- **Every REST route is in the OpenAPI document** ([ADR 0078](../docs/adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md)). A module's `router` returns an `OpenApiRouter`, and registers each route with `.routes(routes!(handler, …))`, from the handler's `#[utoipa::path]`, never with `.route(…)`, which serves a route the document lacks; its wire types derive `ToSchema`, its query structs `IntoParams`. The framework builds the document from the routers that it serves, with `web::ApiConventions`.
- **A module's `revision`**, in its `MODULE_ACCESS`, goes up by one in any pull request that changes a policy that it ships, or, in access's, a built-in role: an older build leaves what a later revision wrote ([ADR 0040](../docs/adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)). The test `built_ins` refuses built-ins that changed under the same revision, a revision that went down, and a policy that moved to a module whose revision is too low. Once they are right, it writes `built-ins.json`, with `UPDATE_SNAPSHOTS=1`. Never edit that file by hand.

## The tests of Bento itself

This repository's program is also how `framework` and Bento's own modules are tested, end to end. So its tests may name a crate of any module, and there are more than a project has:

```text
tests/telemetry.rs     the binary exports over OTLP, configured as a deployment would be, as serve and as work
tests/telemetry_names.rs  the names that its requests and jobs export are those that docs/product/observability-plan.md promises, both ways (ADR 0110). Have it do what records a new one
tests/commands.rs      serve and work stop at start where they cannot store files, reach a service they use, or make the email sender they send with; the other commands still run; a listed previous JWT secret is warned of; servers that start at once on a new database all start;
                       serve and work warn once that MAIL_TRANSPORT=log sends no email, and when the identity module's cache server may evict keys or does not say, and stop when it refuses the revocation script, or, unless an identity provider keeps the accounts or every AUTH_LIMIT_* count is 0, the attempts' script; the others neither ask it nor run either script; serve alone, with a limit on requests on, stops when it refuses that script on the requests' keys, unless a provider keeps the accounts;
                       it stops at once with APP_GRAPHIQL=true but not APP_GRAPHQL_INTROSPECTION, and before its workers start with APP_RATE_LIMIT_WINDOW_SECS out of range;
                       processes that migrate at once take turns; a lock on one table fails only the requests that read it; --help says how to use a command, and starts nothing; grant-role takes an id, and refuses an address; migrations lists what has run; it, dead-jobs, set-rollout, keys, clear-grants, admins and users never migrate, and only dead-jobs retry needs RabbitMQ; seed fills a new database once, and prints no password; no command starts on a database at another isolation level; serve reaches its database where the program's first thread has little stack, as on Windows
tests/encryption.rs    a database from before comes to encryption, and goes back; another root key takes the old one's place; an address put on somebody else's account gets no link to it; the guide's steps for a lost root key keep what is readable
tests/forged_rows/     the ways of #462 to become an admin with SQL alone: each works with APP_ENCRYPTION=off, and none with it on; nobody is refused while the keys change; keys check and clear-grants
tests/admins.rs        where ACCESS_ADMINS lists who may be an admin, a former one's old rows make them none, and grant-role refuses others; admins prints who is one
tests/switches.rs      with no switch set, serve has neither GraphQL nor uploads; app.toml turns them on, and a variable wins over it; a wrong switch stops every command, and is named;
                       a module that was on and is off answers nothing, and still erases deleted users; the project's app.toml names only what the program has
tests/mail_transport.rs  a start that sends no email does not warn of MAIL_TRANSPORT=log; each but migrate warns, once, of an http APP_WEB_URL off this machine
tests/probes.rs        serve drains before it stops; work answers its probes, and is unready until a claim reaches its queue; serve limits requests once APP_RATE_LIMIT_* sets a limit, and refuses other hosts once APP_ALLOWED_HOSTS lists some, but never the probes; serve holds its pool's connections open from the start, and again after Postgres ends them
tests/read_your_writes.rs  on Postgres, with a replica that lags: a caller lists their own write at once, others read the replica
tests/busy.rs          on Postgres, while a locked table holds every connection: 503, and when to come again (ADR 0248)
tests/runbook.rs       on Postgres, the query that docs/product/runbook.md gives names who holds the migration lock
tests/guides.rs        on Postgres, the triggers that docs/guides/encrypt-sensitive-data.md has a module copy do what its tests ask for
tests/upgrade/         a deployment goes from the last release to this version, back, and forward again, while people ask both (ADR 0240). Have them ask for what is new, once it has been released
tests/journeys/        the whole API, as its clients use it, on the program with every service (ADR 0237)
tests/support/         what the tests that run the binary share: a database of their own, requests over TCP
```

- **A new project gets its end-to-end tests from here**: the files of `cargo-bento/template/server/tests/api/`, and `tests/api/orders.rs` and `tls.rs` as they are. So `orders.rs` holds the tests that are about the example alone, and uses nothing of `support.rs` that the template's lacks. Nothing here compiles the template's files: change them with those that they stand for.
- **`TestApp` has more here**: `TestApp::without_graphql()` has no GraphQL, `TestApp::with_graphql(graphiql, introspection)` turns GraphiQL and introspection on, `TestApp::with_allowed_hosts(hosts)` answers for those hosts alone, and `TestApp::with_request_limits(limits, routes)` limits requests, and counts them in memory.
- **What a module of this repository's has goes in them too**: the data that its `UserEraser` erases, in `tests/api/erasure.rs`, and its records of changes, in `tests/api/changes.rs`.
- **`tests/api/openapi.rs`** sends every operation, and counts the paths, operations and paged lists: change `PATHS`, `OPERATIONS` and `LISTS` with a route.
- **`tests/api/rate_limits.rs`** fails on a limit of a route's own that names no route.
