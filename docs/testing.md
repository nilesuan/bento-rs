# Testing

`cargo test --workspace` runs everything except the Postgres, S3, SQS, RabbitMQ and Redis tests, and the upgrade from the last release, in a few seconds, with no database and no network. Fast feedback is the point: agents and humans can run it after every change.

## Levels

| Level | Where | Proves | Needs |
| --- | --- | --- | --- |
| Domain | `modules/*/domain/src/*.rs`, in `#[cfg(test)]` modules | rules and invariants | nothing |
| Proof | `verus!` blocks in `modules/*/domain/src/` and `shared/kernel/src/`, such as access's `glob.rs` | what a function promises, for every input: Verus checks it, and `cargo test` does not ([guide](guides/prove-a-function.md)) | `cargo xtask prove`, which fetches Verus the first time |
| Use case | `modules/*/application/src/*.rs` | orchestration, against in-memory adapters and fakes | nothing |
| Adapter contract | `modules/*/infrastructure/tests/contract.rs` | every adapter of a port behaves the same: one suite of checks, run against each adapter (in memory, real Postgres, a temporary directory, S3, SQS, RabbitMQ) | `DATABASE_URL` for Postgres; S3Mock on localhost:9090 for S3; ElasticMQ on localhost:9324 for SQS; RabbitMQ on localhost:5672 for RabbitMQ |
| Bridge | the file that plugs a module in, such as `server/src/orders.rs`, and `framework/src/bridges/*.rs` | one module's port, answered by another module: run against that module, in memory | nothing |
| Hooks | `framework/tests/hooks/`, and `framework/src/commands.rs` for those that only a command uses | what a project's module may give and is given, and every other hook of `Bento`: a small library program uses each, in memory ([ADR 0134](adr/0134-plug-modules-in-through-one-trait.md)). And what a program is while a module of its own, or `files`, is off, and what the module still does there (`switches.rs`) | nothing |
| API | `server/tests/api/`, with what every program's tests share in [`testing/`](../testing/src/lib.rs) ([ADR 0201](adr/0201-share-the-tests-helpers-as-a-package.md)) | routes, status codes, wire format, error format, GraphQL; and in `tls.rs`, which each project has too, that the program asks Postgres first for a post-quantum key exchange ([ADR 0213](adr/0213-ask-postgres-for-a-post-quantum-key-exchange.md)) | nothing |
| Refusals | `server/tests/api/refusals.rs` | every action that the modules declare, and every REST route and GraphQL field that asks for one, refuses a caller whom no policy allows it, and changes nothing. Its table, `ASKS`, says what each route and field asks for: one who may do everything but that is refused too, so a use case that asks for another action, or on another resource, fails, and one who may do that alone is let through, so one that asks for more fails as well. This repository's table holds the rows of Bento's own modules too: in a project that takes Bento as packages, it lists the project's alone | nothing |
| Queries | `server/tests/api/queries.rs` | no list asks the database again for each of its rows: each, over REST and over GraphQL, makes no more queries for 20 rows than for 2, and as many as [`server/queries.txt`](../server/queries.txt) says. One that makes more for more rows fails, with its name and the query that repeats. So does a list that the table, `LISTS`, leaves out, which a test without a database finds. This repository's table holds the lists of Bento's own modules too: in a project that takes Bento as packages, it holds the project's alone ([ADR 0235](adr/0235-keep-how-many-queries-each-list-makes.md)) | `DATABASE_URL` |
| Schema snapshot | `server/tests/api/schema.rs` | GraphQL contract changes are deliberate | nothing |
| GraphQL compatibility | `xtask/src/graphql.rs`, and `xtask/tests/graphql_compatibility.rs` | each kind of change that [ADR 0037](adr/0037-what-the-api-promises-its-clients.md) calls breaking is found and named, what only adds passes, and a declared break lets no other through | nothing |
| OpenAPI snapshot | `server/tests/api/openapi.rs` | REST contract changes are deliberate: `server/openapi.json` is the document the code generates, every operation in it is a route, and a route that leaves it changes its counts of paths and operations; review catches a route served with `.route(…)`, which never enters it ([ADR 0078](adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md)) | nothing |
| Shared checks | `testing/tests/`, and `testing/src/built_ins.rs`, `snapshots.rs`, `tls.rs` and `app.rs` | that the checks which every program's tests run find what they are for: on a small module of its own, an action, a route or a field without a row, a row for an action that is gone, and a use case that asks for nothing (`refusals.rs`); a document that breaks a rule, and a list that takes any limit, while routes that take and answer more than Bento's own pass (`openapi.rs`); a list that asks for each of its rows, over REST or in a field of its items, one that makes other queries than its file says, and one without a row (`queries.rs`); built-ins that changed under the same revision; a program that asks for an older key exchange first; and a snapshot that is out of date, or, where `CI` is set, missing | nothing, but `DATABASE_URL` for what counts queries |
| Telemetry names | `server/tests/telemetry_names.rs` | the spans, metrics and attributes that the requests and jobs of this test export, with the values of those that take a few, are those that the [observability plan](product/observability-plan.md#stable-names) promises, both ways ([ADR 0110](adr/0110-promise-the-names-of-spans-metrics-and-attributes.md)). So are the attributes that say where every export comes from, by the list in `platform::telemetry`, whose own test holds the exports to it. None of them, nor any line of the log at `TRACE`, holds a password, a code, a token or another secret that these requests sent or got. It reads the plan, so a change of the plan alone runs it only once it is on `main` | nothing |
| Runbook | `server/tests/runbook.rs` | the query that [RB-01](product/runbook.md#rb-01-deploy-a-new-version-and-apply-migrations) gives an operator names the session that holds the migration lock, and no other; the searches that it gives for somebody who wrote to the database show what stands between a query and a table, whoever lost all that they held, also where a record says that they were deleted, and what was put on a role or taken off it, by its older names too. It reads the runbook, so a change of the runbook alone runs it only once it is on `main` | `DATABASE_URL` |
| Guides | `server/tests/guides.rs` | the triggers that [the guide](guides/encrypt-sensitive-data.md#encrypt-a-column-that-holds-readable-values-already) has a module copy into its migrations do what `platform::testing::encrypted_columns_are_there` asks of a module. It reads the guide, so a change of the guide alone runs it only once it is on `main` | `DATABASE_URL` |
| Replica | `server/tests/read_your_writes.rs` | the app, on Postgres, with a replica that never receives a write: a caller lists their own write at once, over REST and GraphQL, while another caller's list reads the replica; at 0, or without a replica, lists read as before ([ADR 0087](adr/0087-send-a-callers-reads-to-the-writers-after-they-write.md)) | `DATABASE_URL` |
| Busy database | `server/tests/busy.rs`, and `framework/tests/hooks/busy.rs` for an adapter that gives up by itself | the app, on Postgres, while a table is locked and the requests that wait for it hold every connection: the others get 503 `request.server_busy`, over REST, over GraphQL and at the token endpoint, and are asked to come again only if they wrote nothing; once the table is free, all work again. A table that is missing stays a 500 and an `ERROR` ([ADR 0248](adr/0248-answer-503-while-the-database-is-busy.md)) | `DATABASE_URL`; nothing for the second |
| Locked table | `server/tests/commands.rs`, and `platform::testing::is_a_common_read` in an adapter's tests | the binary, while somebody locks a table that every signed-in request reads: those requests get 503, and the others are answered as usual; once the table is free, all are. And of a read that nearly every request makes, one at a time waits for the lock ([ADR 0247](adr/0247-let-a-lock-on-one-table-fail-only-the-requests-that-need-it.md)) | `DATABASE_URL` |
| Hosts | `server/tests/api/hosts.rs`, and `server/tests/probes.rs` for the binary | with `APP_ALLOWED_HOSTS`, a request for a host that is not listed is refused before anything else runs, whatever it asks for, and so is one that names no host, or several; a health probe never is ([ADR 0242](adr/0242-answer-only-for-the-hosts-that-a-deployment-lists.md)) | nothing; `DATABASE_URL` for the binary |
| The `.env` file, and settings that are not text | `server/tests/commands.rs` | every command but `--version` and `--help` stops at a line of the file that cannot be read, and names the file and the line, and never what the line holds. One that is a named pipe counts once something has written to it, and the command says that it waits. One that gives nothing stops the command, and of two commands that read it at once, on Linux, neither goes on with a part. In a directory that is closed to the program's user, as the image's is to all but its own, a command runs without one. A setting whose value is not UTF-8 stops each command that reads it, and every command where `.env` sets it too | nothing |
| Binary | `server/tests/telemetry.rs`, `server/tests/commands.rs`, `server/tests/encryption.rs`, `server/tests/admins.rs`, `server/tests/forged_rows/`, `server/tests/mail_transport.rs`, `server/tests/probes.rs`, `server/tests/switches.rs` | the binary exports traces, metrics and logs over OTLP, as its environment says, the gauges of what waits and how full each database pool is from `serve` and from `work`; `serve` and `work` stop at start where they cannot store files, and the one-off commands still run there; `serve` stops at start with `APP_GRAPHIQL=true` but not `APP_GRAPHQL_INTROSPECTION=true`, or with either but no GraphQL, and `migrate` runs; behind an identity provider, `serve` says as it starts who may come in, and logs few of its refusals, and a required claim that is blank or half a one stops every command that reads the settings; while the provider is down, `serve` does not start and `work` runs, and while RabbitMQ is down, neither starts, while the commands that repair access run through both; where the configured email sender refuses a mail setting, `work`, and `serve` while it runs the workers, stop at start and say what was refused, while the other commands, and `serve` without the workers, run; `work`, and `serve` while it runs the workers, warn once that `MAIL_TRANSPORT=log` sends no email, and a start that sends none does not; each start that wires the modules warns once while `AUTH_JWT_PREVIOUS_SECRETS` lists a secret, and `migrate`'s does not; with a cache server for the identity module, `serve` and `work` warn once as they start when it may evict keys, or does not say, and when the list of revoked tokens begins there, and stop when it refuses the script that lists revoked tokens, or, where this server keeps the accounts, what reads the list, naming the variable and never its password, while the other commands neither ask it nor run the script; a command that runs once logs on stderr, and prints its answer alone on stdout; `serve`, on SIGTERM, answers readiness with 503 while it still serves, for `APP_SHUTDOWN_DELAY_SECS`, then exits; `work` answers its probes on `APP_HEALTH_PORT`, and, while SQS is out of reach, is not ready from its first answer. Readiness follows the job worker's last claim: while every slot runs a job, the worker claims nothing, and readiness keeps that answer. Three `migrate` started at once on an empty database all succeed, and leave no index invalid, and one that waits for its turn says so once. Three `serve` started at once on a new database all start, and create each built-in role and policy once. `grant-role` gives the role to the user with the id it is given, and refuses an address before it reaches anything. `migrations` lists every module's migrations, and which have run, and runs none, whatever `DATABASE_RUN_MIGRATIONS` says; it fails where `migrate` would refuse what it finds. `routes` runs with no configuration at all, and lists what is on. So do `--version` and `--help`, which says how to use the command that it follows, and starts nothing. A command that takes no argument refuses one. With no switch set, `serve` has neither GraphQL nor uploads, and makes no tables for them; a switch that is wrong stops every command, and is named; and a module that was on and is off answers nothing, and still has a deleted user's data erased, or keeps their files, with the records, where its settings no longer say where those are ([ADR 0170](adr/0170-turn-apis-and-modules-on-with-switches.md)). `dead-jobs` never migrates, whatever `DATABASE_RUN_MIGRATIONS` says, and runs while the provider and RabbitMQ are down, but for `retry`, which fails, since it queues a job. `set-rollout`, `keys`, `admins`, `users` and `emails` never migrate either, and run while both are down. `admins` lists who has an admin's power, by which policy, role and group, what of it is not signed or does not count, whether both a user and a service account have the id, and whether `ACCESS_ADMINS` lists them: `grant-role` refuses anybody else a role with that power, and a former admin whose old rows somebody puts back is none. `users` finds an account by an address that it reads from standard input, corrects it, records that, and logs neither the address nor the name. No command but `migrate`, `migrations` and `routes` runs without the root key that locked the modules' keys. A database that an earlier release used comes to encryption through `APP_ENCRYPTION=both` and `keys rotate --all`, and goes back to `off` the same way, and `keys relock` lets another root key take the old one's place: each time, what was there before is there after. Whoever puts their own address on somebody else's account in the database is sent no link to it. Once the root key is lost, the guide's steps, run as it has them, leave nobody an address or a password that somebody else put there, nor a password from before. The ways to an admin's power that take nothing but SQL, those of #462, each work with `APP_ENCRYPTION=off`, and with `on` give nothing, while the log names the row; what was right once and is put back counts until the keys have changed. Whoever reads the database, or the logs, finds nothing of what people gave the server, in any column of any table but those that a short list names with the reason, while emails and jobs wait, fail and die; with `off`, each of these words is found, and once the keys have changed to `on`, none is. While `keys rotate --all` runs, nobody is signed out and no request is refused. `keys check` runs with a login that may only read, and names each row that does not count, and `clear-grants` empties it, so that its requests go on. `seed` fills a new database once, and prints the addresses alone; without `SEED_PASSWORD` it stops before it reaches anything, and while RabbitMQ is down its emails wait. Every command but `routes` stops at a database whose default isolation level is not `read committed`. A pool of no connections, or of two sizes, stops a command as it starts. `serve` reaches its database where the program's first thread has little stack, as on Windows | `DATABASE_URL` |
| Upgrade | `server/tests/upgrade/` | a deployment goes from the last release to this version, back, and forward again, while people ask both releases: no request fails, what people were told is still so whichever release they ask, each email comes once, each release does the jobs that the other left, and neither logs an error. And a migration that breaks the last release is noticed, with the step, the release and the request: a column with another name, a new one that has to be filled, a value that the last release does not know, and rows that are gone ([how to run it](#the-upgrade-from-the-last-release)) | `DATABASE_URL`, and Valkey on localhost:6379 |
| Journeys | `server/tests/journeys/` | that the parts work together for whoever uses the API: each walks through it as a client does, on the program itself with Postgres, Valkey, RabbitMQ, an S3 store and a mail server behind it, such as from a sign-up to the link in the email ([how](#journeys)) | `cargo xtask journeys`, which starts all of that in Docker |
| Architecture | `xtask/tests/architecture.rs` | the dependency rule, the migration layout, the AGENTS.md files, and that each job's and step's `uses:` names its action, reusable workflow or `docker://` image by commit or digest, or a path in the repository, but not the images that `container:`, `services:` or a script start, nor what a step's local action runs ([ADR 0075](adr/0075-check-that-workflows-pin-what-they-run.md), [ADR 0081](adr/0081-pass-a-local-step-action-until-the-repository-has-one.md)), and that each step that runs ClusterFuzzLite's images gets no token where it may fuzz a pull request's code ([ADR 0141](adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md)), and ends its listing of the repository's artifacts at the last page ([ADR 0095](adr/0095-end-clusterfuzzlites-listing-of-artifacts-at-the-last-page.md)), and that each step that runs `taiki-e/install-action` sets `fallback: none`, so that it installs only a release whose hash the action's manifest holds ([ADR 0156](adr/0156-let-install-action-fall-back-to-nothing.md)) | nothing |
| Migrations | `xtask/tests/migrations.rs`, and `cargo xtask migrations` for a branch | each migration follows the [rules](guides/change-the-database-schema.md#the-check); a branch changes no merged migration, and deletes one only with its whole module. A rules check, not a proof: it accepts any `-- safe:` reason as written, so review still decides whether the running release keeps working | nothing |
| Generated code | `xtask/src/generate.rs`, `xtask/src/new_module.rs`, `xtask/src/new_use_case.rs` | what `cargo xtask new-module` and `new-use-case` write, on a copy of this workspace, has a place in each file that it changes, and breaks no rule. Only CI's [last step](#what-ci-runs) of Tests without services compiles it, and runs its tests | nothing |
| The checks in a project | `xtask/tests/project.rs` | the checks and the generators, in a project laid out from this repository's files that takes Bento's packages from outside its workspace, with the example module and without: it passes, a crate that names a package that it may not is refused, and so is a use case that asks nobody, and what the generators write passes too. An upgrade of Bento that asks for something is refused until the project records it, as are a copy of a package that is behind and a jump that one deploy cannot make ([ADR 0203](adr/0203-show-a-project-what-an-upgrade-asks.md)). It compiles nothing ([ADR 0200](adr/0200-give-a-project-the-checks-as-a-package.md)) | nothing |
| The command | `cargo-bento/tests/` | the project that `cargo bento new` makes of this repository's files passes the checks of its files, and names no file that is not here; and what `cargo bento update` and `take` change, leave and refuse, in projects of a small repository that stands in for this one, with a tag for each release ([ADR 0202](adr/0202-start-a-project-from-a-recipe-that-each-release-holds.md), [ADR 0204](adr/0204-update-a-project-by-a-three-way-merge.md)) | nothing |
| Load | `load-tests/` | how many requests a release build answers, where it slows down, and whether it stays right with more than it can take, beside another build if there is one ([guide](guides/measure-load.md), [ADR 0241](adr/0241-measure-load-beside-the-last-release.md)). `cargo test` tests the load tests, against servers with a fault each, which they must find | `cargo run --release -p load-tests`, with `DATABASE_URL`, on a machine that does nothing else meanwhile |

Test each behaviour at the lowest level that can show it. A validation rule, or what a policy allows, is a domain test. "A caller who may not read an order gets its 404" is a use-case test, with actors built by hand (`Actor::user(id)`) and a fake authorizer. "Sign-up with a taken email is a 409 with code `users.email_taken`" is an API test.

## Commands

```sh
cargo test --workspace                      # everything except Postgres, S3, SQS, RabbitMQ and Redis
cargo test -p orders-domain                 # one crate
cargo test -p 'orders-*'                    # one module: every package whose name starts with orders-;
                                            # those of Bento's own start with bento-, as 'bento-users-*'
if packages=$(cargo xtask affected); then [ -z "$packages" ] || cargo test $packages; fi
                                            # what your change can affect, as each push checks it:
                                            # nothing when nothing is, and no test if it fails;
                                            # on stderr, how to run the integration tests it calls for
cargo test -p server --test api rest        # API tests whose name contains "rest"

cargo xtask check                           # all that CI would check of your change, as below
cargo build --release -p server && cargo run --release -p load-tests
                                            # how many requests it handles, and where it slows down,
                                            # with DATABASE_URL set (guides/measure-load.md)

cargo xtask prove                           # the contracts in verus! blocks, which tests do not check;
                                            # -p bento-access-domain for one crate

docker compose up -d                        # Postgres, S3Mock, ElasticMQ, RabbitMQ and Valkey, for the adapter tests
DATABASE_URL=postgres://bento:bento@localhost:5432/bento \
  cargo test --workspace -- --include-ignored

cargo xtask journeys                        # the whole API as its clients use it, on a server of its own
                                            # with every service behind it, in Docker (see Journeys, below)

UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema   # accept a GraphQL schema change
UPDATE_SNAPSHOTS=1 cargo test -p server --test api openapi  # accept a REST change: server/openapi.json
cargo xtask graphql-compatibility           # whether your GraphQL schema change breaks a client

DATABASE_URL=postgres://bento:bento@localhost:5432/bento \
  cargo test -p server --test api -- --ignored queries
                                            # ask for each list with 2 rows and with 20, and compare
                                            # its queries with server/queries.txt;
                                            # with UPDATE_SNAPSHOTS=1, write that file instead

git diff "$(git merge-base origin/main HEAD)" > mutants.diff
cargo mutants --in-diff mutants.diff --test-workspace=true --timeout 300 --gitignore=true
                                            # the mutants of your change that no test catches,
                                            # each tested with every test that needs no service,
                                            # in a copy of the tree without what git ignores,
                                            # such as .env; a worktree kept inside the clone
                                            # is copied, unless git ignores it;
                                            # it writes what it found to mutants.out;
                                            # install it first with
                                            # cargo install --locked cargo-mutants@27.1.0
```

### Check a change

`cargo xtask check` makes the checks that [CI](#what-ci-runs) would make of your change, before you push it ([ADR 0233](adr/0233-check-a-change-with-one-command.md)). Your change is what your working tree has and `origin/main` has not, committed or not: fetch `main` first if it is old. It checks the packages that the change can affect, goes on when a check fails, and ends like this, here for a change to the orders that calls `unwrap()` (some lines are cut):

```text
Check                   Result    Time  Command
Format                  passed    3.0s  cargo fmt --all --check
Migrations              passed    0.5s  cargo xtask migrations
Unused dependencies     passed    1.1s  cargo-machete
Dependencies            not run         cargo-deny 0.22.3 is not installed
Workflow lint           in part   0.0s  actionlint
                                        not the scripts: shellcheck is not installed
…
Lint                    FAILED    1.3s  cargo clippy $(cargo xtask affected) --all-targets --locked -- -D warnings
Tests without services  passed   81.1s  CI=true cargo test $(cargo xtask affected) --locked --no-fail-fast
…
Integration tests       not run         postgres: DATABASE_URL is not set

To run the rest here:
- Dependencies: cargo install cargo-deny --version 0.22.3 --locked
- Workflow lint: https://github.com/koalaman/shellcheck#installing
- Integration tests: docker compose up -d --wait postgres, and DATABASE_URL=postgres://bento:bento@localhost:5432/bento
…

Left to CI:
- Fuzzing: runs the fuzz targets for five minutes
- New project: makes two projects on Bento, and builds and tries them
…

Not committed, so CI will not see it: modules/orders/domain/src/order.rs.

FAILED: Lint.
```

- **What failed** wrote why above the table, and its command there runs it alone.
- **What could not run, or only in part,** is no failure: the command exits 1 only if a check that ran failed, and CI makes the rest. It installs nothing but Verus, which the first proof downloads ([guide](guides/prove-a-function.md)). It runs a tool only at the version that the workflows name, since another finds more, or less. One that CI runs from an image also runs from that image, once you have pulled it.
- **Two checks see less than CI's.** Secrets reads commits, so commit, and run the command again before you push. Workflow security leaves out the audits that ask GitHub, which would get a token of yours.
- **Workflow lint** reads the scripts in the workflows too, where [shellcheck](https://github.com/koalaman/shellcheck#installing) is installed, at any version.
- **The integration tests** run for each service that is there, and write to it: Postgres where `DATABASE_URL` says, and the others where something answers on their ports. The table names each place.
- **API journeys** run once `cargo xtask journeys` has downloaded what it needs.
- **`--fix`** first formats the code, and writes anew what the API says of itself and, with `DATABASE_URL`, how many queries each list makes. It names the files that changed: read them before you commit them.
- **`--list`** says what would run, and runs nothing. **`--all`** checks everything, as CI does on `main`.
- **`--base <branch>`** names the branch that releases are built from, if that is not `main`. A branch that is stacked on another one leaves it out: CI compares it with `main` too.

CI checks every package of a change to what `xtask` is built from, such as `Cargo.lock`, whatever it affects ([below](#what-ci-runs)). The command checks what it affects there too, and its first and last lines say so.

The command has been tried on Linux alone. On Windows, run it in WSL.

**A new check of CI's** is made by the command as well, or left to CI with a reason: add a line to `CHECKS` or `LEFT` in [`xtask/src/check.rs`](../xtask/src/check.rs). A test there compares both with the workflows, and with the CI of a new project, and fails until you do ([what it cannot tell](adr/0233-check-a-change-with-one-command.md#consequences)).

### The upgrade from the last release

What a migration does, and what an adapter of Postgres, the encryption or the cache leaves for others to read, reaches the last release too: it still runs beside this version during a rollout, and runs again after a rollback. `server/tests/upgrade/` takes a deployment there and back, with both programs ([ADR 0240](adr/0240-go-through-each-upgrade-in-a-test.md)):

```sh
docker compose up -d --wait postgres valkey
DATABASE_URL=postgres://bento:bento@localhost:5432/bento \
  cargo test -p server --test upgrade -- --include-ignored --nocapture
```

The first run builds the last release from its tag, which takes some minutes, and keeps it in `target/tmp/releases/`. A clone without tags fetches them first, with `git fetch --tags`, and a shallow one with `git fetch --tags --unshallow`. Later runs take about a minute. `--nocapture` prints what people asked in each step, and the slowest answer. To start from another release than the last, name its tag: `UPGRADE_FROM=v0.4.0`.

A failure says in which step it happened, which release answered which request, and what that release logged. This one is of a migration that `cargo xtask migrations` accepts, since it cannot tell what 0.5.0 writes:

```text
v0.5.0 alone, while this version migrates:
- POST /api/v1/orders, answered by v0.5.0, 12 times: 500, not 201: {"type":"about:blank","title":"Internal Server Error",…}
    error returned from database: new row for relation "orders" violates check constraint "orders_total_is_even" …
```

- **Where the last release fails**, the change breaks it in every deployment too. [Change the migration](guides/change-the-database-schema.md#the-rules), or how this version writes what the last release reads.
- **Where the change breaks the API on purpose**, change what people ask in `people.rs` too. They then do what each client has to do during the upgrade, so it goes in the changelog.
- **Where a deployment has to do more than roll out**, such as to set a variable while both releases run, put that in `ASKS`, in `releases.rs`, and in the changelog as a Required action.

### Checks with other tools

CI checks the workflows, the code, the history and the REST API with tools that Cargo does not bring. `cargo xtask check` runs each that it finds. Each command here runs one alone, at the version that CI runs, from the root of your checkout.

**The workflows' security**, as Workflow security checks it, but offline:

```sh
docker run --rm -v "$PWD":/repo:ro -w /repo \
  ghcr.io/zizmorcore/zizmor:1.33.1@sha256:ecd3ffe6158de1322e05a044ed43749bee12b1dccb7e1a7859bc6ac4b2a1c516 \
  --min-severity low .
```

Without a token, zizmor skips the online audits, which CI runs with its read-only token. Don't hand it yours, which may reach more than this repository.

**The patterns that the rules forbid in the code**, as Code patterns looks for them. The rules are in `ast-grep/rules`, and their tests in `ast-grep/tests` ([ADR 0067](adr/0067-check-the-code-for-forbidden-patterns-with-ast-grep.md)):

```sh
cargo install ast-grep --version 0.51.3 --locked   # once
ast-grep test --skip-snapshot-tests && ast-grep scan
```

**Secrets in every commit**, as Secrets looks for them. The command mounts the clone's git directory too, which a worktree keeps outside it:

```sh
common=$(git rev-parse --path-format=absolute --git-common-dir)
docker run --rm -v "$PWD":"$PWD":ro -v "$common":"$common":ro -w "$PWD" \
  ghcr.io/betterleaks/betterleaks:v1.10.1@sha256:f345c1ac502abc51ec334c3d815ad18a79fb1509555fc4496b2cb88e760681b3 \
  git . --config .github/betterleaks.toml --log-opts=HEAD --redact --no-banner --verbose
```

**What breaks a REST client**, as REST compatibility checks it, with oasdiff 1.46.0, from its release, as `pull-request.yml` downloads and checks it. A break you mean declares each finding in [`server/openapi-breaking.md`](../server/openapi-breaking.md):

```sh
base=$(mktemp -d) &&
  git show "$(git merge-base origin/main HEAD):server/openapi.json" > "$base/base.json" &&
  (cd "$base" && oasdiff breaking base.json "$OLDPWD/server/openapi.json" --fail-on ERR \
    --severity-levels "$OLDPWD/server/openapi-levels.txt" \
    --err-ignore "$OLDPWD/server/openapi-breaking.md" --allow-external-refs=false)
```

## What CI runs

CI checks in three tiers, one workflow each, and each checks only what a change can affect ([ADR 0045](adr/0045-test-in-tiers.md), which amends [ADR 0022](adr/0022-check-what-a-change-affects.md)):

| Workflow | Runs on | Checks |
| --- | --- | --- |
| [Commit](../.github/workflows/commit.yml) | Each push to a branch other than `main` | What changed; Format and lint; Tests without services; Proofs; Migrations; Unused dependencies; Dependencies; Workflow lint; Workflow security; Code patterns; Doc warnings |
| [Pull request](../.github/workflows/pull-request.yml) | Each pull request into `main` | What the pull request changes; Integration tests; Minimum Rust version; Docker image; Fuzzing; New project; API journeys; REST compatibility; GraphQL compatibility |
| [Publish documentation](../.github/workflows/docs-site.yml) | Each push to `main` in this repository, or Run workflow on `main` | Builds the site from the pushed revision and checks its links, search, Markdown, examples and schemas before publishing to [bento-rs.dev](https://bento-rs.dev/) |
| [Fork](../.github/workflows/fork.yml) | Each pull request into `main` from a fork | Those of Commit and Secrets, each twice: as `Commit checks / Format and lint`, where its log is, and as `Format and lint`, which says how that one ended |
| [CI](../.github/workflows/ci.yml) | Each push to `main`, and Run workflow (Actions, then CI) on any branch | Commit, Secrets and Pull request, on everything: every package, every service and every test, the minimum Rust version, the image, the fuzz targets and the journeys |
| [Nightly fuzzing](../.github/workflows/fuzz.yml) | Each night, and Run workflow | Batch fuzzing, for an hour, at 03:17Z; Corpus pruning, at 06:17Z ([fuzzing](#fuzzing)) |

On the same pushes as Commit, [Secrets](../.github/workflows/secrets.yml) scans every commit of the history for secrets, with Betterleaks, in a workflow of its own: a push stops the Commit run of the push before it, but never a scan ([ADR 0061](adr/0061-scan-every-commit-for-secrets-with-betterleaks.md)).

**REST compatibility**, in Pull request, compares the base's `server/openapi.json` with the change's, with oasdiff 1.46.0, and fails on each breaking change of oasdiff's level ERR, such as a route removed or an input made required, that [`server/openapi-breaking.md`](../server/openapi-breaking.md) does not declare. A pull request is compared with the base it merges into, and a push to `main` with the commit before it, never a branch with its own previous commit; with no document in the base, it passes ([ADR 0090](adr/0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md)). It does not catch all that [ADR 0037](adr/0037-what-the-api-promises-its-clients.md) calls breaking, such as a deprecated route removed too soon, so review still reads the document's diff; an optional field removed from a response, and a request's parameter or field removed without deprecation, fail, as [`server/openapi-levels.txt`](../server/openapi-levels.txt) raises them to ERR. It has been a required check since 2026-12-23.

**GraphQL compatibility**, in Pull request, does the same for `server/schema.graphql`, with the same base and `cargo xtask graphql-compatibility`. It fails on each change that breaks a client, such as a field that goes, an argument that is new and required, or a new value of an enum that answers hold, unless [`server/graphql-breaking.md`](../server/graphql-breaking.md) declares it. What the base had deprecated may go ([ADR 0238](adr/0238-fail-a-change-that-breaks-a-graphql-client-unless-it-says-so.md)). It builds xtask only when the schema changed. It has been a required check since 2027-01-02.

**A renamed copy.** A project that starts as a copy of this repository runs `cargo xtask rename` ([guide](guides/new-project.md#2-rename)), which puts its name wherever Bento's stands, but in what is Bento's own in every project, such as its packages' names, its website's address and the `urn:bento:` that resources' names start with. Code that counts on the length of that name, or holds it in an identifier, where a project's may have a dash, compiles here and not there. So, in Bento's own repository and its forks, which CI knows by the program's name ([ADR 0143](adr/0143-start-a-project-from-a-clone.md)), Format and lint ends by renaming its checkout to `my-api`, and runs `cargo check` on the affected packages, tests included (#312). It also checks that the rename left the migrations as they were, since Bento's are merged already, and a merged one never changes, and runs the architecture check (#324). A test of xtask checks that the AGENTS.md files fit in what Codex reads with a name of 64 characters too, the most that `rename` takes (#338). The step runs none of the copy's tests: one that makes a secret of the name, say, fails only for a short name. To run them, on what you have committed, for a name of your choice:

```sh
git worktree add --detach ../renamed &&
  (cd ../renamed && cargo xtask rename my-api && cargo test --workspace)
git worktree remove --force ../renamed
```

**A generated module.** `cargo xtask new-module` and `cargo xtask new-use-case` write code that nothing compiles until someone runs them ([ADR 0106](adr/0106-generate-modules-and-use-cases-from-templates.md)). So, there too, Tests without services ends by writing a module and three use cases into its checkout, and asks of them what CI asks of every change: the tests, clippy, the format and the docs. They are for purchase order lines, since `cargo fmt` breaks the most lines for a long name. It does so on `main`, and on a branch that changes what the module is built on, wired into or tested with, `shared/`, `framework/`, `server/` or `testing/`, which `cargo xtask affected --github` prints as `generators=true`, or anything that xtask itself is built from, the commands and their templates among it, for which a push checks everything, as the table below says. The first two commands there leave everything passing. To try the same on what you have committed:

```sh
git worktree add --detach ../generated &&
  (cd ../generated && cargo xtask new-module invoices &&
    cargo xtask new-use-case invoices GetInvoice && cargo test --workspace)
git worktree remove --force ../generated
```

**A new project.** `cargo bento new` makes a project of this repository's files, which nothing builds as a project until someone starts one ([ADR 0202](adr/0202-start-a-project-from-a-recipe-that-each-release-holds.md)). So, there too, New project, in Pull request, starts two and tries them, as a person would:

- **`demo` takes Bento from crates.io**, which a folder stands in for while nothing of Bento's is there. [The packing](../cargo-bento/src/pack.rs) puts in it each package as a release would publish it, the command's own among them, and each outside crate that the lockfile names. A package is built there from its own files alone, so one that needs any other file of the repository fails. The job runs what the project's own CI runs, but its image, and the advisories, which Dependencies checks for the same crates. Then it writes a module with `cargo xtask new-module` and tests it, runs the server as the project's README does, and asks it a few things over REST and GraphQL.
- **`bare` starts without the example**, and takes Bento from the very commit that is checked, by git, as each project does until Bento is on crates.io. The job runs its tests.

It does so on `main`, and on a pull request that changes what a project starts with or is built with: `cargo-bento/`, `server/`, `modules/orders/`, `modules/AGENTS.md`, `framework/`, `testing/`, `shared/`, `xtask/`, or a file of the root that [the recipe](../cargo-bento/template/recipe.toml) takes, such as `.env.example`. `cargo xtask affected --github` prints that as `project=true`. Only the run on `main` tries a project for a change to another of Bento's modules. The New project job has been a required check since 2026-12-30, so a pull request cannot merge while it fails.

To try a project of what your checkout holds, committed or not, pack it, then do as the command says:

```sh
cargo run -p cargo-bento --example pack -- ../packed
```

**The journeys.** API journeys, in Pull request, runs [`cargo xtask journeys`](#journeys), which walks through the whole API on the program itself, with every service behind it ([ADR 0237](adr/0237-walk-through-the-whole-api-with-hurl.md)). It does so on `main`, and on a pull request that changes code that the program is built from, a journey, `app.toml`, `docker-compose.yml` or that command, which `cargo xtask affected --github` prints as `journeys=true`. When a journey fails, the job's log says which request did, and its artifact, `journeys`, is the log of the program. The API journeys job has been a required check since 2027-01-02, so a pull request cannot merge while it fails.

Outside the tiers, [Scorecard](../.github/workflows/scorecard.yml) scores how the repository guards its supply chain, on each push to `main` and weekly. It holds nothing: what falls short is an alert in code scanning ([ADR 0060](adr/0060-score-the-supply-chain-with-openssf-scorecard.md)). Its Vulnerabilities check skips each advisory that [`osv-scanner.toml`](../osv-scanner.toml) names, until its `effectiveUntil` ([ADR 0157](adr/0157-let-scorecard-skip-an-accepted-advisory-until-a-date.md)). To see what it counts, run osv-scanner 2.7.1, the version it takes, on a copy of the commit: `git archive HEAD | tar -x -C <empty folder>`, then `osv-scanner scan source -r <that folder>`.

[CodeQL](../.github/workflows/codeql.yml) follows what a request holds through the Rust code to a dangerous use, such as a query or a log, and reads the workflows for mistakes of their own kind, with its extended query suite ([ADR 0064](adr/0064-run-codeqls-extended-query-suite.md)). It runs on each push to `main` and on each pull request into it, from a fork too. Code scanning's default setup would leave those from forks out, so it stays off ([ADR 0211](adr/0211-run-codeql-from-a-workflow.md)). What CodeQL finds is an alert in code scanning, which can hold a pull request, as below. GitHub knows an alert by its file and the text from its line on. So one that was dismissed comes back open, under another number, when its file moves or the lines after it change, and the pull request's check often leaves it out: after such a merge, look at `main`'s open alerts ([ADR 0212](adr/0212-keep-the-dismissed-alerts-when-another-scan-takes-over.md)).

[Rescan](../.github/workflows/rescan.yml) learns what was published since the last push, every Monday and from Run workflow. Released image scans the newest release's image with Grype, as its release did, ignoring nothing, and Advisories checks `main`'s crates against RustSec's advisories with cargo-deny. It holds nothing: GitHub notifies a failed run to the user who created the workflow, or who last changed its schedule or enabled it, so once it is on `main` the maintainer disables and enables it; and each vulnerability with a fix in the image is an alert in code scanning ([ADR 0066](adr/0066-rescan-the-released-image-and-mains-crates-every-week.md)).

[Mutants](../.github/workflows/mutants.yml), outside the tiers too, reports the mutants that no test catches, on each pull request whose change holds Rust code. A mutant is the change's code with one small edit, such as `>` made `>=`, and a test should fail on it. cargo-mutants tests each mutant of the lines that the change adds or alters with the tests that need no service of the packages that the change can affect, as Tests without services runs them. The job's summary holds the counts and the mutants that no test caught, and its artifact, `mutants.out`, each mutant's diff and log. It reports and never gates: no ruleset requires it, `ci.yml` does not call it, and it passes whatever it finds. It makes none of code in a `verus!` block, which a proof covers. A missed mutant is a question for the review, not a failure: a test that needs a service may check its line, as the contract tests check the adapters' SQL ([ADR 0069](adr/0069-report-the-mutants-no-test-catches.md)).

[DAST](../.github/workflows/dast.yml) tests the running server from outside, as a client or an attacker would ([ADR 0065](adr/0065-test-the-running-server-from-outside.md)). It builds the server, starts it with Postgres and Mailpit, and signs a user up. On a pull request that can change the server, Schemathesis sends it queries and mutations made from `server/schema.graphql`, and fails on a server error: a 5xx, or a GraphQL error that the server marks as its own, `INTERNAL_SERVER_ERROR`, `SERVICE_UNAVAILABLE`, or `ANSWER_LEFT_OUT` where it had no room. Then, as an admin, on the data that `bento seed` makes, it sends the REST API requests made from `server/openapi.json`, and fails on a server error, on an answer that is not as the document says, and on a request that the document forbids and the server takes ([ADR 0239](adr/0239-test-rest-from-its-document-and-hold-its-answers-to-it.md)). [`.github/dast/rest.toml`](../.github/dast/rest.toml) holds the names that it sends besides what it makes up: give it one that a new operation needs. graphql-cop checks GraphQL's own risks. On each push to `main`, weekly and from Run workflow, ZAP scans the GraphQL API and Nuclei runs its templates. All but Schemathesis report, in the job's summary and an artifact, and neither of its jobs is a required check yet.

[Load](../.github/workflows/load.yml) measures `main` under load beside the last release, both built on the runner, each week and from Run workflow, and a change to the load tests on its pull request ([ADR 0241](adr/0241-measure-load-beside-the-last-release.md)). It reports and never gates, as Mutants does. It fails where an answer is wrong, an order is lost or `main` is slower than the release by 10% or more, and its summary holds the numbers ([how to read them](guides/measure-load.md#read-the-report)).

Every job of these workflows starts with [Harden-Runner](https://github.com/step-security/harden-runner), in audit mode, but What changed, What the pull request changes, DAST scope, Workflow security, Secrets, Released image, Scorecard's two jobs, the two that upload CodeQL's results, and those by which Fork reports. It records each domain the job resolves and each connection it makes, with the process that made it, and the job's summary links to StepSecurity's report of them. It fails no check for what it finds, and blocks only what StepSecurity's global block list names ([ADR 0068](adr/0068-record-what-each-ci-job-connects-to-with-harden-runner.md), [ADR 0070](adr/0070-leave-harden-runner-out-of-the-jobs-that-can-ask-for-an-oidc-token.md)). A job can end with no report: when StepSecurity's service cannot be reached, or when the agent could not be installed, which its step logs as an error. That job was not recorded.

The default branch ruleset requires each check from Commit, Secrets and Pull request by name, once it has passed on `main`, as Dependencies has since 2026-12-09 ([ADR 0056](adr/0056-check-every-crates-advisories-and-licences.md)). A repository copied from Bento must not require the New project check; it is always skipped there, as [section 7 of the new-project guide](guides/new-project.md#7-protect-the-repository) explains. A release of a commit from #155 on needs the required checks too: `release.yml` publishes a commit only if its push run of `ci.yml` passed each check that the ruleset requires, and a tag runs the `release.yml` of the commit it names ([ADR 0059](adr/0059-check-the-workflows-security-with-zizmor.md)). Require both change detection jobs because a skipped check counts as passed. It also requires CodeQL's results: a pull request cannot merge while CodeQL reports on it an alert of high or critical security severity, or one of error severity, or while CodeQL is still running on it. Commit uses Verus for the proofs ([ADR 0091](adr/0091-prove-what-tests-cannot-cover-with-verus.md)), cargo-machete for unused dependencies, cargo-deny for the dependencies' advisories, licences and sources, as [`deny.toml`](../deny.toml) says, actionlint and shellcheck for workflows, zizmor for their security ([ADR 0059](adr/0059-check-the-workflows-security-with-zizmor.md)), ast-grep for the patterns in the code that the rules forbid, such as a secret in a log or SQL built with `format!` ([ADR 0067](adr/0067-check-the-code-for-forbidden-patterns-with-ast-grep.md)), and treats Rust documentation warnings as errors, including for private items. Pull request starts only the services the selected integration tests need.

If your branch predates #115, merge `main` into it or rebase it onto `main`. For a branch in this repository, push again: the next Commit run reports the Dependencies check, even if it skips the job because no package is affected. A push to a fork runs nothing here. Its pull request into `main` does: Fork runs the checks of Commit and Secrets on the merge, with a token that can only read and no secret, and reports each under the name that the ruleset requires, so nobody needs to push its commits to a branch here ([ADR 0210](adr/0210-report-the-checks-of-a-push-on-a-forks-pull-request.md)). GitHub may first ask the maintainer to approve the run, and starts none while the pull request conflicts with `main`.

Each push checks what its branch has changed since it left `main`, so the checks of a pull request's last commit cover the whole pull request. What CI checks, by change, is below. `cargo xtask affected` chooses it, but for the first row, which the workflows see to themselves: such a change could have xtask choose anything. A push also runs `commit.yml` as its branch has it, so What the pull request changes fails for a branch from before ADR 0141: merge `main` into it, and push it.

A pull request into another branch, such as one stacked on another pull request, has the checks of its pushes alone. When you point it at `main`, GitHub starts no run, and it waits for the checks of Pull request: merge `main` into it, and push it. If it holds all of `main` already, close it and open it again. To run them earlier, start CI by hand on its branch (Actions, then CI, then Run workflow).

| A change to | Each push checks | A pull request adds the integration tests of | Image and minimum Rust version, on a pull request |
| --- | --- | --- | --- |
| What xtask is built from: `xtask/`, the root `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/`, `.gitattributes` or a committed `target/` ([ADR 0141](adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md)) | Everything | Every integration | Checked |
| A module's domain, such as `modules/users/domain/src/` | That crate, the crates built from it, `framework` if it wires the module, `server` and `checks` | The integrations whose tests are built from it: the users module's Postgres tests | Skipped |
| A use case, such as `modules/users/application/src/` | The same | Postgres's tests of the crates that hold the whole program, `framework`, `testing` and `server`, of which one counts the queries of each list | Skipped |
| An adapter named after its integration, such as `modules/jobs/infrastructure/src/rabbitmq.rs`, or a module's migrations | The same | That integration alone, in the crates the change reaches: RabbitMQ's tests in `jobs-infrastructure`. For a migration, or an adapter of Postgres, the upgrade from the last release too | Skipped |
| A crate's tests, such as `modules/users/infrastructure/tests/` | That crate and `checks` | The integrations whose ignore reasons those files hold. A file that holds none, such as a helper, calls for its crate's, and for those of each test binary that declares it: the binary's, for a helper of its tests | Skipped |
| A crate's fuzz targets, such as `modules/users/domain/fuzz/` | That crate and `checks` | As for its tests | Skipped |
| ClusterFuzzLite's settings, `.clusterfuzzlite/` | Nothing | None | Skipped |
| A crate's `Cargo.toml` | As for its code | As for its code | Checked |
| A shared crate, such as `shared/kernel/` | Every crate built from it, `framework`, `server` and `checks` | The integrations whose tests are built from it, which for `kernel` is every adapter's. A file that an integration lists calls for it, and, in its crate, for each integration whose tests it holds, but for no other: `shared/platform/src/cache.rs` for Redis's, and `shared/platform/src/resources.rs` for the binary's, and for Postgres's and Redis's in `platform` | Skipped |
| `framework`'s code, but its bridges, or `server`'s | `framework` if it is its own, `server` and `checks` | The binary, and Postgres's tests of the crates that it reaches | Skipped |
| `docker-compose.yml`, or a file of `docker/` that no integration lists | `checks` | Every integration, in every crate | Skipped |
| `clippy.toml`, `rustfmt.toml`, `deny.toml` or a workflow | Everything | Every integration | Checked |
| A journey, in `server/tests/journeys/`, or its `settings.env` | Nothing | None, but the journeys run | Skipped |
| The `Dockerfile` or `.dockerignore` | `checks` | None | The image alone |
| The scan's settings, `.github/grype.yaml` | Nothing | None | The image alone |
| An `AGENTS.md` or `CLAUDE.md`, in any folder | `checks`, whose architecture test checks them | None | Skipped |
| The project's switches, `app.toml` | `server`, whose tests read it, and `checks` | None | The image alone |
| Another Markdown file outside every crate, such as the docs | `checks`, whose tests check its links, and the addresses by which messages lead to it | None | Skipped |
| Another file outside every crate that a new project takes, such as `.env.example` | `checks` | None | Skipped |
| Any other file outside every crate, such as a picture in the docs | Nothing | None | Skipped |

`server` links every module, those of Bento's through `framework`, so it is checked whenever any module changes, and so is `checks`, the crate in `xtask/`, whose architecture test reads every crate's manifest. Wherever the table says `checks`, `cargo-bento` is checked too, whose tests make projects of the repository's files, and look for each file here that a project's files name. The Migrations job checks every migration of the branch against where it left the default branch, whenever a package is affected ([guide](guides/change-the-database-schema.md#the-check)).

**Integrations.** An integration is a service that tests need. There are seven: `postgres`, `s3`, `sqs`, `rabbitmq`, `redis`, `binary`, the binary's own tests, which start `bento` against Postgres, and `upgrade`, which starts the last release beside this version. [`xtask/src/integrations.rs`](../xtask/src/integrations.rs) lists, for each, its services in `docker-compose.yml`, how the `#[ignore]` reason of each of its tests starts, and the files that hold its code alone, such as its adapters and its migrations; `cargo xtask integrations` prints them. A change to one of those files calls for that integration's tests, and, in the file's crate, for those of each integration whose tests the file holds, but for no other's ([ADR 0160](adr/0160-run-the-tests-that-a-listed-file-holds.md)): `platform`'s resources, which the binary lists, hold Postgres's and Redis's. A change to other code calls for every integration whose tests are built from it, except the binary's and the upgrade's, which run for their own files alone. The upgrade's are what two releases share: the migrations, the adapters of Postgres, and `platform`'s databases, encryption and cache. The binary's are `framework`'s code, but its bridges, `server`'s, and `platform`'s configuration, switches, resources and telemetry. `framework`'s and `server`'s call for Postgres's too, since how many queries a list makes is also how its module is plugged in ([ADR 0235](adr/0235-keep-how-many-queries-each-list-makes.md)).

**`main` checks everything**, and is the only tier that runs some tests. A pull request leaves to it the binary's tests for a change to a module, the upgrade from the last release for a change to what a job or a token carries, the image and the minimum Rust version for a change to code alone, and a test that a change breaks in a way no rule follows, such as through a file the code reads at run time. It also leaves a clash with what `main` gained since the branch left it, which git does not flag: each push checks the branch, not its merge ([ADR 0045](adr/0045-test-in-tiers.md#consequences)). Run workflow on a branch checks everything before it merges.

To see what CI will choose for your branch, run `cargo xtask check --list`, which names the checks, or `cargo xtask affected --base <the branch it merges into>`, which names the packages. The default base is `origin/main`. It counts what you have not committed yet, explains each file on stderr, and ends with the commands that run the integration tests the change calls for, as a pull request does:

```text
The integration tests run with rabbitmq: those of rabbitmq in jobs-infrastructure.
To run them as a pull request does:
  docker compose up -d --wait rabbitmq &&
    cargo test -p bento-jobs-infrastructure -- --ignored rabbitmq::
```

As a pull request does, they stop if a service does not start, make every run when there are several, and fail if any run fails. For a change to `xtask/` it names `bento-checks` alone, where CI checks everything.

Each package runs the tests of the integrations that the change calls for there. When a change calls for RabbitMQ's tests in `jobs-infrastructure` and Postgres's in `users-infrastructure`, a run with both filters would also run the Postgres tests of `jobs-infrastructure`, which the change does not call for, so each package gets a run of its own.

**Fuzzing.** A pull request fuzzes for five minutes whenever a package is affected or `.clusterfuzzlite/` changes, which `cargo xtask affected --github` prints as `fuzz=true` ([below](#fuzzing)). A change to agents' instructions, to the [upgrade guide](../framework/UPGRADE.md) or to other Markdown files outside every crate alone does not count.

## Journeys

A journey walks through the API as one of its clients does, from start to end, on the program itself with every service behind it ([ADR 0237](adr/0237-walk-through-the-whole-api-with-hurl.md)). Somebody signs up, confirms the address through the link in the email, and signs in again; or an admin lets support staff cancel small orders, and nothing else. Each is a file in [`server/tests/journeys/`](../server/tests/journeys/), written in [Hurl](https://hurl.dev): the requests in plain text, in order, each with what it must answer. So they also show whoever writes a client what to send.

```sh
cargo xtask journeys                        # all of them
cargo xtask journeys sign-up place-orders   # some, by name
```

The command starts Postgres, Valkey, RabbitMQ, S3Mock and Mailpit in Docker, builds the program, fills a new database, starts the program, and runs the journeys on it. Then it takes all of that away, also after Ctrl-C. It has ports, data and secrets of its own, so it leaves the server that you develop with alone, and can run beside it. When a journey fails, it prints the request, as a `curl` command, with the answer and what was expected of it, then the warnings and the errors that the program logged. The program's whole log stays in `target/journeys/`.

It needs Docker, with Compose 2.24.4 or later. It runs Hurl from its image, or yours, from your `PATH`, if that is as new. On Windows, run it in WSL. With Docker Desktop on Linux or in WSL, install Hurl, or [turn on host networking](https://docs.docker.com/engine/network/drivers/host/) there: without it, the image does not reach the program.

**What the program is told.** The command tells it where its services are and to use each of them, gives it secrets, and turns off the limits that count by address, since the journeys all come from one. What else it needs is in [`settings.env`](../server/tests/journeys/settings.env), beside the journeys, which is read as a `.env` is: there, GraphQL and uploads, which [`app.toml`](architecture.md#switches) leaves off. Add what a module of yours cannot do without, with a value for tests alone, since everybody can read the file. Without that file, `app.toml` alone says what is on. And without one of the services, in a project that took it out of `docker-compose.yml`, the program runs as it does by default, with its jobs in Postgres or its files on disk. Only Postgres has to be there.

**Write one** for something that people do with the API and that no journey does yet, such as what your first module is for. Every other case belongs in a [faster test](#levels). A project that `cargo bento new` made has the command, and no journey until it writes one, in `server/tests/journeys/`.

- Begin with a comment that says who does what.
- **Make the people that it needs**, with addresses that no other run has. `variable: email=ada-{{newUuid}}@example.com`, under the `[Options]` of the request that signs somebody up, keeps one address for the whole file.
- **Keep what a later request needs** under `[Captures]`, and end the line of a token or another secret with `redact`. Anyone can read CI's logs.
- **Ask again for what happens a moment later**, such as an email or what a job does: `retry: 300` and `retry-interval: 200ms`, under `[Options]`, wait for up to a minute.
- **Count on nothing that another journey changes**, since they all run at once. Take away the policies, the groups and the accounts for programs that you make. What everyone shares, such as a feature's rollout, is changed by one journey at most.
- The program is at `{{host}}`. Its first admin is `{{admin_email}}`, with `{{admin_password}}`. `{{inbox}}` is Mailpit, which [finds the emails](https://mailpit.axllent.org/docs/api-v1/) to an address, as `sign-up.hurl` asks it to.

**To try another server**, such as a deployment for tests, run Hurl on the same files:

```sh
HURL_SECRET_admin_password='<password>' hurl --test \
  --variable host=https://test.example.com \
  --variable inbox=https://mailpit.test.example.com \
  --variable admin_email=admin@example.com \
  server/tests/journeys/*.hurl
```

Never try one that people use. The journeys leave users and orders behind, and give roles, and `release-a-feature` ends with `orders:Reorder` off for everyone. `sign-up` and `reset-password` need a Mailpit that gets that server's emails. All of them together send 16 sign-ups from one address, of the 20 that a server takes in 15 minutes by default, so a second run has to wait.

**Hurl's image is moved by hand**, since Dependabot does not read it. `docker buildx imagetools inspect ghcr.io/orange-opensource/hurl:<release>` prints its digest: put both in `IMAGE`, in [`xtask/src/journeys.rs`](../xtask/src/journeys.rs).

## Fuzzing

The parsers of untrusted text have fuzz targets ([ADR 0062](adr/0062-fuzz-the-parsers-of-untrusted-text.md)): cursors and times in the kernel, and the domains' file names, content types, blob keys, email addresses, subjects, user names, new passwords and policy documents, and what an app sends to be let in: its address, its name, where people are sent back to and the `resource` that it asks for. Each crate's are in a cargo-fuzz project beside it, `shared/kernel/fuzz/` or `modules/<module>/domain/fuzz/`, a workspace of its own. Each target checks what its type promises, and that a value parses back as itself.

ClusterFuzzLite builds them from [`.clusterfuzzlite/`](../.clusterfuzzlite/), with AddressSanitizer, and runs them for five minutes, shared by the targets, on each pull request that can affect a package, and for an hour each night, then prunes the corpus that it keeps as the nightly runs' artifacts ([`fuzz.yml`](../.github/workflows/fuzz.yml)). A pull request runs every target: no run here makes the coverage report that would leave out those that the change cannot reach. Those targets are the pull request's own code, so their job gives them no token ([ADR 0141](adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md)): ClusterFuzzLite reads the job's checkout, and starts from the corpus that the last prune left in a cache, or from the seeds where there is none. The nightly run has a token, to find its artifacts with. Each of its steps runs `STOP_AT_THE_LAST_PAGE` first, which ends ClusterFuzzLite's listing of the repository's artifacts at the last page, so that the listing never spends the hour's API requests that every run of the repository shares ([ADR 0095](adr/0095-end-clusterfuzzlites-listing-of-artifacts-at-the-last-page.md)).

To build and run them as CI does, in Docker, which emulates amd64 on Apple silicon:

```sh
out=$(mktemp -d)
docker build --platform linux/amd64 -t bento-fuzz -f .clusterfuzzlite/Dockerfile .
docker run --rm --platform linux/amd64 --privileged -e FUZZING_LANGUAGE=rust \
  -v "$out":/out bento-fuzz compile                 # every target, into $out
mkdir -p "$out/corpus"
docker run --rm --platform linux/amd64 -v "$out":/out bento-fuzz \
  /out/users_email -max_total_time=60 /out/corpus  # one target, for a minute
```

Or, with rustup's nightly and `cargo install cargo-fuzz`, from the root: copy its `Cargo.lock` into the fuzz project, as CI builds with it, then run the target from its crate:

```sh
cp Cargo.lock modules/users/domain/fuzz/
cd modules/users/domain && cargo +nightly fuzz run users_email -- -max_total_time=60
```

libFuzzer keeps the inputs that reach new code in the first directory it is given: give the corpus first, and seeds after it. A target's dictionary is the `.dict` named after it, in its project, and `build.sh` gives the policy document's target the built-in policies as seeds.

A new target is a file in the project's `fuzz_targets/`, named after its crate and what it parses, such as `users_email.rs`, with its `[[bin]]` in the project's `Cargo.toml`. `build.sh` builds every one it finds, in a `fuzz/` beside a crate of `shared/` or of a module.

A crash leaves its input in `fuzz/artifacts/`, which git ignores, or in the run's artifacts on CI. Treat it as a vulnerability: never put the input or the stack trace anywhere public, such as an issue, a pull request or a commit. On CI, download the input and keep it privately, then delete the run. Follow [SECURITY.md](../SECURITY.md).

## Coverage

The tests run **93% of the lines of the code that ships**: 20,040 of 21,550, on 2026-12-25, at `e664541`. CI does not measure this. This command does. It runs every test of the crates that ship, those that need a service too, but no doc test:

```sh
rustup component add llvm-tools                         # once
cargo install cargo-llvm-cov --version 0.9.4 --locked   # once
docker compose up -d
DATABASE_URL=postgres://bento:bento@localhost:5432/bento \
  cargo llvm-cov --workspace --exclude bento-checks --exclude bento-testing --locked --summary-only -- --include-ignored
```

Its own total is 96%, because it also counts the lines of the tests that are beside the code. The 93% leaves out what `#[cfg(test)]` or the `testing` feature compiles: a script that is not in the repository counted it, from the report that `--lcov` writes.

That a test runs a line does not say that it checks what the line does. The [mutants](#commands) of your change that no test catches say where one is missing.

## Writing tests

- Name tests as sentences about behaviour: `an_order_can_be_cancelled_once`.
- Separate arrange, act and assert with blank lines.
- Pin time with `kernel::FixedClock`.
- A parser of untrusted text, such as a value object's `parse` or a policy document's, also gets property tests, with `proptest` (a dev-dependency), in a `properties` module inside the file's tests, as in `modules/files/domain/src/file.rs`: reading any text never panics, what it accepts keeps each promise that its docs make, and what the code writes or stores reads back the same. Test only what the docs promise. Generate mostly text near the type's own, with any characters among it: `any::<String>()` holds no control characters. Keep the default 256 cases; `PROPTEST_CASES=20000 cargo test -p <crate> properties` searches harder. A failure that a request could reach, such as a panic or a value accepted against a promise, is a vulnerability: report it privately, as [SECURITY.md](../SECURITY.md) says, and keep the failing test and its `proptest-regressions` file out of commits until the fix is out.
- Use the in-memory adapters from the infrastructure crates. For a port without one, write a small fake in the test module (see `KnownCustomers` in `orders-application`).
- Use cases ask a `kernel::testing::FakeAuthorizer` (the kernel's `testing` feature, a dev-dependency): `allow_all()`, `deny_all()`, or `allowing(|actor, request| …)` for a rule of your own. `asked()` returns what the use case asked, so a test can check the action, the resource and the facts. `reads()` returns how often the caller's policies would have been read for that: once for a list ([ADR 0234](adr/0234-read-the-callers-policies-once-for-a-list.md)). `kernel::testing::unreadable_page()` is a page that no list can read, for a test that a list refuses its caller before it reads any. What the built-in policies allow is tested in the access module and end to end.
- Use cases behind a feature get a `kernel::testing::FakeFeatures`: `off()`, the default, `on(&[REORDER])`, or `on_for(user_id, &[REORDER])`, for one user alone. Test both sides. `unreadable()` cannot tell of any feature, as when the database does not answer: a request goes on as if they were off, and work that waits in a queue is tried again. For a use case gated by `require`, off returns `feature.unavailable` before any other work. For a feature that changes only part of a use case, check that `is_on` selects the existing behaviour when off and the new behaviour when on. An end-to-end test turns a feature on for everyone with `app.turn_on("orders:Reorder").await`, and for some users as an admin does, through the API (`PUT /api/v1/features/orders:Reorder`), as `server/tests/api/features.rs` does.
- Use cases that queue jobs get a `kernel::testing::FakeJobs`, which keeps the jobs, those that nobody waits for too, and runs none: check the kind and payload of each in `enqueued()`. It keeps one job of a kind for each key that jobs are [unique by](guides/run-work-in-the-background.md#a-job-unique-by-a-key), and gives a second the first one's id. `FakeJobs::down()` refuses them, as a queue that does not answer would. Test a job's handler on its own, with a `kernel::Job::new(…)`: what it does, that a second run does no harm, and that a payload it cannot read is not an `Internal` error, since only those are tried again.
- A module's [webhook](guides/take-webhooks-from-other-systems.md) has a function that reads what was sent, which a test of the domain calls with a `Delivery::new(…)`. End to end, `kernel::testing::webhook_headers` signs a request as the webhook's sender does, with the program's own time, `app.now()`. That Bento checks each way of signing is tested in the kernel, with the examples that the senders publish.
- A module's `kernel::UserEraser` is tested with the in-memory adapters: it erases all of the user's data and no one else's, and a second run changes nothing. `kernel::testing::FakeUserEraser` stands in for one in the users module's job, `down()` for one that fails. Likewise, `kernel::testing::FakeChangeRecords::new(changes)` stands in for a module's records of changes in the audit module's use case, and `down()` for one that fails. End to end, `server/tests/api/erasure.rs` gives a user data in every module, deletes them, runs the jobs, then moves the clock on and runs the erasure's last pass, and checks that nothing is left, file contents in the blob store included. It also writes for the user between the passes, as requests still running would, and checks that the last pass erases that too.
- Test a port's adapters with one suite, its contract, in `infrastructure/tests/contract.rs`. Write each check once, as an `async fn` that takes the port (`async fn lists_users_newest_first(users: &dyn UserRepository)`), and list it in `kernel::contract_tests!`, which runs every check against every adapter: `in_memory::lists_users_newest_first`, `postgres::lists_users_newest_first`. Both passing is what lets one replace the other. A new adapter, such as one for another database, is one more line in the macro.
- A module whose tables hold [tenants'](architecture.md#tenants) rows lists more checks in a second `kernel::contract_tests!`, in `mod tenants`, for adapters that have tenants. There each check runs as two of them in turn, with `platform::tenants::working_for(acme, …)`, and shows that neither finds, changes or deletes what is the other's. Postgres hides nothing from a superuser, as the login of `docker-compose.yml` is, so `platform::testing::with_tenants(pool, TABLES)` gives a database that is read with a login of its own. Once `.of_tenant(…)` names one, the contract's other checks run there too, in `mod in_a_tenant`. In `infrastructure/tests/postgres.rs`, `platform::testing::tables_are_listed(&pool, "billing", TABLES)` compares the list with the schema. `modules/orders/infrastructure/tests/` has both.
- A list's contract pages it both ways, through items that share a time, and checks that a new item does not move the next page: copy `pages_through_users_both_ways` and `a_new_user_does_not_move_the_next_page` from `modules/users/infrastructure/tests/contract.rs`.
- For API tests, start with `TestApp::in_memory().await`. `TestApp` is in `server/tests/api/support.rs`, where what several tests share goes, and has every helper of [`testing::TestApp`](../testing/src/lib.rs), which the tests of every program use. The other constructors below, `TestApp::with_…`, are this repository's own: a project that needs one writes it in its `support.rs`, with `testing::TestApp::with` and its `Options`.
  - `sign_up(email)` returns a `TestUser` with an id and tokens; `admin(email)` and `user_with_role(email, role)` give them a role first, as `bento grant-role` does. Role and policy changes apply from the next request.
  - `get_as`, `post_as`, `put_as`, `put_json_as`, `delete_as` and `graphql_as` send the user's access token; `get`, `post` and `graphql` are anonymous; `get_as_from` also sets the caller's address; `send` and `send_with` set any header.
  - `refresh(user)` exchanges the refresh token.
  - `emails()` runs the jobs that are due, those that send emails among them, and returns every email sent; `emailed_token(to, "verify-email")` finds the token in the last such link. `refuse_emails(DeliveryError::temporary)`, or `permanent`, or a function that makes a `sender_refused`, has the mail server refuse every email until `accept_emails()`, and `requeue_emails()` queues a job for each overdue email, as the server's `Sweeper` does (`server/tests/api/emails.rs`).
  - `run_jobs()` runs the background jobs that are due, and those they queue, as the server's worker does, and returns how many tries ran, those of emails and of the daily sweep of unused contents left out; `enqueue(job)` queues one as a module would. It first waits for the jobs that requests queued without waiting, as those of emails: a test that claims jobs by itself calls `app.modules().queue.settled()` before.
  - `queue_scheduled_jobs()` queues the job of each [schedule](guides/run-work-in-the-background.md#run-a-job-on-a-schedule) of which a time has come since the last look, or since the app started, as the server does every second, and returns their kinds; `run_jobs()` then runs them. A schedule is off until the test turns its feature on with `turn_on(feature)`, and its times come with `advance`, below (`framework/tests/hooks/schedules.rs`).
  - `advance(by)` moves the app's clock `by` a `kernel::TimeDelta` into the future, so that jobs queued for later are due, `now()` reads it, as a record of a change takes its time from it, and `sweep()` deletes what is past its retention period, as the server's `Sweeper` does, and returns how many rows of each kind it deleted (`server/tests/api/retention.rs`).
  - `modules()` gives the use cases, to do what a request that is still running would; `file_contents()` says how many contents the blob store holds, and `store_content(key, bytes)` stores one that no file record names, as a failed upload leaves it (`server/tests/api/files.rs`).
  - `TestApp::with_provider(&provider)` starts the app with an identity provider keeping the accounts: `identity_infrastructure::testing::FakeProvider` (the crate's `testing` feature), a provider on 127.0.0.1 that publishes its discovery document and keys, signs tokens (`provider.token("ada")`, or `provider.sign(&claims)` for claims of your own), rotates its keys and goes down on request. `TestApp::with_provider_requiring(&provider, claim, value)` lets in only tokens with that claim. `TestUser::with_token(email, token)` sends such a token; `give_role(id, role)` gives its user a role once their first call has made them.
  - Every module is on, and GraphQL, whatever `app.toml` says. `TestApp::without_graphql()` starts the app without GraphQL (`server/tests/api/http.rs`). For a program without a module, build one with `Settings::for_tests().without("files", Off::NeverRan)`, as `server/tests/api/routes.rs` does.
  - GraphiQL and introspection are off, as in a deployment that sets neither `APP_GRAPHIQL` nor `APP_GRAPHQL_INTROSPECTION`: `TestApp::with_graphql(graphiql, introspection)` starts the app with each as given (`server/tests/api/graphiql.rs`).
  - The OpenAPI document is off, as in a deployment that does not set `APP_OPENAPI`: `TestApp::with_openapi()` serves it (`server/tests/api/openapi.rs`).
  - The app lets no other app into an account, as a deployment that does not set `AUTH_CONNECTED_APPS`: `TestApp::with_apps()` names a host, publishes an app's document on it, and turns on `identity:ConnectedApps`, and `TestApp::with_apps_off()` leaves that feature off (`server/tests/api/connected_apps.rs`).
  - The app answers whatever host a request names, as a deployment that does not set `APP_ALLOWED_HOSTS`: `TestApp::with_allowed_hosts(hosts)` answers for `hosts` alone. Each request then has to name one, with `send_with`, since the other helpers name none (`server/tests/api/hosts.rs`).
  - The app keeps no window of read-your-writes, as a deployment without a replica does: `TestApp::with_read_your_writes(windows)` keeps them in `windows`, which a test asks which are open (`server/tests/api/read_your_writes.rs`).
- To test who may do something, test both sides: someone a policy allows succeeds, and someone it does not gets a 403 (or a 404 for another person's data, or a 401 without a token).
- A new REST route or GraphQL field also gets its rows in `ASKS`, in `server/tests/api/refusals.rs`, one for each action that its use case asks for: the action, the resource it asks on, how it refuses, after the `Authorizer`'s methods (`Denied`, `Hidden` or `HiddenUnlessReadable`), and the requests, which name something of someone else's. `world` and `SETUP` make what the rows name. `STATE` lists what an admin reads to see whether anything changed. The check also reads what no admin can, such as whether the owner is still signed in, and `World::with_session` has it ask that of another user. What asks for nothing goes in `ASK_FOR_NOTHING`, and an action that no request asks for in `NO_REQUEST_ASKS`, each with its reason. The tests fail, and say what to add, when an action, a route or a field is in none of them.
- A new list, a `GET` or a field of `Query` that answers an array or a page, also gets its row in `LISTS`, in `server/tests/api/queries.rs`: the route, the field, and the requests that make one row of it. In those, `<n>` stands for another number each time: `list("GET /api/v1/invoices", "invoices").rows(&[("POST /api/v1/invoices", Some(r#"{ "name": "Invoice <n>" }"#))])`. `after` sends what the rows need first, such as the group whose members are listed, or a feature turned on. Where no request makes a row, as for a job that died, `rows_made_by` names a function that does. Give each row what it refers to of its own, such as another customer for each invoice, where your API lets you: a list that asks once for each different customer passes with 20 invoices of one. Then run the test with `UPDATE_SNAPSHOTS=1`, which adds the list's lines to `server/queries.txt`.
- What counts those queries, `testing::queries::every_statement_of`, is for a test of your own too, of any request or other piece of work: it gives every statement that the work has Postgres run, and not those of the tests beside it. Those of the tasks that it spawns count too, until the work is done. It needs a runtime of one thread, as `#[tokio::test]` makes, and refuses any other, where it would miss some. Of a transaction, `COMMIT` counts and `BEGIN` does not, since sqlx logs the one and not the other. What sqlx asks for itself is left out: each connection looks a type up that is new to it, such as an enum of your module's. `testing::TestApp::on_postgres` starts the program with its stores and its jobs in a database, such as a `testing::Database` of the test's own.
- S3 tests run against the S3Mock of `docker-compose.yml`, in its `testing` bucket, each under a prefix of its own. They are `#[ignore]`d like the Postgres tests.
- SQS tests run against the ElasticMQ of `docker-compose.yml`, each check in a queue that it creates. A broker keeps its own clock, so the job queue's contract gives each check a queue and its time: memory and Postgres are told the time, which moves on at once, and the SQS checks wait for real seconds (`Queue::told` and `Queue::live` in `modules/jobs/infrastructure/tests/contract.rs`). A contract that a broker must pass checks what every adapter keeps, and nothing more: no order, and a job may come more than once. They are `#[ignore]`d like the Postgres tests.
- An adapter that calls a service over HTTP is tested against a fake of that service on 127.0.0.1, so it needs no network. The email providers' APIs, SES's included, run against `FakeApi` (`notifications-infrastructure`, `src/api/fake.rs`). It records every request and gives the answer it is told to: `answer(status, body)`, `answer_with_headers(status, headers, body)`, `answer_cut_short(status)`, `answer_part(status, headers, body, rest)`, which sends half the body and then loses the connection (`Rest::Lost`) or holds it open with nothing more (`Rest::Stalled`), or `redirect_to(url)`. An SMTP server is `FakeSmtp` (`src/senders/fake.rs`), which takes every email, or gives a command the reply that it is told to, as `answer("RCPT", "550 5.1.1 No such user")` does. SES's tests give the AWS SDK static credentials, a region and the fake's URL as its endpoint. Check the exact request that each provider expects. Then check what each answer means: sent, tried again, kept until the sender is accepted, or failed at once.
- A send whose answer never ends returns at its deadline, and until the start of the answer comes, the sender can only say that the provider could not be reached. So a test of such an answer gives the start seconds to come, not a fraction of one: machines that run CI have stood still for longer, and such a test then failed at random (#383). `an_answer_whose_body_never_ends_still_says_what_happened`, in `api.rs` and in `ses.rs`, builds its senders first, then gives every case one deadline 4 seconds away, under the AWS SDK's own wait for a stalled body, 5 seconds, and runs the cases side by side.
- RabbitMQ tests run against the RabbitMQ of `docker-compose.yml`, each check in a quorum queue of its own. A quorum queue is kept on disk, so each is deleted when its check ends, even one that failed (`Scratch`, in `modules/jobs/infrastructure/tests/support/mod.rs`). They wait for real seconds, as the SQS checks do, and are `#[ignore]`d like the Postgres tests.
- The cache contract, `shared/platform/tests/cache.rs`, runs against `MemoryCache` and against the Valkey of `docker-compose.yml` on localhost:6379 (ignored by default), with keys of its own that expire within a minute. So do the contracts of the list of revoked tokens and of the limits on attempts, in `modules/identity/infrastructure/tests/contract.rs`, which run against Postgres too. What only Postgres can show of those two, such as a crash or a restart, which a test cannot cause on a server that others use, is in `unlogged_tables.rs` beside it.
- A test of what follows from a cache server's answers, be it a fake or that Valkey, connects with `platform::cache::patient_redis_connection` (the crate's `testing` feature), which gives a command 10 seconds in place of half a second: machines that run CI have held answers up for longer than that, and such tests then failed at random. A test of the half second itself connects as the server does, on a clock that it stops where it can (`#[tokio::test(start_paused = true)]`).
- A Postgres adapter in a contract gets a reader that refuses to write: `PgOrderRepository::new(with_read_only_reader(pool))`, from `platform::testing`. A write sent to the reader fails the check, and a list read from it shows that it only reads.
- An adapter that encrypts a column gets its keys from `platform::testing::module_keys`, and a test asks `is_readable_in` whether the value can be read in the table ([how](guides/encrypt-sensitive-data.md#3-encrypt-a-column-of-your-module)).
- What a command does behind a connection pooler is tested against `platform::testing::pooler`, a small one that lends its connections as the test tells it to. It answers only the statements with which a start finds out how a pooler lends, and at which isolation level transactions run ([ADR 0125](adr/0125-refuse-to-start-where-requests-could-run-each-others-statements.md), [ADR 0130](adr/0130-refuse-to-start-where-postgres-runs-transactions-at-another-isolation-level.md)). CI runs no PgBouncer.
- An adapter that needs a directory can make it in its constructor: `local() => LocalBlobStore::new(tempfile::tempdir().expect("…").path())`. The macro keeps the temporaries of a constructor until the check returns, and the directory is then removed.
- A test that needs a directory it cannot write makes a new one of its own with `tempfile`, never at a path that something else could hold, and gives it mode 555, as `server/tests/commands.rs` does. Root writes whatever the mode says, so such a test returns without checking when it runs as root. CI runs as an ordinary user.
- A test that runs the binary against Postgres gives it a database of its own, made from `DATABASE_URL`'s server and dropped when the test ends (`server/tests/support/database.rs`), so that the migrations and built-in policies it installs never reach a database that someone uses. It takes the port for the binary to listen on from `free_port`, in `server/tests/support/http.rs`. A port that the system picked, as it does for port 0, may be another test's by the time the binary listens on it.
- Postgres tests use `#[sqlx::test(migrator = "<crate>::MIGRATOR")]`, which gives each test a fresh database with the module's migrations, and `#[ignore = "needs DATABASE_URL; run with --include-ignored"]` so the default run needs no database.
- A test that needs a service is ignored with a reason that starts as its integration's does, such as `needs RabbitMQ`, and sits in a module named after the integration, which is how a pull request selects it ([integrations](#what-ci-runs)). A port's contract makes that module for each adapter (`postgres::…`); a file of tests of its own wraps them in one, `mod rabbitmq { use super::*; … }`. No module of its path may end with another integration's name, such as `legacy_rabbitmq`, since a filter matches anywhere in a path. A test of xtask reads each ignored test from the syntax of its test binary's files, following each `mod` to its file, a `#[path]` included, and checks that its reason is that of the integration its module names; CI's tests job checks each name, binary by binary, with `cargo xtask integrations --check`, which reads each binary's files as rustc compiles them for it, so that a module that a `cfg` leaves out vouches for no test.
- Telemetry is tested against in-memory exporters: `opentelemetry_sdk`'s `testing` feature for spans, log records and metrics, and Sentry's `test` feature, whose `sentry::test::with_captured_events` keeps the events. Install the subscriber for one test only, with `set_default`, as `shared/platform/src/telemetry.rs` and `framework/src/observability.rs` do. Keep one that holds a logger provider until the process ends, as `with_rust_log` in the first of them does: dropped while another test makes its own, it can hang them all (#330). `server/tests/telemetry_names.rs` is the one test of its process, and installs its own for all of it. The binary's export is tested against a fake collector on 127.0.0.1.
- `unwrap()`, indexing and `panic!` are fine in tests (see `clippy.toml`). A test crate's helpers, outside `#[test]`, may index, slice and panic under the `#![allow]` at its root ([ADR 0063](adr/0063-refuse-indexing-slicing-and-panic-outside-tests.md)). Prefer `expect("what was expected")` in helpers, where the message helps.
