# Nonfunctional requirements

| Field | Value |
|---|---|
| Document ID | DOC-06 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-11 |
| Review trigger | When a quality property changes, a check is added or removed from CI, or a project sets targets of its own |
| Related work | [PRD](prd.md), [test report](test-report.md), [threat model](threat-model.md), [privacy](privacy.md), [observability plan](observability-plan.md), [testing](../testing.md) |

## Scope and workload

- **Product and critical journeys:** the template itself, as code that projects copy, and the service that it runs before a project changes it. The journeys are in the [PRD](prd.md#users-and-critical-journeys).
- **Expected traffic, concurrency, payloads and data growth:** unknown. The template has no production traffic, and each project defines its own workload. Two limits are built in:
  - job payloads of at most 64 KiB;
  - uploads up to `FILES_MAX_BYTES`, held in memory ([architecture](../architecture.md#configuration)).
- **Supported clients, environments and regions:**
  - clients: any HTTP client, over REST or GraphQL;
  - building: Rust 1.94.1 or later, on Linux or macOS;
  - running: the distroless Linux container image, with configuration from the environment;
  - regions: N/A, since the template is not deployed.
- **Consequences of failure:** a defect in the template is copied into every project made from it. A security defect is the most expensive kind, because no update path reaches those projects ([assumptions](assumptions.md), ASM-08).

## Quality requirements

| ID | Category | Requirement and threshold | Measurement conditions and window | Verification method | Owner |
|---|---|---|---|---|---|
| NFR-01 | Maintainability | No inner layer uses a framework or I/O crate, and no module depends on another: zero violations | Every change, the whole workspace | `cargo xtask architecture`, which `cargo test` also runs ([xtask/src/architecture.rs](../../xtask/src/architecture.rs)) | Maintainer |
| NFR-02 | Maintainability | Every adapter of a port passes that port's contract suite | Every change; service-backed suites in CI | The contract tests ([testing](../testing.md)) | Maintainer |
| NFR-03 | Testability | `cargo test --workspace` needs no database, broker or network, and runs in seconds | After the tests are built, on a developer machine | Timed run | Maintainer |
| NFR-04 | Compatibility | The workspace builds on the Rust version `Cargo.toml` declares, 1.94.1, and on the latest stable Rust | Every change | CI jobs "Minimum Rust version" and "Format and lint" | Maintainer |
| NFR-05 | Compatibility | The GraphQL schema changes only on purpose | Every change | `graphql_schema_matches_the_committed_snapshot` ([api contract](api-contract.md)) | Maintainer |
| NFR-06 | Security | Access is denied unless a policy allows it; passwords are hashed with Argon2id; refresh tokens rotate, and a reused one ends its session | Every change | The API tests for identity and access; review against the [threat model](threat-model.md) | Maintainer |
| NFR-07 | Security and privacy | No secret, and no email body, appears in Debug output or logs. One exception is known: the `Debug` details of internal errors ([KI-18](known-issues.md)). The `log` mail transport logged bodies before #32 ([KI-12](known-issues.md)), and at `TRACE` the AWS SDK logged each request whole, through SES an email, before #78 ([KI-22](known-issues.md)) | Every change | Unit tests that format configuration and messages with Debug, and one that the AWS SDK records nothing past `DEBUG`, whatever `RUST_LOG` says; review ([AGENTS.md](../../AGENTS.md) rule 14) | Maintainer |
| NFR-08 | Privacy | Nothing leaves the process for a telemetry backend until it is configured | Default configuration | Telemetry tests; review ([observability plan](observability-plan.md)) | Maintainer |
| NFR-09 | Reliability | Queued email and jobs survive a restart and an outage of what they call. Email is tried again after 1, 2, 4 and 8 minutes, then marked failed with its reason. Jobs are tried again with growing waits, and kept for an admin when they die | Every change | The jobs and notifications contract tests; [jobs.rs](../../server/tests/api/jobs.rs) | Maintainer |
| NFR-10 | Reliability | On SIGTERM the server stops taking requests and claims, and finishes the work it holds | Every change | Shutdown handling in [server](../../server/src/main.rs); a run by hand | Maintainer |
| NFR-11 | Data integrity | A merged migration, one on `main`, is never edited, and a new one keeps the running release working; each module's migrations are its own and run in order; every primary key is made of UUIDs | Every change | CI job "Migrations" (`cargo xtask migrations`, since #22), then review ([rules](../guides/change-the-database-schema.md)); migrations embedded in the binary ([data model](data-model.md)) | Maintainer |
| NFR-12 | Portability | The service runs from one container image with configuration from the environment only | Every change | CI job "Docker image" ([build and deployment](build-and-deployment.md)) | Maintainer |
| NFR-13 | Performance | No target. Lists read by keyset, so a later page costs what the first does | Each project sets its own workload and targets | Not measured | The project |
| NFR-14 | Accessibility | N/A: the template has no user interface. GraphiQL is a developer tool | When a project adds a user interface | N/A | The project |
| NFR-15 | Recovery | No target. All state is in Postgres and, where configured, the blob store and the broker | Each project sets its RTO and RPO | Not measured ([runbook](runbook.md)) | The project |
| NFR-16 | Capacity and cost | No target. An idle worker polls its queue about once a second, a cost on SQS of some 2.6 million requests a month per idle instance | Each project sets its budget | Not measured ([guide](../guides/run-work-in-the-background.md#choosing-the-queue)) | The project |
| NFR-17 | Supportability | Every command, rule and behaviour change is documented in the same pull request | Every change | The definition of done in [AGENTS.md](../../AGENTS.md#definition-of-done); review | Maintainer |
| NFR-18 | Security: supply chain | The image is built only from inputs pinned by digest or commit, but for the runner's image (`ubuntu-latest`) and BuildKit, which setup-buildx-action chooses, as ADR 0030 records. A change that can change it fails on a high or critical vulnerability that has a fix, in Debian's packages or the binary's crates. A release is published signed, with an SBOM and provenance | Every change that can change the image; every release | CI's Docker image job; the release workflow, which verifies its own signature ([ADR 0030](../adr/0030-pin-scan-and-sign-the-image.md)) | Maintainer |

## Tradeoffs and constraints

- **One binary, two roles.** The API and the workers scale together unless a project runs `bento work` on its own. That is simpler to deploy, at the cost of independent scaling by default.
- **At least once.** Jobs and email may run twice, so handlers are idempotent. Exactly once would need a transaction across the database and the broker, which the brokers do not offer.
- **Test speed over realism.** Tests use in-memory adapters and cheap password hashing. Postgres, S3, SQS, RabbitMQ and Redis are tested by suites that are ignored by default and run in CI.
- **The minimum Rust version can hold dependencies back.** Cargo picks the newest releases that build on it. Since #21 none is held back ([ADR 0023](../adr/0023-minimum-rust-1-94-1.md)); when one is, its fixes wait for a raise ([maintenance plan](maintenance-plan.md)).
- **Polling with `basic.get` on RabbitMQ.** It is simpler and safer for leases than a consumer, at a small cost while idle ([ADR 0021](../adr/0021-jobs-on-rabbitmq.md)).
- **Targets and commitments.** None of the thresholds above is a commitment to anyone. They are the template's own gates. A project that offers a service sets its own targets and commitments.

## Evidence

| Requirement | Build and environment | Result | Evidence | Gap and action |
|---|---|---|---|---|
| NFR-01, NFR-02, NFR-05, NFR-06, NFR-09 | `c615b15` (pull request #14), GitHub Actions | PASS | [CI run 47364609118](https://github.com/nilesuan/bento-rs/actions/runs/47364609118): the test job, with every ignored suite included | None |
| NFR-03 | `c615b15`, an Apple M1 laptop with 8 cores, tests already built | NOT RUN: no retained evidence | T-05: a local run of `cargo test --workspace` passed 493 and ignored 85 in 5 seconds, 2026-12-04, but its output was not kept | Rerun, and keep the output; Maintainer |
| NFR-04 | `c615b15`, GitHub Actions | PASS | The "Minimum Rust version (1.94)" and "Format and lint" jobs of the same run | None |
| NFR-12 | `c615b15`, GitHub Actions | PASS | The "Docker image" job of the same run | The image size has not been measured for this release |
| NFR-07 | `c615b15`, GitHub Actions | PASS for `Debug` output | The same run: six tests show that the types holding a password, a key or an email body leave it out of their `Debug` output. Logs are not tested, and one exception is known ([KI-18](known-issues.md)); KI-12 was fixed by #32 | Decide KI-18; Maintainer |
| NFR-10, idle | `c615b15`, an Apple M1 laptop, local Postgres | NOT RUN: no retained evidence | T-09: `bento serve` and `bento work`, idle, each exited 0 within 0.03 seconds of SIGTERM, 2026-12-04, but the output was not kept | Rerun, and keep the output; Maintainer |
| NFR-10, work in progress | `c615b15`; since #44, `50c9b32`, GitHub Actions | PASS for an email in hand; NOT RUN for a job | Checked by hand only, in #13 and #14. Since #44, CI stops `serve` and `work` with SIGTERM (`server/tests/probes.rs`), and `told_to_stop_it_sends_the_email_in_hand_and_gives_the_rest_back_due_at_once` and `told_to_stop_in_a_batch_it_sends_the_email_in_hand_and_returns` passed in CI run [47618145960](https://github.com/nilesuan/bento-rs/actions/runs/47618145960) on `50c9b32`, 2026-12-06: told to stop, as SIGTERM tells it, the notification worker sends the email in hand, and gives the rest of its batch back. No test sends SIGTERM with an email in hand. No run starts a job before SIGTERM and shows that it finishes (GAP-06) | A test that does, for a job; Maintainer |
| NFR-08 | `35c8573`, whose code is 0.1.0's, and its push run of `ci.yml`, [48892121501](https://github.com/nilesuan/bento-rs/actions/runs/48892121501), which passed all 12 jobs. The run below used that commit's image, built from its Dockerfile for arm64 on an Apple silicon Mac with OrbStack (Docker Engine 29.8.2), on 2026-12-12 | PASS | **Read**, in [telemetry.rs](../../shared/platform/src/telemetry.rs) at that commit: `init` (L153-L189) starts Sentry only when `SENTRY_DSN` is set (L159-L163, and `start_sentry`, L439-L458), and builds the OTLP exporters (`Providers::otlp`, L297-L344) only when `otel()` ([config.rs](../../shared/platform/src/config.rs) L969-L1018) finds an endpoint or an exporter set (L164-L167). `export_layers` (L503-L537) adds a layer only for those, the propagator and the meter provider are set only with OTLP (L173-L177), and `report_errors` (L253-L281) configures a hub only when Sentry has a client. `nothing_is_exported_until_an_endpoint_is_set` passed in that CI run, and again at that commit on 2026-12-12. **Run** (#134): the image's `bento`, copied into a `debian:trixie-slim` container with `strace` and `tcpdump`, with AGENTS.md's `.env`, which sets no `OTEL_*` or `SENTRY_*` variable, its hosts named as on the compose network, beside the services of `docker compose up -d`. `strace -f -e trace=connect,sendto,sendmsg,sendmmsg` recorded the process, and `tcpdump -i any` its network, for 2 minutes 8 seconds from 00:23:17Z: sign-up, sign-in, `GET /api/v1/users/me` and a GraphQL query; 90 seconds idle; Postgres stopped, then `GET /api/v1/users/me` answered 500, GraphQL 200 with the error, and readiness 503; then SIGTERM, and exit 0. In both records, the process connected only to Postgres, to Mailpit, which took the sign-up email, and to Docker's DNS, which it asked only for `postgres` and `mailpit`. Nothing else that strace shows leaves the process: glibc's four tries of `/var/run/nscd/socket`, which is absent, at the first lookups, and one byte sent to the process's own socket pair at SIGTERM | None. The released image, for amd64, was not run itself: this one was built from the same code |
| NFR-11, NFR-17 | `c615b15` | NOT RUN: accepted for 0.1.0 on 2026-12-11 | Review only | Maintainer: NFR-11 in #135, NFR-17 in #136 |
| NFR-13, NFR-15, NFR-16 | Not applicable to the template | NOT RUN | No targets | The project sets targets and tests them |
| NFR-18 | `d4873ee`, GitHub Actions: `release.yml`'s run [48886273034](https://github.com/nilesuan/bento-rs/actions/runs/48886273034) for `v0.1.0`, 2026-12-11 | PASS for `v0.1.0`: built without a cache, no High or Critical vulnerability with a fix, then published signed, with an SBOM and provenance | The scan runs in each Docker image job ([test report](test-report.md)), and in the release run ([status](status.md#boundary-decision-and-updates)) | None |
| NFR-14 | Not applicable | N/A | No user interface | The project, if it adds one |

## Completion check

- [ ] Targets include units, scope, workload, and measurement windows. The template's own gates do; performance, recovery and capacity have no targets, by design.
- [x] Tradeoffs and the difference between targets and commitments are explicit.
- [x] Each requirement has a verification method and accountable owner.
