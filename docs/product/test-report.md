# Test report

| Field | Value |
|---|---|
| Document ID | DOC-18 |
| Product or service | bento-rs, the Rust API template: the candidate for its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-05 |
| Review trigger | When the candidate changes: a new commit on a pull request in the stack, or the merge onto `main` |
| Related work | [Testing](../testing.md), [PRD](prd.md), [nonfunctional requirements](nonfunctional-requirements.md), [known issues](known-issues.md), [delivery plan](delivery-plan.md) |

## Run identity and scope

- **Product, release, revision and build:** bento-rs, the candidate for 0.1.0. The candidate is `c615b15`, the head of `feat/jobs-rabbitmq` (#14), which holds every code change in the stack. #16 changes documentation only, and its CI run passed ([below](#ci-runs-of-the-stack)). #17 changes the CI workflow, `xtask` and documentation, so it is part of the candidate too: its revision is the head of `ci/test-what-changed`. T-01 to T-14 are results for `c615b15`. T-15, and #17's own CI run, are for #17's head. #18 to #20 change code after `c615b15`: the image's base, the refusal of the example secret and the limits on `/graphql`. The candidate is therefore the head of the stack, and the evidence for those changes is each pull request's own CI run, listed below, pending for #19 and #20. Their new tests were run locally, as their descriptions report.
- **Environment, tool versions, configuration and data:**
  - CI: GitHub Actions on `ubuntu-latest`, with rustc 1.100.1 (stable) for the lint and test jobs, and rustc 1.94.1 for the minimum-version job.
  - CI's services: Postgres 18 (`postgres:18-alpine`), S3Mock 5 for S3, ElasticMQ 1.7.1 for SQS, RabbitMQ 4.4.1 and Valkey 9 for Redis ([ci.yml](../../.github/workflows/ci.yml)).
  - Local: an Apple M1 laptop with 8 cores, on macOS, with rustc 1.100.1 and the services of [docker-compose.yml](../../docker-compose.yml).
  - Data: every test makes its own. Fast tests use in-memory adapters. Service-backed tests make a scratch schema, bucket or queue, and remove it afterwards.
- **Test dates and operators:**
  - CI ran on 2026-12-04 (UTC), started by pushes to the pull requests.
  - The local runs were on 2026-12-05, by the coding agent ([agent involvement](#agent-involvement-and-evidence-origin)).
- **Strategy and requirement baseline:** [testing.md](../testing.md); FR-01 to FR-21 in the [PRD](prd.md); NFR-01 to NFR-17 in the [nonfunctional requirements](nonfunctional-requirements.md).

## Results

| Test or requirement | Command or method | Expected result | Actual observation | Status | Evidence |
|---|---|---|---|---|---|
| T-01 Format and lint | `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings` | No change, no warning | None | PASS | [CI job, `c615b15`](https://github.com/nilesuan/bento-rs/actions/runs/47364609118/job/145150893120) |
| T-02 Minimum Rust version | `cargo +1.94 check --workspace --all-targets --locked` on rustc 1.94.1 | Builds | Built | PASS | [CI job, `c615b15`](https://github.com/nilesuan/bento-rs/actions/runs/47364609118/job/145150892988) |
| T-03 Every test, with services | `cargo test --workspace --locked -- --include-ignored`, with the five services | Every test passes | 92 test binaries: 578 passed, 0 failed, 0 ignored | PASS | [CI job, `c615b15`](https://github.com/nilesuan/bento-rs/actions/runs/47364609118/job/145150893088) |
| T-04 Container image | `docker/build-push-action` builds the [Dockerfile](../../Dockerfile) | Builds | Built | PASS | [CI job, `c615b15`](https://github.com/nilesuan/bento-rs/actions/runs/47364609118/job/145150892430) |
| T-05 Fast tests, no services (FR-18, NFR-03) | `cargo test --workspace --locked`, with the tests already built | Passes with no service running, in seconds | 493 passed, 0 failed, 85 ignored, in 5 seconds | NOT RUN: no retained evidence | Local run on `c615b15`, 2026-12-05 |
| T-06 Each lower pull request on its own | The four CI checks at the head of each of #1 to #13 | All pass | All four pass on each ([runs](#ci-runs-of-the-stack)) | PASS | CI runs below |
| T-07 FR-01 to FR-17 | The tests named in each acceptance criterion of the [PRD](prd.md#prioritized-requirements), within T-03 | They pass | They passed | PASS | T-03 |
| T-08 FR-19 and FR-20 | Review: AGENTS.md and the ADRs match the code; the [register](register.md) covers every subject | They match | Not reviewed yet | NOT RUN | Review of #16 |
| T-09 Shutdown (NFR-10) | `bento serve` and `bento work` against local Postgres, each sent SIGTERM while idle | Each exits 0 after its workers stop | Both exited 0 within 0.03 seconds of the signal, after logging "notification worker stopped", "job worker stopped" and "stopped" | NOT RUN: no retained evidence | Local run on `c615b15`, 2026-12-05. Also by hand in #13 and #14, after running jobs |
| T-10 Telemetry, by hand (FR-15) | Against Grafana's otel-lgtm image and a fake Sentry DSN: an upload that fails, sent with a known `traceparent` | A trace, metrics and logs in one trace; a Sentry event; no token or query string in any of them | As expected. SIGTERM stopped the server in under a second | PASS | The description of #10, at its own head; not repeated on `c615b15` |
| T-11 Jobs in SQS, end to end, by hand (FR-12) | The real binary on ElasticMQ, with `APP_RUN_WORKERS=false`, then `bento work` | A deleted file's job waits in the queue, and `bento work` runs it | As expected | PASS | The description of #13 |
| T-12 Jobs in RabbitMQ, by hand (FR-12) | RabbitMQ 4.4.1: how each return changes the counts; a 5-second consumer timeout; the guide's policy; the real binary | Every return counts as a try; no second copy after a closed channel; the policy applies | As expected | PASS | The description of #14 |
| T-13 RabbitMQ contract, repeated | The RabbitMQ set of the queue contract, eight times in a row | No failure, nothing left behind | No failure, about 3 seconds each, no queue left | PASS | The description of #14 |
| T-14 Links in the documentation (#16) | A script that resolves every relative link and heading anchor in the repository's Markdown files | None broken | 63 files, none broken; the 24 reference-style links in `docs/product` resolve too. External links are not checked | PASS | Run locally on the tree committed as #16, 2026-12-05 |
| T-15 What CI checks (FR-21) | `cargo test -p xtask`. Its rules run on a model workspace, and on this one for a change to each module's crates. Then a users change's selection is timed against the whole workspace: every workspace file touched, as on a fresh checkout, and the five services running | No other module checked; nothing for docs; fewer tests built and run | The 13 new checks pass. Whole workspace: 55 test binaries built in 14 seconds, then 591 tests in 42. Users selection, 4 of 38 packages: 10 binaries in 9 seconds, then 119 tests in 7 | PASS | Local run on the tree committed as #17, 2026-12-05. CI has not run a partial selection yet: #17 changes the workflow, so its own run checks everything |

T-10 to T-13 were run during the work on each pull request. They were not repeated on the final candidate. The automated tests in T-03 cover the code they touched.

### CI runs of the stack

| Pull request | Head | Run (UTC; 2026-12-04 unless dated) | Result |
|---|---|---|---|
| #1 identity, access and notifications | `895ffb2` | [47275972130](https://github.com/nilesuan/bento-rs/actions/runs/47275972130), 05:43 | 4 of 4 pass |
| #2 files | `5ca8037` | [47282837511](https://github.com/nilesuan/bento-rs/actions/runs/47282837511), 06:38 | 4 of 4 pass |
| #3 database and cache per module | `38fa5fe` | [47287173089](https://github.com/nilesuan/bento-rs/actions/runs/47287173089), 07:11 | 4 of 4 pass |
| #4 feature flags | `2ace2d0` | [47298130123](https://github.com/nilesuan/bento-rs/actions/runs/47298130123), 08:30 | 4 of 4 pass |
| #5 independent modules | `4baca7e` | [47298626843](https://github.com/nilesuan/bento-rs/actions/runs/47298626843), 08:33 | 4 of 4 pass |
| #6 identity providers | `25d44b6` | [47306569675](https://github.com/nilesuan/bento-rs/actions/runs/47306569675), 09:26 | 4 of 4 pass |
| #7 email bodies out of Debug output | `1b2ace7` | [47315208202](https://github.com/nilesuan/bento-rs/actions/runs/47315208202), 10:21 | 4 of 4 pass |
| #8 email providers | `774fbff` | [47320931415](https://github.com/nilesuan/bento-rs/actions/runs/47320931415), 10:58 | 4 of 4 pass |
| #9 Docker build cache | `27b49c6` | [47324072174](https://github.com/nilesuan/bento-rs/actions/runs/47324072174), 11:18 | 4 of 4 pass |
| #10 observability | `83e1788` | [47337886269](https://github.com/nilesuan/bento-rs/actions/runs/47337886269), 12:49 | 4 of 4 pass |
| #11 pagination | `d82afe6` | [47339264513](https://github.com/nilesuan/bento-rs/actions/runs/47339264513), 12:58 | 4 of 4 pass |
| #12 jobs | `f7c46f9` | [47345872060](https://github.com/nilesuan/bento-rs/actions/runs/47345872060), 13:39 | 4 of 4 pass |
| #13 jobs in SQS | `a629c20` | [47350383996](https://github.com/nilesuan/bento-rs/actions/runs/47350383996), 14:06 | 4 of 4 pass |
| #14 jobs in RabbitMQ (the candidate) | `c615b15` | [47364609118](https://github.com/nilesuan/bento-rs/actions/runs/47364609118), 15:25 | 4 of 4 pass |
| #16 documentation | `a05a587` | [47409227449](https://github.com/nilesuan/bento-rs/actions/runs/47409227449), 19:31 | 4 of 4 pass |
| #17 CI that checks what a change affects | `dacc5a8` | [47415023477](https://github.com/nilesuan/bento-rs/actions/runs/47415023477), 20:05 | 5 of 5 pass, everything checked |
| #18 the image on Debian 13 | `6ca786f` | [47418463010](https://github.com/nilesuan/bento-rs/actions/runs/47418463010), 20:25 | 2 of 2 pass: What changed, and the image. The others had nothing to check |
| #19 the example secret refused | `2e03803` | [47419320308](https://github.com/nilesuan/bento-rs/actions/runs/47419320308), 20:30 | 5 of 5 pass, for 4 affected packages |
| #20 limits on `/graphql` | `4a415fa` | [47420804788](https://github.com/nilesuan/bento-rs/actions/runs/47420804788), 20:39 | 5 of 5 pass, everything checked |
| #21 the minimum Rust is 1.94.1 | `73af94a` | [47421816857](https://github.com/nilesuan/bento-rs/actions/runs/47421816857), 20:45 | 5 of 5 pass, everything checked, on rustc 1.94.1 |
| #22 rules for changing the database schema | `ceb1a6e` | [47460876209](https://github.com/nilesuan/bento-rs/actions/runs/47460876209), 2026-12-05 01:22 | 6 of 6 pass, the new Migrations job among them |
| #23 groups, and policies on groups and users | `44b0e55` | [47461513774](https://github.com/nilesuan/bento-rs/actions/runs/47461513774), 2026-12-05 01:28 | 6 of 6 pass |
| #24 service accounts | `4dacc35` | [47467134695](https://github.com/nilesuan/bento-rs/actions/runs/47467134695), 2026-12-05 | 6 of 6 pass |
| #25 revoked access tokens | `83ddca4` | [47479292183](https://github.com/nilesuan/bento-rs/actions/runs/47479292183), 2026-12-05 04:42 | 6 of 6 pass |
| #26 UUID primary keys | `6b13f87` | [47479310496](https://github.com/nilesuan/bento-rs/actions/runs/47479310496), 2026-12-05 04:40 | 6 of 6 pass, the migration check against `main` among them |
| #27 resources named by URNs | `a22e68f` | [47479322274](https://github.com/nilesuan/bento-rs/actions/runs/47479322274), 2026-12-05 04:42 | 6 of 6 pass |
| #28 the image, pinned, scanned and signed | `7863ef4` | [47479528910](https://github.com/nilesuan/bento-rs/actions/runs/47479528910), 2026-12-05 04:46 | 6 of 6 pass. The scan read 455 packages, Debian's and the crates in the binary: 57 matches, none of them with a fix yet |
| #29 instructions for agents by folder | `2486dd3` | [47482497113](https://github.com/nilesuan/bento-rs/actions/runs/47482497113), 2026-12-05 05:11 | 5 of 5 pass. The Docker image job had nothing to check |
| #30 serve and work stop when files cannot be written | `d9f56a3` | [47553592143](https://github.com/nilesuan/bento-rs/actions/runs/47553592143), 2026-12-05 18:25 | 5 of 6 pass. The Docker image job's scan failed: the base held `libssl3t64` 3.5.9, fixed by #33 |
| #32 fixes from the review of #1 | `c57de0e` | [47567243359](https://github.com/nilesuan/bento-rs/actions/runs/47567243359), 2026-12-05 20:45 | 5 of 6 pass. The Docker image job's scan failed as on #30 |
| #33 the image without OpenSSL | `2cd0371` | [47569725730](https://github.com/nilesuan/bento-rs/actions/runs/47569725730), 2026-12-05 21:11 | 6 of 6 pass, the image's start and scan among them |
| #1, holding the whole stack | `ecad5b5` | [47571125239](https://github.com/nilesuan/bento-rs/actions/runs/47571125239), 2026-12-05 21:25 | 6 of 6 pass, with `main`'s commits |
| `main` after #1 merged | `ce0be9a` | [47574506679](https://github.com/nilesuan/bento-rs/actions/runs/47574506679), 2026-12-05 22:01 | 6 of 6 pass, the image's build, start and scan among them |

## Defects and gaps

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:d23749c37e9a750e7f7f296bacec13459a0758ffbcb0f2eab74435189d4b1615 -->

| ID | Reproduction and impact | Severity | Priority | Owner | State | Evidence |
|---|---|---|---|---|---|---|
| DEF-01 | Three types that hold an email's body derived `Debug`, so any `{:?}` printed the link in it, and with it a working token. Found while building #6 | High | Fix before release | Maintainer | Closed: fixed in #7 | The `debug_output_leaves_out_the_body` tests |
| DEF-02 | A local image build could ship code compiled from another checkout. The build cache is shared on the machine, and Cargo skips a crate whose files are older than its last build. CI was not affected | Medium | Fix before release | Maintainer | Closed: fixed in #9 | The description of #9 |
| DEF-03 | A job that RabbitMQ had back after a nack or a consumer timeout was not counted as a try, so it could run without end | High | Fix before release | Maintainer | Closed: fixed in #14 before it was pushed | `every_time_rabbitmq_has_a_job_back_counts_as_a_try` |
| DEF-04 | The image's runtime base, `gcr.io/distroless/cc-debian12`, is no longer updated by its publisher | High | Fix before release | Maintainer | Fixed by #18 | [Known issues](known-issues.md), KI-01 |
| DEF-05 | Found by reading the code while writing #16, and not reproduced: `/graphql` read any body and any batch (KI-10, fixed by #20); the example secret was accepted (KI-11, fixed by #19); the `log` mail transport logs bodies (KI-12); an absent `email_verified` counts as confirmed (KI-13); rolling back changes access data (KI-14) | High to Medium | Fix KI-13 and KI-14 before 0.1.0, as decided on 2026-12-06, each with closure evidence | Maintainer | Open | [Known issues](known-issues.md) |
| DEF-06 | Found the same way: GraphQL's token responses, GraphiQL and suggestions (KI-17); `Debug` details in error logs (KI-18); a race between verifying an address and a password reset (KI-19); two crates without `build.rs` (DEBT-07) | Low | Record decisions for KI-17 to KI-19 before 0.1.0; DEBT-07 later | Maintainer | Open | [Known issues](known-issues.md), [technical debt](tech-debt.md) |
| GAP-01 | AWS is not tested: ElasticMQ stands in for SQS and S3Mock for S3. Differences in limits, permissions and errors would go unseen | Medium | Before a project deploys on AWS | The project | Open | [testing.md](../testing.md) |
| GAP-02 | The identity providers are tested through a fake OIDC provider, not through Firebase, Auth0, Cognito, Entra ID, Okta or Keycloak | Medium | Before a project uses one | The project | Open | [provider.rs](../../server/tests/api/provider.rs) |
| GAP-03 | The mail providers' APIs are tested against fakes, and SMTP against Mailpit | Low | Before a project uses one | The project | Open | The notifications tests |
| GAP-04 | Telemetry was checked by hand against otel-lgtm and a fake Sentry DSN only, not against a hosted backend | Low | Before a project uses one | The project | Open | T-10 |
| GAP-05 | No load, soak, fuzz or security testing. Dependabot watches `main`, which has none of the stack's new dependencies yet, and nothing checks the branches | Medium | Before a project faces the internet | Maintainer | Open | [Risks](risks.md), RISK-05 |
| GAP-06 | Shutdown is not tested with a request or a job in flight | Low | Next release | Maintainer | Open | T-09 |
| GAP-07 | Only Postgres 18 is tested | Low | When a project needs another version | The project | Open | [ci.yml](../../.github/workflows/ci.yml) |

<!-- /coderabbit-ai-generated:v1 -->

## Quality attributes and operational checks

- **Performance and capacity:** not tested. There is no target ([NFR-13](nonfunctional-requirements.md)).
- **Accessibility:** N/A. The template has no user interface.
- **Security:** the authentication, session and authorization tests pass (T-03), including refresh-token reuse, tokens from another issuer, policies with conditions, and data hidden as 404. The image is scanned with Grype on each change that can change it (#28, above): that covers Debian's packages and the crates in the binary, and nothing else. No penetration test or fuzzing has been run. The [threat model](threat-model.md) is a design review, not a test.
- **Compatibility:** builds on the latest stable. Rust 1.94.1, the floor since #21, is unverified for #21's dependencies: T-02 built `c615b15`, before #21 changed them, and #21's minimum-version result is pending. Postgres 18 and RabbitMQ 4.4.1 are the versions tested.
- **Data integrity:** every Postgres adapter passes its port's contract (T-03). Migrations run from an empty database in every CI run. Upgrading from an earlier release is N/A for the first one.
- **Observability:** T-10, and `server/tests/telemetry.rs` within T-03, which runs the real binary against a fake OTLP collector.
- **Migration, rollback and restore:** N/A for the template. Each project tests its own restore ([runbook](runbook.md)).

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:7cad55ab8963d2cec15b8b0285de1dc85520bd331e79cbd399fcca8a7ae1e1de -->

## Recommendation

- **Acceptance criteria met:** FR-01 to FR-17 have passing evidence on `c615b15`, and so do the gates NFR-01, NFR-02, NFR-04 to NFR-06, NFR-09 and NFR-12. NFR-07 has passing evidence for `Debug` output only: logs are not tested, and KI-12 and KI-18 are open. FR-18, NFR-03 and NFR-10 have no retained evidence: T-05 and T-09 ran locally, but their output was not kept, and shutdown with work in progress has not been run. FR-21's rules pass in #17's own CI run (T-15); its timings ran locally only. FR-19, FR-20, NFR-08, NFR-11 and NFR-17 rest on review, which has not happened yet.
- **Remaining risks:** the [known issues](known-issues.md), above all KI-02: nothing limits how often a caller may sign in or ask for an email; the [risks](risks.md).
- **Recommendation:** ready with conditions. Release 0.1.0 after the maintainer's review, once the [release gates](status.md#blockers-and-next-actions) pass on the candidate: KI-06 to KI-09 and KI-17 to KI-20 have recorded decisions, the other open issues are closed, and closure evidence covers every fix required for 0.1.0.
- **Actual release decision:** pending ([status](status.md)).

<!-- /coderabbit-ai-generated:v1 -->

## Review assessment

N/A: no quality score is required for this release.

## Agent involvement and evidence origin

- A coding agent, Claude Code, wrote the code, the tests and these documents. It ran the local checks and pushed each pull request. The model recorded for the session that wrote #14 and #16 is `claude-opus-5-5`. For earlier pull requests no model version was recorded.
- T-01 to T-04 and T-06 ran on GitHub's runners, and their results are GitHub's own records, linked above.
- T-05 and T-09 were run by the agent on `c615b15`, on 2026-12-05. Their logs were not kept, so under the rule below they count as NOT RUN until they run again with their output kept.
- T-10 to T-13 are as the agent recorded them in the pull request descriptions. Reruns were not recorded.
- No run records exist beyond the pull request descriptions ([AI-assisted delivery](ai-assisted-delivery.md)). An agent's statement that something passed is not the evidence; the CI records are.

## AI experiment evidence

N/A: the template has no AI features to evaluate.

## Operating and security evidence

Telemetry was exercised by hand (T-10). No alert or runbook has been exercised, since the template is not deployed. No AI security testing applies.

## Security assessment evidence

None: no security assessment has been run against the candidate. Each project assesses what it deploys.

## Input qualification and exclusions

- **Fixtures:** each suite makes its own data. The service-backed suites use scratch schemas, buckets and queues, which a drop guard removes even after a failure.
- **Excluded checks:** 85 tests are ignored by default because they need a service. CI runs every one of them (T-03 reports none ignored). No test is recorded as flaky or retired.
- **Reconciliation, for T-03:** 578 required, 578 attempted, 578 passed, 0 failed, 0 errored, 0 skipped, 0 pending.

## Completion check

- [x] Results identify the exact build, environment, method, and evidence.
- [x] Failures, blocked checks, and untested scope are visible.
- [x] The recommendation is supported by evidence and separated from release authority.
