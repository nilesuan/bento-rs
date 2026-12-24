# The server

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too. `server` is the composition root: the binary, and the only crate that sees every module (rules 3 and 5).

```text
src/main.rs            the commands (serve, work, migrate, migrations, routes, grant-role, attach-policy, detach-policy,
                       dead-jobs, set-rollout, seed), and the adapters that configuration chooses: blob_store, email_sender, job_queue
src/modules.rs         which adapter implements each port (Modules::postgres, Modules::in_memory, wire),
                       what each module declares: migrations(), catalog(), feature_catalog(), job_catalog(),
                       and the modules' UserErasers, in the order a deleted user's data is erased (erasers in wire),
                       and the ChangeSources of the audit module's one list of changes (changes in wire)
src/bridges/           one module's port, answered with another module's contract
src/app.rs             HTTP router, middleware, and GET /api/openapi.json
src/serve.rs           serving HTTP/1 only: the accept loop, each connection's timeouts and the connection cap, and the graceful drain (ADR 0098, ADR 0123)
src/openapi.rs         the REST API's OpenAPI document, from every module's routes (ADR 0078)
src/routes.rs          what `routes` lists: the document's operations and the GraphQL schema's root fields
src/dead_jobs.rs       what `dead-jobs` reads from its arguments, does with the jobs module's use cases, and prints
src/set_rollout.rs     the same for `set-rollout`, with the features module's
src/time_limit.rs      how long either may take once started: as long as a request
src/seed.rs            who and what `seed` puts in an empty database
src/graphiql.rs        GraphiQL's page, at GET /graphql only with APP_GRAPHIQL=true, and its Content Security Policy
src/graphiql.html      the page: React, React DOM and GraphiQL by exact version and integrity hash (ADR 0076),
                       and the query, 10 fields deep, that GraphiQL reads the schema with
src/health.rs          the health probes, for serve and for work (APP_HEALTH_PORT), and the Heartbeat of the workers' loops
src/auth.rs            middleware: access token and address -> kernel::Actor for each request
src/attempts.rs        the identity module's limits on attempts: settings -> AttemptLimits, where they are counted,
                       the identity.attempts.refused metric, and the check of their script as serve and work start
src/rate_limits.rs     middleware: the limits on requests to every route but the probes (APP_RATE_LIMIT_*, ADR 0084),
                       per principal or per address, counted in the attempts' store, each kind apart; a route's own in app.rs's route_limits();
                       and the check that they can be counted, as serve starts
src/features.rs        CountedFlags, the kernel::FeatureFlags that modules ask: counts each check, the features.checks metric
src/observability.rs   middleware: each request's span, its duration metric and its Sentry scope
src/read_your_writes.rs  middleware: a signed-in caller's reads go to the writers for a window after they write (ADR 0087)
src/graphql.rs         the GraphQL schema, merged from every module
src/graphql_telemetry.rs  each GraphQL operation's span and duration (ADR 0111)
src/jobs.rs            the Worker that runs every module's background jobs, and TracedJobs, the kernel::Jobs that modules queue them with
src/backlogs.rs        the gauges of the jobs and emails that wait and of dead jobs, read as the metrics go out (ADR 0112)
src/retention.rs       the Sweeper: every hour, runs each module's use case that deletes what it keeps past its retention period;
                       every minute, queues a job for each email that is overdue
src/testing.rs         what several modules' tests here use
schema.graphql         GraphQL schema snapshot (generated, committed)
openapi.json           the REST API's OpenAPI document (generated, committed)
built-ins.json         the built-in roles and policies, and their revision, BUILT_INS_REVISION (generated, committed)
tests/api/             end-to-end REST and GraphQL tests (in-memory adapters)
tests/telemetry.rs     the binary exports over OTLP, configured as a deployment would be, as serve and as work
tests/telemetry_names.rs  the spans, metrics and attributes that its requests and jobs export are those that docs/product/observability-plan.md promises, both ways (ADR 0110). Have it do what records a new one
tests/commands.rs      serve and work stop at start where they cannot store files, reach a service they use, or make the email sender they send with; the other commands still run; a listed previous JWT secret is warned of; servers that start at once on a new database all start;
                       serve and work warn once that MAIL_TRANSPORT=log sends no email, and when the identity module's cache server may evict keys or does not say, and stop when it refuses the revocation script, or, unless an identity provider keeps the accounts or every AUTH_LIMIT_* count is 0, the attempts' script; the others neither ask it nor run either script; serve alone, with a limit on requests on, stops when it refuses that script on the requests' keys, unless a provider keeps the accounts;
                       it stops at once with APP_GRAPHIQL=true but not APP_GRAPHQL_INTROSPECTION, and before its workers start with APP_RATE_LIMIT_WINDOW_SECS out of range;
                       processes that migrate at once take turns; grant-role takes an id, and refuses an address; migrations lists what has run; it, dead-jobs and set-rollout never migrate, and only dead-jobs retry needs RabbitMQ; seed fills a new database once, and prints no password
tests/mail_transport.rs  a start that sends no email does not warn of MAIL_TRANSPORT=log; each but migrate warns, once,
                       of an http APP_WEB_URL off this machine
tests/probes.rs        serve drains before it stops; work answers its probes, and is unready until a claim reaches its queue;
                       serve limits requests once APP_RATE_LIMIT_* sets a limit, but never the probes
tests/read_your_writes.rs  on Postgres, with a replica that lags: a caller lists their own write at once, others read the replica
tests/support/         what the tests that run the binary share: a database of their own, requests over TCP
```

## Commands

| What | Command |
| --- | --- |
| Run only the background workers (jobs, email, the sweep of old rows) | `cargo run -p server -- work` |
| List each module's migrations, and which have run | `cargo run -p server -- migrations` |
| List the REST routes and the GraphQL fields | `cargo run -p server -- routes` |
| Give a user a role (the first admin), by the id they read at `GET /api/v1/users/me` | `cargo run -p server -- grant-role <user-id> admin` |
| Repair access after a lockout | `cargo run -p server -- attach-policy admin AdministratorAccess`, or `detach-policy <role> <policy>` |
| List the jobs that died, or show, retry or delete one | `cargo run -p server -- dead-jobs list`, or `dead-jobs show <id>`, `retry <id>` or `delete <id>` |
| Set who a feature is on for (`'{}'`: no one) | `cargo run -p server -- set-rollout orders:Reorder '{"percent": 10}'` |
| Fill an empty development database | `SEED_PASSWORD='<password>' cargo run -p server -- seed` |
| Update `openapi.json`, once a REST route or wire type changes | `UPDATE_SNAPSHOTS=1 cargo test -p server --test api openapi` |
| Update `built-ins.json`, once `BUILT_INS_REVISION` is raised | `UPDATE_SNAPSHOTS=1 cargo test -p server --test api built_ins` |
| Read the emails the server sent | <http://localhost:8025> (Mailpit, started by `docker compose up -d`) |
| See the traces, metrics and logs | `docker compose --profile observability up -d`, run the server with `OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318`, then open Grafana at <http://localhost:3001> |

## Rules

- **No business rule lives here.** `server` chooses, wires and translates. A rule belongs in a module's domain or use cases.
- **A bridge translates and delegates, nothing more.** It is tested in its own file, against the module it calls.
- **A new module, feature, kind of job or migration** is registered here: follow "Add a module" in [modules/AGENTS.md](../modules/AGENTS.md#add-a-module). The server does not start while a kind of job has no handler. A handler that holds a database connection while it calls something slow, as the one that sends emails does, is added with `add_at_most`, so that its jobs leave connections to requests, and slots to other jobs.
- **Every module that keeps users' data has its `UserEraser` in `erasers`**, and identity's comes first, so that a deleted user's tokens stop before the rest is erased ([ADR 0042](../docs/adr/0042-erase-a-user-in-every-module.md)). Only `tests/api/erasure.rs` would notice a module left out, and only for the data it creates: add yours to it.
- **Every module that records changes has its `change_records()` in `changes`**, the audit module's `ChangeSources`, so that its records are in admins' one list ([ADR 0047](../docs/adr/0047-one-list-of-every-modules-changes.md)). A module with a list of its own names what that list asks in its records' `own_list()`, so that a deny of it holds in the one list too. `tests/api/changes.rs` reads that list: add the module's records to it.
- **An adapter that configuration chooses** is built in `main.rs`, from a setting in `platform::config` ([shared/AGENTS.md](../shared/AGENTS.md)).
- **`grant-role` takes a user's id, never an address**, and looks none up: anyone can sign up with an address before its owner does ([ADR 0100](../docs/adr/0100-give-a-role-by-the-users-id-never-by-an-address.md)).
- **A command acts as the system**, or as a user that it has just created, as `seed` does, never as one whose id it is given ([ADR 0129](../docs/adr/0129-let-seed-act-as-the-users-it-creates.md)).
- **`serve` and `work` check at start what they cannot work without**, such as writing in `FILES_LOCAL_DIR` (`check_file_storage`), and stop with an error that says how to fix it, rather than fail at each request. The one-off commands, which are all the others, also run in a read-only container without a volume: never make them check, create or write what they do not use, and keep constructors such as `LocalBlobStore::new` from touching it.
- **A one-off command prints its answer on stdout, and logs on stderr** (`Command::log_output`), so that a script reads the answer alone. An error of a use case ends it as `Failure`, code first.
- **A command reaches, as it starts, only the services it uses**, so that access can be repaired, and jobs run, through an outage of the rest. `serve` checks tokens and queues jobs: it reaches the identity provider and RabbitMQ as it starts, and does not start without them. `work` reaches RabbitMQ, not the provider. Both send email, `serve` only while it runs the workers (`APP_RUN_WORKERS`): they make the configured sender as they start, and stop at a mail setting it refuses; with `MAIL_TRANSPORT=ses`, it reads the AWS settings, which may reach the instance's metadata. Both use the list of revoked tokens, and ask the identity module's cache server, once, whether it may evict the list's entries (`CONFIG GET maxmemory-policy`). The one-off commands reach none of these as they start, though `dead-jobs retry` and `seed` reach RabbitMQ once they have a job to queue, and, as `serve` without its workers, get `RefusingEmailSender`, which takes no mail setting ([ADR 0101](../docs/adr/0101-make-the-email-sender-only-where-email-is-sent.md)). `migrations`, `dead-jobs` and `set-rollout` never migrate (`Command::migrates`); `routes` runs before the configuration is read. `Command::checks_tokens`, `Command::uses_job_queue`, `Command::sends_email` and `Command::uses_revoked_tokens` in `main.rs` say which; an adapter that reaches its service when it is made has a constructor that does not, for the others (`OidcTokens::new`, `RabbitJobQueue::new`). A new command says what it uses, and a new adapter that reaches a service as it is made gets such a constructor.
- **The job worker's loop, and the sweeper's search for overdue emails,** each hold `Heartbeat::running()`'s guard, and beat each time round, within the bound their heartbeat was made with: liveness fails otherwise. The sweeper's deletions have none. A loop that you add gets one, `Heartbeat::new`, which `start_workers` returns with the others, and a change that makes a round take longer moves that bound with it ([ADR 0044](../docs/adr/0044-drain-probe-workers-and-name-the-commit.md)).
- **End-to-end tests** run the whole application with in-memory adapters:
  - start with `TestApp::in_memory()`;
  - then use `sign_up`, `admin`, `grant`, `get_as`, `post_as`, `graphql_as`, `run_jobs` and `emails`;
  - `advance(by)` moves the app's clock on, `now()` reads it, and `sweep()` deletes what is past its retention period, as the `Sweeper` does;
  - GraphiQL and introspection are off, as in a deployment that sets neither: `TestApp::with_graphql(graphiql, introspection)` turns them on;
  - requests are not limited, as in a deployment that sets no `APP_RATE_LIMIT_*`: `TestApp::with_request_limits(limits, routes)` sets them, and counts in memory.

  A new route or GraphQL field gets a test there, for REST and for GraphQL, and a row in `tests/api/refusals.rs` for each action that it asks for, which checks that a caller whom no policy allows it is refused ([testing](../docs/testing.md#writing-tests)).
- **GraphiQL's page loads only the files it names by exact version and `integrity` hash**, which `POLICY`, in `src/graphiql.rs`, names too, with the hash of the page's own script. A change to the page, a version or a hash changes both, as [ADR 0076](../docs/adr/0076-leave-graphiql-and-introspection-off-unless-set-and-pin-graphiqls-scripts.md) says; `tests/api/graphiql.rs` checks that they agree.
- **A route's own limits on requests** are declared in `route_limits()` in `src/app.rs`, beside the routes, by method and route as the router declares it: its requests then count apart, in place of the default, and a test fails on a limit that names no route ([ADR 0084](../docs/adr/0084-limit-requests-to-every-route.md)). The probes are merged after the limiter's `route_layer`, and stay so: they are never counted.
- **GraphiQL reads the schema with the page's own query**: graphql-js's, with its fragment `TypeRef` cut to 4 `ofType`, 10 fields deep, since GraphiQL's own is 15 deep and every operation is held to 10. `tests/api/graphiql.rs` sends it, and fails when a type in the schema is wrapped in more than 4 lists and non-nulls, such as `[[String!]!]!`, as GraphiQL would then build no schema from what the query reads.
- **`schema.graphql`** is rewritten by `UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema` when the GraphQL schema changes. Never edit it by hand.
- **Every REST route is in the OpenAPI document** ([ADR 0078](../docs/adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md)). A module's `router` returns an `OpenApiRouter`, and registers each route with `.routes(routes!(handler, …))`, from the handler's `#[utoipa::path]`, never with `.route(…)`, which serves a route the document lacks; its wire types derive `ToSchema`, its query structs `IntoParams`. `openapi()` builds the document from the routers that `App::router` serves, with `web::ApiConventions`. `openapi.json` is rewritten by `UPDATE_SNAPSHOTS=1 cargo test -p server --test api openapi`; never edit it by hand. `tests/api/openapi.rs` sends every operation, and counts the paths, operations and paged lists: change `PATHS`, `OPERATIONS` and `LISTS` with a route.
- **`BUILT_INS_REVISION`** (`src/modules.rs`) goes up by one in any pull request that changes a built-in role or policy, in any module: an older build leaves what a later revision wrote ([ADR 0040](../docs/adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)). The test `built_ins` refuses built-ins that changed under the same revision, and then writes `built-ins.json` with `UPDATE_SNAPSHOTS=1`. Never edit that file by hand.
