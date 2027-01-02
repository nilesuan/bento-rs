# 0045. Check each push without services, a pull request with the services its change touches, and `main` with everything

- Status: accepted
- Date: 2026-12-07
- Amended by [0057](0057-keep-the-signing-key-to-version-tags.md): a release runs only on a version tag, so a branch can no longer try one
- Amended by [0141](0141-let-no-pull-request-choose-its-checks-or-get-a-token.md): CI checks everything, every integration included, when a change touches what `xtask` is built from, and a pull request into another branch than `main` runs none of the second tier
- Amended by [0156](0156-let-install-action-fall-back-to-nothing.md): cargo-machete is installed with `fallback: none`, so that the action installs nothing whose hash its manifest does not hold, and `cargo xtask architecture` checks every step that runs it
- Amended by [0160](0160-run-the-tests-that-a-listed-file-holds.md): a file that an integration lists also calls, in its own package, for the tests of each integration whose tests it holds, as `platform`'s resources hold Postgres's and Redis's
- Amended by [0210](0210-report-the-checks-of-a-push-on-a-forks-pull-request.md): a pull request from a fork gets the checks of a push too, from `fork.yml`, with a token that can only read and no secret, so nobody pushes its commits here to run them
- Amended by [0237](0237-walk-through-the-whole-api-with-hurl.md): a pull request that can change the server, and each push to `main`, also walk through the API of the real program, with every service behind it
- Amended by [0240](0240-go-through-each-upgrade-in-a-test.md): a seventh integration, `upgrade`, whose tests start the last release beside this version, and run for a change to what two releases share

## Context

Since [0022](0022-check-what-a-change-affects.md), a pull request checks only the packages its change can affect. Each job ran on every change that affected a package:
- the tests ran with all five services started, Postgres, S3Mock, ElasticMQ, RabbitMQ and Valkey, and the ignored tests included;
- the minimum Rust version was checked;
- the image was built and scanned whenever `server` was built from changed code, as it is from any module's code.

A push to a branch checked nothing until it had a pull request. On `main`, run 47630629181 (commit `43f813c`) took:

| Job | Time |
| --- | --- |
| What changed | 16 s |
| Format and lint | 49 s |
| Migrations | 10 s |
| Minimum Rust version | 35 s |
| Test, with the five services | 2 min 33 s |
| Docker image | 7 min 17 s |

The maintainer asked for three tiers:
- cheap checks on each commit: the unit tests, the code smells, anything that costs little;
- the second layer of the test pyramid, the integration tests, on a pull request;
- the whole pyramid when a change merges into `main`.

On a pull request, only the integrations the change touches should run. A change that adds a MySQL adapter starts MySQL and runs its tests, and a change to the Redis adapter runs Redis's. Every integration runs only on `main`.

The maintainer also chose what a pull request does with the rest:
- **The minimum Rust version** is checked when the dependencies or the toolchain change, and **the image** when those or the image's recipe change. Every push to `main` checks both.
- **The binary's own tests,** which start `bento` against Postgres, are one more integration, run when the binary's own code changes.
- **Three new checks run on each push:** unused dependencies, the workflows, and the docs with warnings as errors.

Alternatives:
- **Keep one workflow, and choose its jobs by event.** A job of the same name would then run on the push and on the pull request, as two checks with one name on the same commit. A skipped one counts as passed, and branch protection could take it for the other. Three workflows with distinct job names avoid that.
- **Service containers**, as before. They copy `docker-compose.yml`'s images, settings and ports into the workflow, as `ci.yml` did, a second copy to keep in step, and a job starts every service it declares. `docker compose` starts the services it is given, from the file developers use.
- **Select the tests by test target**, such as `--test rabbitmq`. Each port's contract runs every adapter in one target, so a target can hold Postgres's tests and RabbitMQ's.
- **Select by path filters in the workflow.** As in 0022, they copy by hand what the code already says.
- **Keep running every integration on each pull request.** It is the simplest choice, but each pull request then waits for five services and every adapter's suite.

## Decision

**Three workflows**, each with job names of its own:

| Workflow | When | Runs |
| --- | --- | --- |
| [`commit.yml`](../../.github/workflows/commit.yml) | Each push to a branch other than `main` | What changed; format and lint; the tests without services; the migrations; unused dependencies (cargo-machete); the workflows (actionlint, which runs shellcheck on each `run:` script); the docs, private items included, with warnings as errors |
| [`pull-request.yml`](../../.github/workflows/pull-request.yml) | Each pull request | What the pull request changes; the integration tests it calls for; the minimum Rust version, when the dependencies or the toolchain change; the Docker image, when those or the image's recipe change |
| [`ci.yml`](../../.github/workflows/ci.yml) | Each push to `main`, and Run workflow on any branch | Both of the others, called with `all`: every package, every service, every ignored test, the image and the minimum Rust version, whatever changed |

**Each push checks the branch's whole change.** `commit.yml` compares the branch with where it left `main`, so the checks on a pull request's last commit cover everything it changes. On a pull request, the checks are those of the push of its last commit.

**An integration is a service that tests need**, listed in [`xtask/src/integrations.rs`](../../xtask/src/integrations.rs):
- its services of `docker-compose.yml`;
- how the `#[ignore]` reason of each of its tests starts;
- the files that hold its code: its adapters, which are named after it, such as `src/rabbitmq.rs`, and its migrations or settings. A file that two integrations use, such as the jobs module's `message.rs`, which SQS and RabbitMQ share, is listed by both.

There are six: `postgres`, `s3`, `sqs`, `rabbitmq`, `redis`, and `binary`, the binary's own tests.

**A test that needs a service names its integration.** It is ignored with the integration's reason, and the integration's name is a segment of its path: a contract's `postgres::…`, or a module named after it in a file of its own. libtest matches a filter anywhere in a test's path, so no module of the path may end with another integration's name, as `legacy_rabbitmq` would. Then `cargo test -- --ignored rabbitmq::` selects exactly RabbitMQ's tests. Two checks keep that true:
- a test of xtask reads each ignored test from the syntax of its test binary's files, in any build: from the one its modules start from down the file of each `mod`, as rustc finds it, a `#[path]` included, so that a comment or a string that shows the attribute is none and each test has the path that its declaration gives it, and checks that it gives the reason of the integration that its path names;
- `cargo xtask integrations --check`, in the tests job, builds the tests with `cargo test --no-run` and reads what each test binary lists for `--list --ignored`: each test has exactly one integration's name in its path, no other integration's filter matches it, and xtask reads its `#[ignore]` in that binary's files, as rustc compiles them for it: with the options that cargo gives the target, what its configuration's rustflags set included, and those that the binary's build sets, its features and `test` among them. A module that a `cfg` leaves out then declares no test, and a `cfg_attr` gives what it gives there.

**`cargo xtask affected` chooses the integration tests a change calls for.** It decides from each changed file:
- **A file that an integration lists** calls for the tests of the integrations that list it, and no other's. The RabbitMQ adapter calls for RabbitMQ's, and a migration for Postgres's.
- **A file of a crate's tests** calls for the integrations whose reasons it holds, as a contract holds those of each of its adapters, and one that holds none, such as a module of helpers, for each of its crate's that follows code, and for those of each test binary that declares it, so that a helper of the binary's tests runs them wherever it is. Code that holds a test, in a `#[cfg(test)]` module, calls for that test's integration and for what the next rule gives, since other tests are built from it too.
- **Any other code** calls for every integration whose tests are built from it, except the binary's, which runs for its own files alone: `server`'s code, but its bridges, `server/tests/support/`, and the configuration, resources and telemetry of `platform`. A change to the users domain runs the users module's Postgres tests. A change to `kernel` runs every adapter's.
- **`docker-compose.yml`, `docker/` and the contract macro** call for every ignored test, in every package. A file of `docker/` that an integration lists, such as ElasticMQ's settings, calls for that integration's tests alone.
- **Every build's files**, such as `Cargo.lock`, call for everything, as in 0022.

The tests run in the packages that the change reaches and that hold them, with only the services their integrations need, and each package runs those of the integrations that the change calls for there. One `cargo test` with every filter does that, unless a package holds tests of an integration that the change calls for only elsewhere. Then each set of integrations gets a run of its own, with the packages that call for it: a change to the RabbitMQ adapter and to a users migration runs `rabbitmq::` in `jobs-infrastructure` and `postgres::` in `users-infrastructure`, and not the Postgres tests of `jobs-infrastructure`. A file that no integration lists falls under the rule for other code, which runs more tests, never fewer. A file listed under too few integrations runs too few, so a file is listed under each integration whose tests it can change.

**The image and the minimum Rust version, on a pull request,** are checked when the change affects everything, which a change to `Cargo.lock`, the root manifest or the toolchain does. They are also checked when a crate's own `Cargo.toml` changes, since it names that crate's dependencies. The image is also built when the Dockerfile or `.dockerignore` changes. This replaces 0022's rule, which built the image for any change to the code `server` is built from.

**Branch protection requires** every job of `commit.yml` and of `pull-request.yml`, the "What changed" of each included: a skipped job counts as passed, so a failure there must block.

**A release publishes only a commit that `ci.yml` checked whole.** Before it builds anything, [`release.yml`](../../.github/workflows/release.yml) looks for the run of `ci.yml` that passed on the commit's push to `main`, and waits for one that is still going: a run started by hand has no push to compare the migrations with. A version tag's commit must also be on `main`. Run workflow on another branch, to try a release, takes any run of `ci.yml` on its commit: Run workflow on `ci.yml` there first.

**The docs are built with `--document-private-items`.** They are for those who work on the code, so the workspace allows `rustdoc::private_intra_doc_links`: a link to a private item leads somewhere in those docs.

## Consequences

- **What a pull request runs, by change:**

  | A change to | Runs, besides the checks of each push |
  | --- | --- |
  | The docs | Nothing |
  | A use case | Nothing: no integration test is built from it |
  | A module's domain | That module's adapter tests, against their services |
  | The RabbitMQ adapter | RabbitMQ's 19 tests, in `jobs-infrastructure`, with RabbitMQ alone |
  | `server`'s code, but its bridges | The binary's 10 tests, with Postgres |
  | `kernel`'s code | Every adapter's tests, with the five services |
  | `Cargo.lock`, the toolchain or a workflow | Everything, the image included |

- **`main` is where everything runs,** and the only place where some things run. A pull request does not run:
  - the binary's tests, for a change to a module;
  - the image and the minimum Rust version, for a change to code alone, such as code that needs a newer Rust;
  - a test whose file and integration it leaves alone, which its change can still break in a way no rule follows, such as a file the code reads at run time.

  These fail on `main`, after the merge, and are fixed there or reverted. Run workflow runs `ci.yml` on a branch before it merges. A release waits for the run of its commit's push to `main`, which the release workflow checks before it builds anything ([procedure](../product/build-and-deployment.md#deployment-procedure)).
- **A pull request from a fork runs only `pull-request.yml`.** No push to this repository runs `commit.yml` for it, so branch protection waits. Pushing its commits to a branch of this repository runs those checks on the same commits. It also runs the workflows as those commits define them, with this repository's token and secrets: the permissions that the workflows here declare do not bind one that the commits replace. So a maintainer pushes them only after reading the change, its workflows first.
- **The checks of each push run on the branch, not on its merge.** The one workflow ran them on a pull request's merge into `main`, as `pull-request.yml` still runs its own. Branch protection does not require a branch to be up to date with `main` before it merges, so a branch that `main` has moved past can pass them and break `main` in a way that git does not flag, such as a call to a function that `main` renamed. That fails on `main`, after the merge. A migration is the case that `main`'s lint of every migration would not see: a branch that changes a migration of the pull request below it, which merged after the branch's checks ran. So a push to `main` also compares its migrations with `main` before the push, and fails on that edit, and a release counts only that push's run, not one started by hand, which has no push to compare with. A release also compares its migrations with those of every earlier release, and refuses one that changed. Requiring branches to be up to date closes the gap, since each branch is then pushed again with `main` in it, at the cost of updating every open branch after each merge. That is the maintainer's choice. It stays off, as before: branch protection was set to the eleven checks on 2026-12-07 with `strict: false`.
- **Required checks change names.** "Test (with Postgres, S3, SQS, RabbitMQ and Redis)" is gone, and "Tests without services", "Integration tests", "What the pull request changes", "Unused dependencies", "Workflow lint" and "Doc warnings" are new. Branch protection must name them before a pull request can merge with the new workflows.
- **CI starts the services that developers start.** `docker compose` reads `docker-compose.yml`, so its images, ports and settings are those of CI. Each service has a health check, which `docker compose up --wait` waits for, and a test of xtask checks that each service an integration needs has one.
- **A new integration has four steps.** Add its service to `docker-compose.yml`, with a health check, add it to `xtask/src/integrations.rs`, name its adapter's file after it, and put its tests in a module named after it, ignored with its reason.
- **The new checks are tools to keep up to date.**
  - cargo-machete 0.10.1 is installed by `taiki-e/install-action`, which checks the release's hash.
  - actionlint 1.7.12 runs from its image, pinned by digest ([0030](0030-pin-scan-and-sign-the-image.md)).
  - Raising either is a change to `commit.yml`.
  - actionlint 1.7.12 does not know `queue`, a key of `concurrency` since 2026-05-07, which the Claude Code review workflow uses. `.github/actionlint.yaml` ignores that one finding, in that one file.
- **A push to a pull request runs two workflows**, one for the push and one for the pull request. Each does part of what the one workflow did, and only the integration job starts services.
