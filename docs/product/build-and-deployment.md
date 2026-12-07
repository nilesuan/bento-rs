# Build and deployment guide

| Field | Value |
|---|---|
| Document ID | DOC-15 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-06 |
| Review trigger | When the toolchain, the lockfile, the Dockerfile, the CI workflow, the binary's commands, configuration, migrations or recovery steps change, and when a project records its own hosting |
| Related work | [Configuration](../architecture.md#configuration), [runbook](runbook.md), [test report](test-report.md), [known issues](known-issues.md) |

This guide describes the code at `c615b15`. A project made from the template takes it over, and `cargo xtask rename <name>` renames `bento` below.

## Delivery model

- **Source.** One Cargo workspace of 38 crates, with `Cargo.lock` committed. Release 0.1.0 is pull requests #1 to #14, then this documentation, #16, then #17, which checks only what a change can affect, merged onto `main` with the rest of the stack, from the top down ([delivery plan](delivery-plan.md)).
- **Toolchain.** The latest stable Rust ([`rust-toolchain.toml`](../../rust-toolchain.toml)), edition 2024, and a floor of 1.94.1, which the AWS SDK crates set ([`Cargo.toml`](../../Cargo.toml), [ADR 0023](../adr/0023-minimum-rust-1-94-1.md)). CI checks both, the floor exactly.
- **Artifacts.** The binary `bento`, from the `server` package, and the image from the [`Dockerfile`](../../Dockerfile). Since #28, a version tag publishes the image to the GitHub Container Registry, signed, with an SBOM and provenance ([`release.yml`](../../.github/workflows/release.yml), [ADR 0030](../adr/0030-pin-scan-and-sign-the-image.md)). Nothing has been tagged yet. There is no deployment manifest or infrastructure code: [run the image](../guides/run-the-image.md) has examples for Docker and Kubernetes.
- **Environments.** None: [`docker-compose.yml`](../../docker-compose.yml) is for development. Each project decides, and records here, its hosting and TLS (the image serves plain HTTP on port 8080), registry, environments, probes, backups ([NFR-15](nonfunctional-requirements.md)) and secret store.

## Build and verification

The local commands are in the [README](../../README.md) and [testing](../testing.md). Since #52, CI checks in three tiers, a workflow each ([ADR 0045](../adr/0045-test-in-tiers.md), [testing](../testing.md#what-ci-runs)): [`commit.yml`](../../.github/workflows/commit.yml) on each push to a branch other than `main`, [`pull-request.yml`](../../.github/workflows/pull-request.yml) on each pull request, and [`ci.yml`](../../.github/workflows/ci.yml), which calls both on everything, on each push to `main` and on demand (Run workflow).

**Branches and pull requests.** A push checks the packages its branch can affect since it left `main`, without services. A pull request adds the integration tests its change calls for, with only their services, and checks the minimum Rust version only when the dependencies or the toolchain change, and the image when those or the image's recipe change. From #17 until #52, one workflow ran every job on a pull request, for the packages its change could affect, with every service ([ADR 0022](../adr/0022-check-what-a-change-affects.md)). Before #17, every run checked everything, and the four jobs passed on `c615b15` ([test report](test-report.md), T-01 to T-04).

**Jobs.** `$PACKAGES` is `--workspace` when the run checks everything, or `-p` for each affected package. From `ci.yml`, each job runs, on everything:

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:a6cfaac0ea682c3cca0489916edd0caa989dcc8de565a6622773f3ff08faa50d -->

| Workflow | CI job | Runs when | Command | Gate |
|---|---|---|---|---|
| Commit | What changed | Always | `cargo xtask affected --base origin/main`, or `--all` from `ci.yml` | Sets `$PACKAGES` |
| Commit | Format and lint | A package is affected | `cargo fmt --all --check`, then `cargo clippy $PACKAGES --all-targets --locked -- -D warnings` | No format change and no warning |
| Commit | Tests without services | A package is affected | `cargo test $PACKAGES --locked`, then `cargo xtask integrations --check $PACKAGES --locked` | Every test of the selected packages that needs no service passes, and each ignored test is in a module named after its integration and ignored for its reason |
| Commit | Migrations | A package is affected | `cargo xtask migrations --base origin/main`; from `ci.yml`, `--all`, and on a push to `main` `--base` the commit before the push | No merged migration changes, and each new one follows the [rules](../guides/change-the-database-schema.md) |
| Commit | Unused dependencies | A package is affected | `cargo-machete` 0.10.1, installed by `taiki-e/install-action`, which checks the release's hash | No crate declares a dependency that its code does not use |
| Commit | Workflow lint | Always | actionlint 1.7.12, from its image pinned by digest, with shellcheck | No finding, but the one [`.github/actionlint.yaml`](../../.github/actionlint.yaml) ignores, with its reason |
| Commit | Doc warnings | A package is affected | `cargo doc $PACKAGES --no-deps --document-private-items --locked`, with `RUSTDOCFLAGS=-D warnings` | No warning in the docs, private items included |
| Pull request | What the pull request changes | Always | `cargo xtask affected --base HEAD^1`, or `--all` from `ci.yml` | Sets the integrations, their services and the runs of their tests, and whether the image and the minimum Rust version are affected |
| Pull request | Integration tests | An integration is called for | `docker compose up --detach --wait` with their services, which waits for each health check, then, for each run, `cargo test <its packages> --locked -- --ignored <its integrations>`, such as `rabbitmq::` | In each package the change reaches, every test of the integrations it calls for there passes. From `ci.yml`, every ignored test, with every service |
| Pull request | Minimum Rust version | The dependencies or the toolchain change | `cargo +$MSRV check $PACKAGES --all-targets --locked`, where `MSRV` is the `rust-version` of `Cargo.toml` | It builds on the floor |
| Pull request | Docker image | The dependencies, the toolchain, the Dockerfile or `.dockerignore` change | `docker/build-push-action`, loading the image; the binary started once with an unknown command (since #33); then Grype through `anchore/scan-action` | The image builds, the binary finds every library it links, and the image has no high or critical vulnerability with a fix, in Debian's packages or the binary's crates. Nothing serves from it or pushes it |

- With `--locked`, CI fails if `Cargo.lock` would change. Since #28, the base images and the Dockerfile's frontend are pinned by digest, and the actions by commit, except dtolnay/rust-toolchain, which has no versions. Dependabot proposes updates. The Rust toolchain of CI's checks still floats.
- Every job's token can only read. The image scan checks the crates compiled into the binary, not the others, and neither licences nor vulnerabilities below high ([RISK-05](risks.md)). A release adds the SBOM and the signature.
- From 2026-12-05, branch protection on `main` required the six jobs of the one workflow, What changed among them, since a skipped job counts as passed ([RISK-09](risks.md)). Since 2026-12-07, it requires the eleven jobs of `commit.yml` and `pull-request.yml` instead, both What changed jobs among them. It asks for no approval, and an admin can pass it only deliberately, with `gh pr merge --admin`.
- The release's evidence comes from a run that checks everything: push CI on `main`. Run workflow can qualify a branch trial for a commit outside `main`.
- A pull request from a fork runs only `pull-request.yml`: no push to this repository runs `commit.yml` for it, so branch protection waits until its commits are pushed to a branch here. That push runs the workflows as those commits define them, with this repository's token and secrets, so the maintainer reads the change, its workflows first, before pushing it.
- The checks of each push run on the branch, not on its merge into `main`, and branch protection does not require a branch to be up to date before it merges (`strict: false`, read on 2026-12-07). A clash with what `main` gained since the branch left it, which git does not flag, fails on `main` after the merge ([ADR 0045](../adr/0045-test-in-tiers.md#consequences)).

<!-- /coderabbit-ai-generated:v1 -->

**The image** has two Debian 13 stages (since #18; Debian 12 until [KI-01](known-issues.md) was fixed). The build stage, on `rust:1-slim-trixie` pinned by digest, runs `cargo auditable build --release --locked --package server`, which writes the list of the binary's crates into it, for scanners and the SBOM. The run stage, on `gcr.io/distroless/base-nossl-debian13:nonroot` since #33 (`cc-debian13` before), has no shell and no OpenSSL, runs as user 65532, and holds the binary, the build stage's libgcc, and an empty `/data/files` ([ADR 0035](../adr/0035-image-without-openssl.md)). The image sets `APP_HOST=0.0.0.0`, `APP_PORT=8080`, `APP_SHUTDOWN_DELAY_SECS=5`, `LOG_FORMAT=json` and `FILES_LOCAL_DIR=/data/files`. Its build takes the build argument `GIT_COMMIT`, which CI and the release workflow set to the commit they build, and which the binary reports as its commit ([ADR 0044](../adr/0044-drain-probe-workers-and-name-the-commit.md)). Its entrypoint is the binary, in exec form, with no arguments: it serves by default, and receives SIGTERM as PID 1. It holds no `.env` and no secret, and declares no `HEALTHCHECK`. Its size is Not measured.

## Deployment procedure

| Command ([`main.rs`](../../server/src/main.rs)) | Container ([C4](c4.md)) | What it does |
|---|---|---|
| `bento`, or `bento serve` | C-SERVE | Serves the API and the probes, and runs the workers unless `APP_RUN_WORKERS=false` |
| `bento work` | C-WORK | Runs the background workers: jobs, email, and the sweep of old rows. With `APP_HEALTH_PORT`, answers the probes on that port, and nothing else |
| `bento migrate` | C-CLI | Applies pending migrations |
| `bento grant-role <email> <role>` | C-CLI | Gives a user a role: how the first admin is made |
| `bento attach-policy` or `detach-policy <role> <policy>` | C-CLI | Repairs a lockout |

Every command checks the configuration, connects to every database, and migrates while `DATABASE_RUN_MIGRATIONS=true`, the default. Every command but `migrate` then installs its own version's built-in roles and policies, and records each change it makes as the system's, as `grant-role`, `attach-policy` and `detach-policy` record theirs ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). `serve` connects to RabbitMQ and the identity provider when they are configured, and `work` to RabbitMQ; the commands that change access connect to neither, so that they run while either is down. So run one-off commands with the service's image.

To scale the workers apart, set `APP_RUN_WORKERS=false` on C-SERVE, and run C-WORK with the same image and configuration and the command `work` ([guide](../guides/run-work-in-the-background.md#running-the-workers)). With no worker anywhere, no job runs and no email is sent, silently.

**Stopping.** On SIGTERM the process logs "shutting down", and its workers claim nothing more. C-SERVE then answers `/health/ready` with 503 for `APP_SHUTDOWN_DELAY_SECS` (5 in the image, 0 by default) while it serves every request, logging "readiness answers 503; serving until the delay ends"; then it stops accepting connections and lets requests finish within `APP_REQUEST_TIMEOUT_SECS`. C-WORK answers readiness with 503 from the signal on. The job worker finishes its tries, each within its kind's timeout. The notification worker sends the email in hand, within 30 seconds of the signal over SMTP and 15 through an API, then gives the rest of its batch back to the outbox, due at once, within 5 seconds, logging "told to stop: the rest of the batch is given back, due at once"; what it has not given back by then is due once its lease ends. The process logs "stopped", sends its telemetry, allowing each signal up to 5 seconds and Sentry 2, and exits 0 ([ADR 0044](../adr/0044-drain-probe-workers-and-name-the-commit.md)). The grace period should cover the longest of these waits, plus 20 seconds for the telemetry and the outbox's writes, which take milliseconds while the database answers: the delay plus `APP_REQUEST_TIMEOUT_SECS` for C-SERVE; and for the workers, in C-WORK and in C-SERVE while it runs them, as it does by default, 35 seconds for the email in hand (20 through an API) and the longest job's timeout. With the defaults that is 80 for both, or 55 for C-SERVE with `APP_RUN_WORKERS=false` ([run the image](../guides/run-the-image.md#3-run-it-in-kubernetes)). Not measured. The five-second limit applies only to giving the rest of the batch back. A claim in flight at the signal, and saving the outcome of the email in hand, wait for the database or the queue to answer, and can outlast the grace period while it is slow. A process killed early loses no queued work: its jobs and emails are claimed again when their leases end, after 2 minutes for a job with the default timeout and 5 for an email, which may then be sent twice.

**Procedure**, for Docker. NOT RUN: nothing is deployed, though CI covers part of steps 5 and 6. The [runbook](runbook.md) adds checks.

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:c4446896e4c63c6f47128b85eff4cd8f1ebc0b242dcd486daed24be122f2f2ec -->

| Step | Action | Expected | Stop if |
|---|---|---|---|
| 1. Qualify | On a commit of `main` whose run of `ci.yml`, which checks everything, passed: `gh run list --workflow ci.yml --commit <new> --branch main --event push --json conclusion --jq '.[].conclusion'`. A pull request leaves the image, the minimum Rust version and some tests to that run, and the release workflow checks for it too ([ADR 0045](../adr/0045-test-in-tiers.md#consequences)). Read the changelog, and run `git diff --name-status <deployed>..<new> -- 'modules/*/infrastructure/migrations/*'` | `success`, and only `A` lines | No run yet, or one that did not succeed: wait for it, or fix `main`. An `M` or `D` line, or a migration that the running release cannot work with |
| 2. Build | Tag the commit `vX.Y.Z` and push the tag: [`release.yml`](../../.github/workflows/release.yml) checks that the commit is on `main`, that no migration of an earlier release changed, and that push CI from `ci.yml` passed on it, waiting for the push run if it is still going, then builds the image, starts its binary once, scans, publishes and signs it. A project that publishes without the workflow does each of its steps: `docker build --build-arg GIT_COMMIT="$(git rev-parse HEAD)" -t <image> .`, `docker run --rm <image> no-such-command`, which must fail with the binary's own "unknown command" error, `grype <image> --only-fixed --fail-on high`, push it, then `cosign sign --key cosign.key <image>@<digest>` on the pushed digest | A signed digest ([run the image](../guides/run-the-image.md#1-check-the-image)); record it | The commit is not on `main`, a migration of an earlier release changed, or no push run of `ci.yml` passed on it; the binary does not start, the scan fails, or the signature does not verify |
| 3. Configure | Set the [configuration](#configuration-and-data-changes) | | |
| 4. Back up | Take a backup, or note a restore point, of every database the migrations change: `DATABASE_URL`'s, and each module's own (`<MODULE>_DATABASE_URL`) | | Migrations, and a database with no restore point |
| 5. Migrate | `docker run --rm --env-file <env file> <image> migrate` | "migrations applied", and exit status 0 | Exit status 1: the error names the module |
| 6. Roll out C-SERVE | With `DATABASE_RUN_MIGRATIONS=false` | "listening", and 200 from `/health/ready` | An instance exits or stays unready: keep the old ones |
| 7. Roll out C-WORK | Where `APP_RUN_WORKERS=false`, with the command `work`, and `APP_HEALTH_PORT` | "running background jobs", and 200 from `/health/ready` on `APP_HEALTH_PORT` | One exits or stays unready |
| 8. First admin | Once: `docker run --rm --env-file <env file> <image> grant-role admin@example.com admin` | "admin@example.com has the admin role, from their next request." | "no user has the email" (RB-02) |
| 9. Verify | RB-03 | No new errors, dead jobs or failed emails | Roll back or fix forward |

**A tag that the workflow refuses** publishes nothing. Run the workflow again once push CI from `ci.yml` has passed on the commit: `gh run rerun <run id>`. To give the tag up instead, delete it, `git push origin --delete vX.Y.Z`: while it exists, the line's tag, `X.Y`, stays where it is when a lower patch of the line publishes, since it moves only to the newest tag of the line, published or not. If one did, point `X.Y` at the newest patch of the line that published, unless it names that one already, and while no release of the line is queued or running (`gh run list --workflow release.yml`): `docker buildx imagetools inspect <image>:X.Y` prints the digest it names, and `docker buildx imagetools create --tag <image>:X.Y <image>:<that version>` moves it. That digest is the one already signed.

<!-- /coderabbit-ai-generated:v1 -->

Where processes migrate at start, leave out step 5, and roll out step 6 with `DATABASE_RUN_MIGRATIONS=true` instead: the first instance migrates, and the others wait for its lock. RB-01 checks the versions afterwards.

## Configuration and data changes

Configuration comes from environment variables, which [`platform::config`](../../shared/platform/src/config.rs) reads once, at start, so a change needs a restart. The [configuration table](../architecture.md#configuration) lists every variable and its default. A `.env` file never overrides the environment, and the image holds none. An invalid value stops the start, and the error names the variable. It repeats the value too, unless the value may hold a secret.

The defaults suit development. A deployment sets `DATABASE_URL`, and `<MODULE>_DATABASE_URL` for each module with a database of its own: that is all `bento migrate` needs, and a module without its own URL migrates on the central database; `AUTH_JWT_SECRET`, of 32 bytes or more, the same on every instance and different in each environment (the server refuses the published example), or an identity provider; `APP_WEB_URL`, for the links in emails; the mail, files and jobs settings, with a `MAIL_TRANSPORT` other than `log` ([KI-12](known-issues.md); [email](../guides/send-email.md), [jobs](../guides/run-work-in-the-background.md#choosing-the-queue)); `DATABASE_RUN_MIGRATIONS` and `APP_RUN_WORKERS`; `APP_CLIENT_IP_HEADER` behind a proxy, without which every caller shares the proxy's limits on attempts (`AUTH_LIMIT_*`, [ADR 0038](../adr/0038-limit-attempts.md)); and telemetry ([guide](../guides/observability.md)). With `FILES_STORAGE=local`, every instance mounts one volume on `/data/files`. With more than one instance, `CACHE_URL` or `IDENTITY_CACHE_URL` names a server that every instance shares, set to `maxmemory-policy noeviction`, so that a sign-out reaches them all ([KI-20](known-issues.md)), and the limits on attempts count across them. A restart loses no sign-out, whether of an instance that keeps the list in memory or of a Redis without persistence: the list refuses every token issued before it began, and clients refresh once. After a restore of that Redis from a backup, or a failover to a replica that may have lagged, delete `identity:revoked:began` on it to do the same ([RB-07](runbook.md#rb-07-a-dependency-is-down), [ADR 0026](../adr/0026-revoke-access-tokens.md)). `AUTH_ACCESS_TOKEN_TTL_SECS` may be at most 3600. Each process opens up to `DATABASE_MAX_CONNECTIONS` connections to each database URL, and the total must fit the database's limit.

Secrets belong in the secret store: the database URLs, the cache and SMTP URLs that hold a password, `AUTH_JWT_SECRET`, `MAIL_API_KEY`, the AWS keys unless a role is used, `JOBS_RABBITMQ_URL`, the OTLP headers and `SENTRY_DSN`. The configuration's Debug output redacts those it holds. RB-08 rotates them.

**Migrations** are embedded in the binary, and each module keeps its history in `<module>._sqlx_migrations`. They run in the order of `migrations()` in [`modules.rs`](../../server/src/modules.rs), at each start or with `bento migrate`, under an advisory lock, each in a transaction with its record. The first start creates each module's schema, so the database role must be allowed to. Only PostgreSQL 18 is tested. Migrations are append-only ([AGENTS.md](../../AGENTS.md), rule 10), and have no down scripts. A changed migration stops every start, and an older binary that migrates at start refuses a newer history.

**Mixed versions** share the database during a rollout:
- A migration must leave the running release working. Since #22, `cargo xtask migrations` fails on the statements that would break or block it, and review checks the rest ([rules](../guides/change-the-database-schema.md)).
- Each start but `migrate` brings the built-in roles and policies in step with its code ([`install_built_ins.rs`](../../modules/access/application/src/install_built_ins.rs)), deleting retired built-in policies with their attachments. A stored role or policy with a name that has become built in stops the start.
- Since #36, each built-in records the revision of the built-ins that wrote it, `BUILT_INS_REVISION` in [`modules.rs`](../../server/src/modules.rs), and a start leaves what a later revision wrote as it is, with the WARN "built-in roles and policies that a later revision of them wrote are left as they are", naming them. The release with the later built-ins decides, whichever started last, so an instance of the older release may start, or be restarted by the platform, while the new one runs, with `DATABASE_RUN_MIGRATIONS=false` once the new release has migrated, unless the new release retires a built-in policy. During a rollout that retires a built-in policy, block old starts and automatic restarts before the first new instance starts. An old start can recreate the policy on its default roles and restore their permissions until a newer instance starts and retires it again; use the [rollback table](#failure-and-recovery) to detach restored grants ([ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)).
- Since #36, an older worker passes over a job of a kind it does not declare: it gives the job back untried, for a worker that knows the kind, due again within 5 minutes, and logs a WARN the first time. Queue new kinds during a mixed rollout only if every older worker passes jobs over. A job that such workers have passed over for a day dies: "for 24 hours, workers that do not know the job kind <kind> passed it over". Retry it under the worker and API rules in [RB-05](runbook.md#rb-05-handle-dead-jobs).
- Where either release is from before #36, the older one still puts back its own versions of the built-ins, which the newer one restores only at its next start, and its workers kill the jobs of a kind they do not declare at once: "no module declares the job kind <kind> any more". One from before #32 also demotes the newer built-in roles, and the new release then refuses to start ([KI-14](known-issues.md)). Between such releases, once an instance of the new release has started, start no instance of the older one, and let the platform restart none: keep the old instances running, unrestarted, until the new ones replace them, and roll forward rather than back. Keep new kinds out of the queue until the pre-#36 workers stop, or stop those workers before enabling producers of the new kinds.

The template takes no backups. Applying a migration, deleting a dead job or a file's content, and sending an email cannot be undone.

## Verification and observation

- **Probes**, in [`health.rs`](../../server/src/health.rs). On C-SERVE's port, use `GET /health/live` for liveness: 200 while the process serves. Use `GET /health/ready` for readiness: 200 when every database answers within 5 seconds, else 503, with the warning "readiness check failed" naming the variable, or saying that the databases did not answer within 5s, and 503 from the moment the process is told to stop. It checks no other dependency. C-WORK answers the same two on `APP_HEALTH_PORT`, when it is set: liveness is 503, with "liveness check failed", when the job worker or the notification worker has stopped or has not gone round in a minute (jobs) or about 6 (email); readiness is 503 when a database does not answer, until the job worker's first claim reaches the queue, and whenever its last claim failed. While every slot runs a job, the worker claims nothing, and readiness keeps the answer of its last claim.
- **Signals.** RB-03, and the [observability plan](observability-plan.md). No dashboard or alert ships.
- **Deployment markers.** A binary built with `GIT_COMMIT`, as the image is, names its commit: `vcs.ref.head.revision` on every export, Sentry's release `bento@<version>+<commit>`, and the log's "starting" line, with `version` and `commit`. `service.version` stays the crate's version, 0.1.0. A binary built without it names no commit. `SENTRY_RELEASE` and `OTEL_RESOURCE_ATTRIBUTES` take priority over the code's.
- **Observation period.** The project's: Unknown.

## Failure and recovery

A failed start exits with status 1, and `Error:` on stderr names what failed: the configuration, a database, a module's migrations, the built-ins, RabbitMQ, the identity provider, `FILES_LOCAL_DIR`, or binding the address. Fix the cause and start again. A failed migration rolls back, and those before it stay. Stop a rollout when a new instance exits, stays unready or brings new errors.

Roll back by running the previous image with the previous configuration:

| Change | Undone? | What to do |
|---|---|---|
| Code, configuration | Yes | Redeploy, and restart every process |
| A migration | No: the previous binary refuses a newer history when it migrates at start | Fix forward. If the migrations only added things, run the previous image with `DATABASE_RUN_MIGRATIONS=false`. As a last resort, restore the backups from step 4, every database together, which loses later writes |
| Built-in policies | No. Since #36, the previous image leaves the newer documents, and the newer policies with their attachments, as they are, and callers keep what they allow. It recreates a built-in policy that the newer release retired, attached only to its own roles: the retirement removed the attachments that admins had made. The newer release retires it again when it next starts. Before #36, it restored its own documents of the policies it ships; before #32, it also deleted the newer policies | To withdraw what a newer policy allows, detach it wherever it is attached, [as below](#where-a-policy-is-attached), or roll forward with a later revision that changes it. For a recreated policy, use the [record taken during the attachment freeze](#where-a-policy-is-attached) to restore any missing attachments. Then detach it from each default role the record does not list. With an image before #32, attach the recreated policies to other roles again by hand |
| Built-in roles | No: since #32, the previous image leaves a newer role as it is, and since #36, a role the newer release changed or retired too. Before #32, it made a newer role an ordinary role | **Hazard, with an image before #32:** rolling forward again stops at start, since an ordinary role holds a built-in name ([`install_built_ins.rs`](../../modules/access/application/src/install_built_ins.rs)). Deleting the role lets it start, but takes the role from its holders |
| Jobs of a newer kind | Not needed since #36: the older workers pass them over, and they wait for a worker that knows their kind. Those that wait more than a day die. Before #36, the older workers killed them at once | Retry the dead ones after rolling forward (RB-05), within `JOBS_DEAD_RETENTION_DAYS` of their death (90 days by default): the workers of each release from #37 on delete older ones, as they start and every hour |
| Emails sent, jobs run, contents deleted | No | None |
| `JOBS_QUEUE` or `FILES_STORAGE` | No: jobs and contents stay where they were written | RB-09 |

Once a migration has run, recovery is forward by default. The project's release owner decides, and the Maintainer for the template.

### Where a policy is attached

A policy applies through every role, group, user and service account that it is attached to, and `bento detach-policy <role> <policy>` and `attach-policy` act on one role. `GET /api/v1/roles` and `GET /api/v1/groups` list the policies of each role and group. The users and service accounts that hold one directly are in the access module's database, its own if `ACCESS_DATABASE_URL` is set: `psql "${ACCESS_DATABASE_URL:-$DATABASE_URL}" -c "SELECT pp.principal_id FROM access.principal_policies pp JOIN access.policies p ON p.id = pp.policy_id WHERE p.name = '<policy>';"`. Detach it from a group, user or service account with `DELETE /api/v1/groups/{group}/policies/{policy}`, `/api/v1/users/{id}/policies/{policy}` or `/api/v1/service-accounts/{id}/policies/{policy}`, and attach it with `PUT` on the same routes.

Before deploying a release that retires a built-in policy, freeze its attachments, then record where it is attached so that a rollback can attach it there again. While the freeze holds, nobody attaches or detaches that policy. Nothing in the code stops them, so agree it with everyone who can, through the API or with `bento attach-policy` and `detach-policy`. Without the freeze, the retirement removes an attachment made after the record, which the record misses, and restoring from the record gives back one removed after it. Keep the freeze until every instance runs the newer release: the first of its processes to start, other than `migrate`, retires the policy, and an older instance that starts during the rollout recreates it until a newer one starts again.

## Evidence and maintenance

- **Evidence.** CI run 47364609118 passed on `c615b15` (#14) on 2026-12-04, as on each lower pull request (T-06). Its test `the_binary_exports_traces_metrics_and_logs_over_otlp` starts the binary against Postgres, migrating at start, and gets 200 from both probes. Shutdown: T-09, run locally, since CI ends the binary with SIGKILL. Since ADR 0044, `server/tests/probes.rs` sends SIGTERM to `serve` and `work`, and runs with the Postgres tests, in CI too: CI run 47586386375 passed on `812ba7c` (#44) on 2026-12-06, and CI run 47612674064, with `--include-ignored`, on `526f2c4`, with the review's changes until then, on 2026-12-06. Its later changes, and main's merges, passed locally on `d4e9d86` on 2026-12-06: the workspace, and the server's probe and command tests with `--include-ignored`, as the jobs adapters' did on `bb00a67`. On `main`, #44 is `50c9b32`: its CI run, [47618145960](https://github.com/nilesuan/bento-rs/actions/runs/47618145960), passed them with `--include-ignored` on 2026-12-06, `serve_answers_readiness_with_503_and_serves_until_the_delay_ends`, `work_answers_the_probes_on_its_own_port_and_nothing_else` and `work_is_not_ready_while_it_cannot_reach_the_job_queue` among them. Since #36, tests run an older catalog of built-ins, and an older worker, against what a newer release wrote and queued ([KI-14's closure evidence](known-issues.md#closure-evidence)). Deployment and rollback: NOT RUN.
- **Findings, open for the Maintainer** (the stop and rollout questions are also in the [PRD](prd.md#open-questions-and-decision)):
  - CI checks no licences, and no crate outside the binary ([what CI runs](../testing.md#what-ci-runs)). `main` requires CI's jobs since 2026-12-05, with no review, and not for admins ([RISK-09](risks.md));
  - the release workflow has never run, since nothing is tagged ([`release.yml`](../../.github/workflows/release.yml));
  - a rollback to an image from before #32 demotes a newer built-in role, and blocks rolling forward ([failure and recovery](#failure-and-recovery), [KI-14](known-issues.md)).

## Integration and release identities

The candidate is `main`: since the stack merged on 2026-12-05, and since `f437cd4`, on 2026-12-06, with every fix decided that day ([status](status.md)). There is no merge queue: a squash or a rebase gives `main` commits other than those tested on the pull request, and the CI run on each push to `main` qualifies them ([delivery plan](delivery-plan.md)). No artifact is distributed: projects copy the repository. There is no tag yet: the release will be `v0.1.0`, its GitHub release and a [changelog](../../CHANGELOG.md) section. A flag's feature reaches users only when an admin turns it on.

## Adopt the platform walkthrough

N/A: the template has no platform. Each project writes this per environment, from the procedure above. A start waits as long as another instance's migration holds the lock.

## Completion check

- [ ] Build inputs and release identity are reproducible and traceable. The image's base images and the actions are pinned, and a release is signed with its provenance, but there is no tag yet, and CI's Rust toolchain floats.
- [x] Deployment steps include prerequisites, expected results, and stop conditions.
- [ ] Migration risks, verification, and recovery are documented and exercised where applicable. Nothing is deployed, so nothing is exercised.
