# The framework

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too. `framework` is Bento as a program uses it: Bento's own modules with their adapters, the HTTP server, the workers and the commands. A project plugs its modules into it from [`server`](../server/AGENTS.md), and changes nothing here ([ADR 0134](../docs/adr/0134-plug-modules-in-through-one-trait.md)).

```text
UPGRADE.md             what each release asks of a project, which `cargo bento update` shows it (ADR 0203)
src/module.rs          how a project's module plugs in: Module, the Manifest of what it declares, the Host it is built with, its Parts, Seed
src/program.rs         Bento, which puts a program together and has every other hook, and Program, which main runs and tests build in memory
src/commands.rs        the commands (serve, work, migrate, migrations, routes, grant-role, attach-policy, detach-policy,
                       dead-jobs, set-rollout, keys, seed), and the adapters that configuration chooses: blob_store, email_sender, job_queue
src/invoked_as.rs      what the program was started as: a message that names a command calls it that
src/switches.rs        which modules are off, and whether each ever ran on its database, so what is left of it to build (ADR 0170)
src/modules.rs         which adapter implements each port of Bento's modules (Program::postgres, Program::in_memory, wire),
                       what each of them declares (own_manifests),
                       every module's UserErasers, in the order a deleted user's data is erased (erasers in wire),
                       and the ChangeSources of the audit module's one list of changes (changes in wire)
src/bridges/           one module's port, answered with another module's contract
src/app.rs             HTTP router, middleware, and GET /api/openapi.json
src/serve.rs           HTTP/1 only: the accept loop, each connection's timeouts, the connection cap and the graceful drain (ADR 0098, ADR 0123),
                       how much of a client's requests is held before they are read (ADR 0153), and how many connections wait to be accepted (ADR 0163)
src/timed_writes.rs    a connection's stream, whose writes fail once its client takes nothing for a while (APP_WRITE_TIMEOUT_SECS, ADR 0147),
                       and wait until the kernel has room for more, so that it holds 0.25 MiB at most (ADR 0152)
src/closing.rs         a connection's end, once its client has its answers (ADR 0152), and could take the last while it still sent (ADR 0149)
src/large_answers.rs   what the answer to a GraphQL operation takes while it is put together, how it becomes JSON, and the room that all answers of more than 64 KiB share (ADR 0154)
src/unread.rs          a request's body, which tells whether its client is still sending as it is answered (ADR 0149)
src/openapi.rs         the REST API's OpenAPI document, from the routes of every module that is on (ADR 0078)
src/routes.rs          what `routes` lists: the document's operations and the GraphQL schema's root fields
src/dead_jobs.rs       what `dead-jobs` reads from its arguments, does with the jobs module's use cases, and prints
src/set_rollout.rs     the same for `set-rollout`, with the features module's
src/time_limit.rs      how long either may take once started: as long as a request
src/keys.rs            the same for `keys`, which goes over rows for as long as it takes; what a start says of the previous root keys;
                       and the records of each new version, for a module that offers none (ADR 0181)
src/seed.rs            who and what `seed` puts in an empty database
src/graphiql.rs        GraphiQL's page, at GET /graphql only with GraphQL on and APP_GRAPHIQL=true, and its Content Security Policy
src/graphiql.html      the page: React, React DOM and GraphiQL by exact version and integrity hash (ADR 0076),
                       and the query, 10 fields deep, that GraphiQL reads the schema with
src/health.rs          the health probes, for serve and for work (APP_HEALTH_PORT), and the Heartbeat of the workers' loops
src/auth.rs            middleware: access token and address -> kernel::Actor for each request
src/attempts.rs        the identity module's limits on attempts: settings -> AttemptLimits, where they are counted,
                       the identity.attempts.refused metric, and the check of their script as serve and work start
src/rate_limits.rs     middleware: the limits on requests to every route but the probes (APP_RATE_LIMIT_*, ADR 0084),
                       per principal or per address, counted in the attempts' store, each kind apart; a route's own from Bento::route_limits;
                       and the check that they can be counted, as serve starts
src/features.rs        CountedFlags, the kernel::FeatureFlags that modules ask: counts each check (features.checks)
src/authorizer.rs      CountedAuthorizer, the kernel::Authorizer that modules ask: counts each denial (access.denials, ADR 0133)
src/observability.rs   middleware: each request's span, its duration metric and its Sentry scope
src/read_your_writes.rs  middleware: a signed-in caller's reads go to the writers for a window after they write (ADR 0087)
src/graphql.rs         the GraphQL schema, merged from every module that is on; check_fields refuses a field that two give, on or off
src/graphql_telemetry.rs  each GraphQL operation's span and duration (ADR 0111)
src/jobs.rs            the Worker that runs every module's background jobs, and TracedJobs, the kernel::Jobs that modules queue them with
src/backlogs.rs        the gauges of the jobs and emails that wait and of dead jobs, read as the metrics go out (ADR 0112)
src/pools.rs           how many connections each database pool has, and may have, read then too (ADR 0113)
src/retention.rs       the Sweeper: every hour, has each module delete what it keeps past its retention period, and has the next day's sweep of the contents that no file names queued; every minute, queues a job for each overdue email,
                       and writes anew the rows that an older version of a module's key encrypted or signed (ADR 0181)
src/testing.rs         what several modules' tests here use
tests/hooks/           each hook, used by a small library program (library.rs) that a test runs in memory (app.rs)
```

`cargo test -p bento-framework` runs its own tests. Those that call the API end to end, or run the commands, are [the program's](../server/AGENTS.md), since they need one.

## Rules

- **No business rule lives here.** `framework` chooses, wires and translates.
- **A bridge translates and delegates, nothing more.** It is tested in its own file, against the module it calls.
- **It knows no module of a project's**, not even in tests, which make a module of their own (`tests/hooks/library.rs`). What a project may need is a hook: a method of `Manifest`, `Parts` or `Bento`, or a field of `Host`. Each has a test in `tests/hooks/`, or, where only a command uses it, in `src/commands.rs`. Adding one breaks no project; changing or removing one breaks them all.
- **What a project may name of Bento's modules is what `framework::{users, notifications, files, identity}` pass on**, contracts and ports alone: `cargo xtask architecture` refuses its dependency on a module that this crate wires. Pass on what a hook needs, and no more: it is a promise.
- **A module that encrypts a column names its list** in its manifest (`encrypted`), or that of the tables whose rows it signs (`signed`), and has a table `<module>.changes`, which a new version of its key is recorded in. No table is on both lists. `Program::postgres` starts its keys before it builds any module, and stops where they would lose something; `migrate`, `migrations` and `routes` never need the root key.
- **A change that asks something of a project says so in [`UPGRADE.md`](UPGRADE.md)**, in the same pull request: a `###` heading under `## Unreleased`, wherever in the repository the change is ([ADR 0203](../docs/adr/0203-show-a-project-what-an-upgrade-asks.md)).
  - It counts if a project that did nothing would fail to build or fail its checks, work differently from what its owner chose, or miss what it needs: an edit to its code, its settings or its database; a codemod, in `cargo-bento/codemods/unreleased/`; a new rule of the checks that its code may break; and a change that it must take in a file that `cargo bento new` wrote.
  - It does not count if the project may leave it: a hook, a setting with a default, a fix inside Bento's packages, a newer digest in the `Dockerfile`, a newer tool in its workflow.
  - Under the heading come three lines, in this order: `- **Likely to matter:**`, to whom and how much; `- **Search for:**`, what to look for in the project, as text or as a pattern; and `- **Do:**`, the exact edit. Write for someone who knows their own project and not this repository, and link by a whole address: they read it in a terminal. What a copy's owner ports goes in the changelog alone.
  - Without a `## Unreleased`, add it above the others: `One deploy takes a project here from <release> or later.`, with the release that the section below names. The release's pull request [settles that](../docs/product/build-and-deployment.md#make-a-release).
- **A module of Bento's own** is declared in `own_manifests()`, and wired in `Program::wire`, a field of `Modules`, `openapi.rs` and `graphql.rs`. A project's needs none of these.
- **What not every project uses is off until it is turned on**, by a switch, read as the program starts ([ADR 0170](../docs/adr/0170-turn-apis-and-modules-on-with-switches.md)). A new API gets one in `platform::switches` and in `app.toml`; a new module of Bento's own says `off_until_turned_on()` in its manifest, or `always_on()` where the rest cannot do without it. Off, it answers nothing, and is in no list, schema or document. Where it ran before, its tables are still migrated, its jobs still run, and it still erases deleted users; where it never ran, it needs no setting. What one process does for all goes by every module, on or off, since another process may run it: which names a policy may hold, what a new role gets, which dead jobs are never swept, and how long the longest job runs. A module's own crates know nothing of its switch.
- **Every module that keeps users' data has its `UserEraser` in `erasers`**, and identity's comes first, so that a deleted user's tokens stop before the rest is erased ([ADR 0042](../docs/adr/0042-erase-a-user-in-every-module.md)). Those that a project's modules give follow.
- **Every module that records changes has its `change_records()` in `changes`**, the audit module's `ChangeSources`, so that its records are in admins' one list ([ADR 0047](../docs/adr/0047-one-list-of-every-modules-changes.md)). A module with a list of its own names what that list asks in its records' `own_list()`, so that a deny of it holds in the one list too.
- **A handler that holds a database connection while it calls something slow**, as the one that sends emails does, is added with `add_at_most`, so that its jobs leave connections to requests, and slots to other jobs. The server does not start while a kind of job has no handler.
- **An adapter that configuration chooses** is built in `src/commands.rs`, from a setting in `platform::config` ([shared/AGENTS.md](../shared/AGENTS.md)).
- **A message never holds the project's name, nor says `bento`** for the program: what the program calls itself comes from its `Service`, and a command is named by `invoked_as()`.
- **`grant-role` takes a user's id, never an address**, and looks none up: anyone can sign up with an address before its owner does ([ADR 0100](../docs/adr/0100-give-a-role-by-the-users-id-never-by-an-address.md)).
- **A command acts as the system**, or as a user that it has just created, as `seed` does, never as one whose id it is given ([ADR 0129](../docs/adr/0129-let-seed-act-as-the-users-it-creates.md)).
- **`serve` and `work` check at start what they cannot work without**, such as writing in `FILES_LOCAL_DIR` (`check_file_storage`), and stop with an error that says how to fix it, rather than fail at each request. `serve` also opens the connections that each pool keeps open, before it answers anything, and keeps them open while it runs; `work` keeps none (`Command::keeps_connections_open`, [ADR 0136](../docs/adr/0136-keep-each-pools-connections-open.md)). The one-off commands, which are all the others, also run in a read-only container without a volume: never make them check, create or write what they do not use, and keep constructors such as `LocalBlobStore::new` from touching it.
- **A one-off command prints its answer on stdout, and logs on stderr** (`Command::log_output`), so that a script reads the answer alone. An error of a use case ends it as `Failure`, code first.
- **A command reaches, as it starts, only the services it uses**, so that access can be repaired, and jobs run, through an outage of the rest. `serve` checks tokens and queues jobs: it reaches the identity provider and RabbitMQ as it starts, and does not start without them. `work` reaches RabbitMQ, not the provider. Both send email, `serve` only while it runs the workers (`APP_RUN_WORKERS`): they make the configured sender as they start, and stop at a mail setting it refuses; with `MAIL_TRANSPORT=ses`, it reads the AWS settings, which may reach the instance's metadata. Both use the list of revoked tokens, and ask the identity module's cache server, once, whether it may evict the list's entries (`CONFIG GET maxmemory-policy`). The one-off commands reach none of these as they start, though `dead-jobs retry` and `seed` reach RabbitMQ once they have a job to queue, and, as `serve` without its workers, get `RefusingEmailSender`, which takes no mail setting ([ADR 0101](../docs/adr/0101-make-the-email-sender-only-where-email-is-sent.md)). `migrations`, `dead-jobs`, `set-rollout` and `keys` never migrate (`Command::migrates`), and `keys` builds no module, so that it runs where a start would stop; `routes` runs once the switches are read, before the rest of the configuration is, and builds the project's modules without a database. `Command::checks_tokens`, `Command::uses_job_queue`, `Command::sends_email`, `Command::uses_revoked_tokens` and `Command::uses_module_keys` say which; an adapter that reaches its service when it is made has a constructor that does not, for the others (`OidcTokens::new`, `RabbitJobQueue::new`). A new command says what it uses, and a new adapter that reaches a service as it is made gets such a constructor.
- **The job worker's loop, and the sweeper's search for overdue emails,** each hold `Heartbeat::running()`'s guard, and beat each time round, within the bound their heartbeat was made with: liveness fails otherwise. The sweeper's deletions have none, nor has its writing rows anew after a change of a key, and each batch of a project's module runs in a task of its own, for a minute at most. A loop that you add gets one, `Heartbeat::new`, which `start_workers` returns with the others, and a change that makes a round take longer moves that bound with it ([ADR 0044](../docs/adr/0044-drain-probe-workers-and-name-the-commit.md)).
- **GraphiQL's page loads only the files it names by exact version and `integrity` hash**, which `POLICY`, in `src/graphiql.rs`, names too, with the hash of the page's own script. A change to the page, a version or a hash changes both, as [ADR 0076](../docs/adr/0076-leave-graphiql-and-introspection-off-unless-set-and-pin-graphiqls-scripts.md) says; the program's `tests/api/graphiql.rs` checks that they agree.
- **GraphiQL reads the schema with the page's own query**: graphql-js's, with its fragment `TypeRef` cut to 4 `ofType`, 10 fields deep, since GraphiQL's own is 15 deep and every operation is held to 10. That test sends it, and fails when a type in the schema is wrapped in more than 4 lists and non-nulls, such as `[[String!]!]!`, as GraphiQL would then build no schema from what the query reads.
- **The probes are merged after the limiter's `route_layer`**, and stay so: requests to them are never counted ([ADR 0084](../docs/adr/0084-limit-requests-to-every-route.md)).
