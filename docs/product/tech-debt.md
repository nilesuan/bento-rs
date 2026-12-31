# Technical debt register

| Field | Value |
|---|---|
| Document ID | DOC-21 |
| Product or service | Bento, the Rust API framework |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-06 |
| Review trigger | At each release, and when an item's consequence is seen in a project |
| Related work | [Known issues](known-issues.md), [maintenance plan](maintenance-plan.md), [roadmap](roadmap.md), [not included](../architecture.md#not-included-yet), [ADR index](../adr/README.md) |

## Scope and prioritization

Debt here is a condition of the code or the build that makes later work slower or riskier. Missing features are on the [roadmap](roadmap.md), and defects users would notice are in the [known issues](known-issues.md); an item can appear in both, linked.

Priority weighs four things:
- what a project built on Bento pays for the item, since every project gets it with Bento;
- the security or operating risk;
- how often the item gets in the way;
- the effort and risk of the change.

An item that every project would otherwise fix on its own comes first.

## Register

| ID | Condition and origin | Consequence | Evidence and frequency | Proposed improvement | Effort and uncertainty | Priority | Owner |
|---|---|---|---|---|---|---|---|
| DEBT-01 | **Fixed by #56** ([ADR 0103](../adr/0103-send-email-through-jobs.md)): a job, `notifications:SendEmail`, sends each email of the outbox, whose own worker is gone. Before it, there were two ways to run background work: the email outbox had its own worker and retry rule (#1), and the jobs module came later (#12) | Two retry policies, two workers and two sets of settings to learn. A failed email had no admin view, where a dead job has one | `server/src/worker.rs`, which #56 removed, and `framework/src/jobs.rs`; email was tried again after 1, 2, 4 and 8 minutes, jobs after waits that grow with jitter. Fixed: [closure](#closure) | Send email through jobs: the outbox's delivery becomes a job kind, and its worker goes (issue #56) | Medium; the outbox's migration and tests change | High: every project ran both | Maintainer |
| DEBT-02 | **Fixed by #21** ([ADR 0023](../adr/0023-minimum-rust-1-94-1.md)): the floor is 1.94.1, and the SDK crates are at their newest releases. Before it, the AWS SDK crates were held at old releases: the workspace declared Rust 1.94, while their latest releases needed 1.94.1 | Fixes in `aws-sdk-sqs` after 1.102.0, and in `aws-config` after 1.8.18, did not reach the build | `cargo info`: `aws-sdk-sqs` 1.123.0 and `aws-config` 1.13.4 need 1.94.1; the releases then locked needed 1.91.1. CI's minimum-version job already ran 1.94.1 | Raise `rust-version` to 1.94.1, with an ADR, and update the crates | Small | High: low cost, and it closes RISK-04 for now | Maintainer |
| DEBT-03 | **Fixed by #37** ([ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)): the sweep deletes expired refresh and email link tokens, expired or revoked client secrets, sent or failed notifications, and eligible dead jobs after their configured retention periods. Pending notifications are excluded; dead `users:EraseUserData`, `files:EraseOwnerFilesUntil` and `files:EraseOwnerFiles` jobs wait for an admin. The sweep sets no retention for other categories, and access change records are kept indefinitely ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). Before #37, nothing deleted old tokens, sent notifications or dead jobs | Tables grew, and email addresses were kept ([KI-05](known-issues.md)); since #32 a sent email keeps no body ([KI-04](known-issues.md)) | Before #37, not included; the schema. Fixed: [closure evidence](known-issues.md#closure-evidence) | A retention job per module, with periods in configuration | Medium | High: privacy | Maintainer |
| DEBT-04 | **Fixed by #57** ([ADR 0148](../adr/0148-take-and-give-a-files-content-in-pieces.md), [ADR 0150](../adr/0150-store-uploads-as-they-arrive-a-limited-number-at-once.md), [ADR 0151](../adr/0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md)): the store takes and gives a content in pieces, and each upload and download passes through the server a piece at a time, a limited number of them at once. Before it, file contents passed through memory whole, on upload and on download | Memory grew with `FILES_MAX_BYTES` times the uploads and downloads in flight ([KI-06](known-issues.md)) | On 2026-12-26, 10 uploads of 100 MiB at once took up to 1.8 GiB, and 10 downloads up to 1.6. Fixed: [closure](#closure) | Stream through the `BlobStore` port, or hand out presigned S3 URLs (issue #57) | Large; the port and both stores change | Medium | Maintainer |
| DEBT-05 | **Fixed by #58, in 0.5.0** ([ADR 0164](../adr/0164-sweep-the-contents-that-no-file-record-names.md)): a daily sweep lists the store a page at a time, and removes the contents that no record names a day after the store took them, once an admin turns on `files:SweepUnusedContent`, which is off by default. Before it, nothing swept file contents that no record used | Storage that nothing cleans up ([KI-07](known-issues.md)) | `DeleteFile` logs it; not included, before #58. Fixed: [closure evidence](known-issues.md#closure-evidence) | A job that lists the store's keys and removes those without a record (issue #58) | Medium: listing a large bucket | Low | Maintainer |
| DEBT-07 | **Fixed by #107** ([ADR 0055](../adr/0055-a-build-script-watches-the-migrations.md)): every infrastructure crate with migrations has a `build.rs` that has Cargo compile it again when a migration is added or `sqlx.toml` changes, and the architecture check refuses a module with migrations without one. Before it, `jobs-infrastructure` had no `build.rs`, so Cargo did not rebuild it when a migration was added. `features-infrastructure`, which this row also named, had one since #4, before the row reached `main` | A new jobs migration could be left out of an incremental build, and the binary ran without it. CI and the image, which compile the workspace's own crates afresh, were not affected | `ls modules/*/infrastructure/build.rs`. ADR 0005 named `build.rs` among what each module repeats, but did not ask for it; ADR 0055 does. Fixed: [closure](#closure) | Copy `build.rs` from `users-infrastructure`, and have the architecture check ask for it (issue #53) | Small | High: small, and the failure is silent | Maintainer |
| DEBT-08 | **Fixed by #116**: the workers log each error at `ERROR` with an internal error's cause, or the error itself, as the error value, and the whole error in `details`, as the [observability guide](../guides/observability.md) now shows. Before it, they logged `?err` or `%error`, which Sentry keeps as text, so their issues were grouped by message. The proposed `error = &err as &dyn std::error::Error` would have named each issue after the outermost error, "internal error" | Their Sentry issues carried no exception type or cause chain | `server/src/worker.rs`, which #56 has since removed, `framework/src/jobs.rs`, `framework/src/retention.rs` and `framework/src/commands.rs`'s signal listeners, and `finish_job.rs` and `claim_jobs.rs` in the jobs module. Fixed: [closure](#closure) | Log `error = &err as &dyn std::error::Error` (issue #60) | Small | Medium | Maintainer |
| DEBT-09 | **Fixed by #110**: the comments, descriptions and messages in the list below say what the code does, but for accepted ADRs and merged migrations, which stay as written. Before it, they said what the code had once done, or less than it does | They misled readers and agents | See the list below. Fixed: [closure](#closure) | Correct them in one pull request (issue #55); leave accepted ADRs as written | Small | Medium: agents read them | Maintainer |
| DEBT-10 | **Fixed by #131** ([ADR 0058](../adr/0058-hold-times-in-the-kernels-own-types.md)): every time is a `kernel::Timestamp`, and every span a `kernel::TimeDelta`, on the time crate. No workspace crate depends on chrono, and `deny.toml` no longer ignores RUSTSEC-2026-0543. chrono stays in `Cargo.lock` for object_store alone, which `unmaintained = "workspace"` lets pass. Before it, 35 workspace crates depended on chrono, which is unmaintained: RustSec says so in RUSTSEC-2026-0543, which no release fixes | From 2027-03-10, when `deny.toml`'s ignore of the advisory was to end, the Dependencies job would have failed on every push that can affect a package, `main`'s included, and so it would have in every project built on Bento | Without the ignore, `cargo deny --locked check advisories` failed on it ([ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md)). The maintainer agreed to the ignore on 2026-12-09. Fixed: [closure](#closure) | Replace chrono before the ignore ends, and keep the text of every time the same (issue #114) | Large: 35 crates and their tests. Which crate replaces it is the maintainer's choice | High: a date ends it, and every project inherits that date | Maintainer |
| DEBT-06 | Traces reach Sentry over its OTLP endpoint, not through Sentry's own tracing, which needs OpenTelemetry 0.32 (#10) | Sentry's performance views see OTLP spans only | The description of #10 | Revisit when `sentry-opentelemetry` supports the OpenTelemetry release in use (issue #59, closed until then). Its newest on 2026-12-31, 0.49.6, does not | Small, once it does | Low | Maintainer |

DEBT-09's list, each checked against the code, and fixed by #110 unless it says otherwise:
- `shared/platform/src/cache.rs` said `ping_redis` serves the readiness probe, which checks only the databases. It now says that `bento serve` sends it to each cache server once, as it starts, and that readiness leaves caches out.
- `server/src/worker.rs` said the notification worker runs in the server, and left out `bento work`. It then named both, and `APP_RUN_WORKERS`, until #56 removed the file.
- `shared/platform/src/config.rs` said `.env.example` lists every variable with its default; its `RUST_LOG` is more verbose than the default. It now says the file lists the server's own variables, with their defaults but for those its header names, and that OpenTelemetry's are in the [observability guide](../guides/observability.md), whose table now names each signal's own variables.
- The `Dockerfile`'s last comment named `bento` and `bento migrate`, not `bento work` or the role commands. #44 added `bento work`; it now names `bento grant-role`, `bento attach-policy` and `bento detach-policy` too.
- `orders-infrastructure`'s package description named "the users-backed customer directory", which is a bridge in `server`. It now names the cache in front of the customer directory, which the crate holds.
- `EmailAddress` said "at most 254 characters", and counted bytes. **Fixed by #32**: it says at most 254 bytes.
- The invalid role name message left out the limit of 63 bytes. It now says "1 to 63", as does the invalid group name message, which left it out too.
- The example's `CancelOrder` read and then wrote without a condition, so two cancels at once both succeeded. **Fixed by #108** (issue #54), apart from the rest, since it was a defect in behaviour, not in words: the order is saved only if it still has the status it was read with, and the cancel that loses the race checks authorization again. It returns 409 `orders.already_cancelled` if the policy still allows cancellation, or 403 `authorization.denied` if the policy allows reading the order but denies cancellation.
- ADR 0005 names `server::migrators()`, now `framework`'s `Program::migrations()`, and ADR 0006 lists six error kinds of today's eight. Accepted ADRs stay as written.
- Comments in the orders and access migrations, written before the bridges, say each module checks users through the users contract. Each now asks a port of its own, which a bridge in `server` or `framework` answers with that contract. They stay too: editing a merged migration changes its checksum, and sqlx then refuses to run.

## Detailed item

### DEBT-01, two ways to run background work

- **Affected components and dependencies:**
  - the notifications module's outbox (`notifications.notifications`) and its worker;
  - the jobs module;
  - `APP_RUN_WORKERS`, which starts both.
- **Why the current condition persists:** the outbox was built before the jobs module existed. Moving it was left out of #12 to keep that pull request to one change.
- **Risk of changing it:**
  - emails queued under the old rule must still be sent;
  - an email must not be sent twice by both paths during the change.
- **Options, including doing nothing:**
  - Do nothing: both keep working, at the cost of two models.
  - Move email onto jobs: one model. Failed emails become dead jobs that admins can see and retry.
  - Keep the outbox and only share the retry rule.
- **Incremental approach:**
  1. add a send-email job kind;
  2. queue it with each new email;
  3. drain the old outbox;
  4. remove its worker and table in a later release.
- **Acceptance and regression evidence:** identity's emailed-link tests and the notifications contract still pass. A failed email appears in `/api/v1/jobs/dead`.
- **Expected reduction:** one worker, one retry policy and one admin view, instead of two of each.
- **Linked work and target review:** the [roadmap](roadmap.md), Now, and issue #56.
- **Resolution:** #56 ([ADR 0103](../adr/0103-send-email-through-jobs.md)), which differs from the steps and options above in two ways:
  - It took one release, not two. The outbox's table stays, as the record of each email and of why it was not sent, and no migration changes it. A job and the worker of 0.2.0 claim an email by the same lease, so they never both send it at once, and an email that no job sends, such as one queued by 0.2.0, gets a job once it is 10 minutes overdue.
  - Admins see the dead job of a failed email, but a retry sends nothing: the email was given up on, and its body, with its link, is gone. The user asks for another.

### DEBT-02, the AWS SDK crates

- **Affected components and dependencies:** `jobs-infrastructure`'s SQS adapter, through `aws-config` and `aws-sdk-sqs`.
- **Why the current condition persists:** the minimum Rust version is 1.94, so Cargo's resolver picks the newest releases that build on 1.94.0. The newer ones need 1.94.1.
- **Risk of changing it:** low. Developers on 1.94.0 would need the 1.94.1 patch release.
- **Options, including doing nothing:**
  - Do nothing: the SQS adapter misses the SDK's fixes.
  - Raise the minimum to 1.94.1.
  - Raise it further, to whatever the newest crates need.
- **Incremental approach:**
  1. an ADR;
  2. `rust-version = "1.94.1"`;
  3. `cargo update -p aws-sdk-sqs -p aws-config`;
  4. CI, including the SQS contract.
- **Acceptance and regression evidence:** the four CI checks pass, and the SQS contract passes against ElasticMQ.
- **Expected reduction:** the SDK's fixes up to its latest release reach the build.
- **Linked work and target review:** [risks](risks.md), RISK-04. Review before 0.1.0.
- **Resolution:** #21 followed the steps above. CI's minimum-version job also reads the floor from `Cargo.toml` now: it used to install the newest 1.94 patch release, so it built 1.94.1 while the workspace declared 1.94.

## Capacity and decisions

No capacity has been agreed for debt. The proposal:
- DEBT-07 before 0.1.0, since it is small, and it is done in #107; DEBT-02 is done in #21;
- DEBT-01 is done in #56, in 0.3.0; DEBT-03 is done in #37, before 0.1.0, as decided on 2026-12-05; DEBT-04 is done in #57, in 0.4.0, as the maintainer asked on 2026-12-25; DEBT-05 is done in #58, in 0.5.0, as the maintainer asked on 2026-12-29;
- the rest when a project needs it.

## Closure

DEBT-01, DEBT-02, DEBT-03, DEBT-04, DEBT-05, DEBT-07, DEBT-08, DEBT-09 and DEBT-10 are closed. DEBT-01 by #56, at the end of this section. DEBT-02 by #21: its CI run, [47421816857](https://github.com/nilesuan/bento-rs/actions/runs/47421816857), passed on rustc 1.94.1, and so has CI's minimum-version job on each push to `main` since, with the SQS contract against ElasticMQ, the last in run [47622056768](https://github.com/nilesuan/bento-rs/actions/runs/47622056768) on `d06d492`, 2026-12-06. DEBT-03 by #37, with KI-05's [closure evidence](known-issues.md#closure-evidence), DEBT-04 by #57, with KI-06's, and DEBT-05 by #58, with KI-07's. DEBT-07 by #107, checked by hand on 2026-12-09 with rustc 1.100.1. On `b50df3f`, after an empty migration was added to jobs, `cargo build -v -p jobs-infrastructure` reported the crate `Fresh`, as on `43f813c`, and the compiled crate embedded three of the four migrations. With the build script, the same steps reported it `Dirty`, since `migrations` had changed, and compiled it again, and it embedded all four; a change to `sqlx.toml` alone compiled it again too. `cargo metadata` lists a build script for each of the eight infrastructure crates. The architecture test, which `cargo test` runs, refuses the workspace without `modules/jobs/infrastructure/build.rs`, naming that file and the one to copy. In CI, on `bd2dd64`, the check's unit tests and the architecture test passed in run [48245715888](https://github.com/nilesuan/bento-rs/actions/runs/48245715888) (Tests without services), and jobs-infrastructure's Postgres, RabbitMQ and SQS tests in run [48245722242](https://github.com/nilesuan/bento-rs/actions/runs/48245722242) (Integration tests): 57 passed, 0 failed.

DEBT-08 by #116, checked on 2026-12-09: the Commit workflow's Tests without services job passed on `29a62267414e1e20cc8b34cec945e284eaec5a23` in run [48310361328](https://github.com/nilesuan/bento-rs/actions/runs/48310361328), including the Sentry transport test and all six worker logging tests below.

`an_internal_errors_cause_names_the_issue`, in `platform`, logs an internal error as the workers do: Sentry's test transport gets one exception, the cause, "disk full", and the event's `details` hold the whole error. The workers' own tests catch each event with `kernel::testing::TracedErrors`, and find the cause as the error value and the whole error in `details`: `a_batch_that_fails_is_logged_with_its_cause_as_the_error` (`worker.rs`, both removed by #56), `a_claim_that_fails_is_logged_with_its_cause_as_the_error` and `a_try_whose_end_cannot_be_saved_is_logged_with_its_cause_as_the_error` (`jobs.rs`), `a_module_that_fails_is_logged_with_its_cause_as_the_error` (`retention.rs`), `a_dead_job_is_logged_with_what_killed_it_as_the_error` (`finish_job.rs`) and `a_dead_job_that_cannot_be_kept_is_logged_with_its_cause_as_the_error` (`claim_jobs.rs`). In local comparisons, logging with `error = &err` made the Sentry event's last exception the `AppError`'s "internal error". Restoring `?err` or using `&err` as the error value at the worker sites made all six worker tests fail.

DEBT-09 by #110, checked on 2026-12-09: the Commit workflow passed on `6b5ea21` in run [48268211065](https://github.com/nilesuan/bento-rs/actions/runs/48268211065), Tests without services included. In the access domain, `a_role_name_has_at_most_63_characters_and_its_refusal_says_so` and `a_group_name_has_at_most_63_characters_and_its_refusal_says_so` refuse a name of 64 characters with a message that says "1 to 63"; with the old messages, both fail. Of the 95 variable names that `config.rs` quotes before its tests, the 26 that `.env.example` leaves out are OpenTelemetry's, and the observability guide names each one. `cargo metadata` describes `orders-infrastructure` as holding "a cache in front of the customer directory", which `CachedCustomerDirectory` is. The other comments were read against the code they describe.

DEBT-10 by #131, checked on 2026-12-11:

- **CI:** On `b4cf4db`, the [Commit run 48815147133](https://github.com/nilesuan/bento-rs/actions/runs/48815147133) and [Pull request run 48815155629](https://github.com/nilesuan/bento-rs/actions/runs/48815155629) were canceled. Both workflows passed on `9c541ca`, which adds only the debt entry: [Commit run 48815200598](https://github.com/nilesuan/bento-rs/actions/runs/48815200598) passed Dependencies, Unused dependencies, and Tests without services (1,051 passed, 0 failed), and [Pull request run 48815212263](https://github.com/nilesuan/bento-rs/actions/runs/48815212263) passed Integration tests (176 passed, 0 failed).
- **Local checks on `b4cf4db`:** No workspace manifest names chrono, and no Rust file calls it: `git grep -n -w chrono -- '*Cargo.toml'` and `git grep -n -F 'chrono::' -- '*.rs'` print nothing. `cargo tree --locked --workspace -e normal,build,dev -i chrono --depth 1` prints object_store alone below chrono. With no ignore in `deny.toml`, cargo-deny 0.22.3's `cargo deny --locked check` ends with `advisories ok, bans ok, licenses ok, sources ok`, with the same 30 warnings as before, each of a crate in two versions. Step 1's seven tests (#129), which pin each time's text and bytes, pass with only the names of types changed, and so do the workspace's 1,227 tests, with Postgres, Redis, RabbitMQ, SQS and S3.

DEBT-01 by #56, checked on 2026-12-23 on `935a1e4`, locally, against Postgres 16, ElasticMQ and RabbitMQ. Every test named here passed again in CI run [51412319693](https://github.com/nilesuan/bento-rs/actions/runs/51412319693), on `ca0b1db`, on `main`, 2026-12-23.

- **A failed email shows as a dead job:** `an_email_refused_for_good_is_a_dead_job_that_says_nothing_of_it`, in `server/tests/api/emails.rs`, signs a user up while the mail server refuses every email for good, and finds the job in `GET /api/v1/jobs/dead`: it names the email's id, and neither the address nor the reason.
- **The emailed links still work, and the outbox's contract still passes:** the six tests in `server/tests/api` that follow an emailed link passed, `the_emailed_link_verifies_the_address_once` and `passwords_are_reset_through_the_emailed_link` among them, and the four in `identity.rs` and `graphql.rs` needed no change. So did the contract's 17 checks, in memory and on Postgres 16.
- **One worker, one retry policy:** `server/src/worker.rs` is gone. `an_email_waits_for_a_mail_server_that_is_down_but_not_for_ever` follows an email through its job's tries, and `a_job_and_the_worker_of_0_2_0_never_hold_one_email_at_once` runs the job beside the SQL of the worker that 0.2.0 ships.

An item closes when its change is merged and its acceptance evidence passes, and when the consequence is gone. For example, DEBT-01 closed once a failed email showed as a dead job.

## Completion check

- [x] Items describe concrete consequences supported by evidence.
- [x] Priority considers both benefit and change risk.
- [x] Closure requires verification and an outcome, not only a refactor being merged.
