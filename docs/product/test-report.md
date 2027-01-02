# Test report

| Field | Value |
|---|---|
| Document ID | DOC-18 |
| Product or service | Bento, the Rust API framework: the candidate for its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-30 |
| Review trigger | When the candidate changes: a new commit on a pull request in the stack, or the merge onto `main` |
| Related work | [Testing](../testing.md), [PRD](prd.md), [nonfunctional requirements](nonfunctional-requirements.md), [known issues](known-issues.md), [delivery plan](delivery-plan.md) |

## Run identity and scope

- **Product, release, revision and build:** bento-rs, the candidate for 0.1.0. The candidate is `c615b15`, the head of `feat/jobs-rabbitmq` (#14), which holds every code change in the stack. #16 changes documentation only, and its CI run passed ([below](#ci-runs-of-the-stack)). #17 changes the CI workflow, `xtask` and documentation, so it is part of the candidate too: its revision is the head of `ci/test-what-changed`. T-01 to T-14 are results for `c615b15`. T-15, and #17's own CI run, are for #17's head. #18 to #20 change code after `c615b15`: the image's base, the refusal of the example secret and the limits on `/graphql`. The candidate was therefore the head of the stack, and the evidence for those changes is each pull request's own CI run, listed below. Since the stack merged on 2026-12-05, the candidate is `main`, which has held every fix decided on 2026-12-05 since #47 merged on 2026-12-06, at `f437cd4`. Each merged with a CI run on `main` that checks everything ([below](#ci-runs-on-main-since-the-stack)). Those runs repeat the checks of T-01 to T-04 on `main`; the other results below were not run again there.
- **Environment, tool versions, configuration and data:**
  - CI: GitHub Actions on `ubuntu-latest`, with rustc 1.100.1 (stable) for the lint and test jobs, and rustc 1.94.1 for the minimum-version job.
  - CI's services: Postgres 18 (`postgres:18-alpine`), S3Mock 5 for S3, ElasticMQ 1.7.1 for SQS, RabbitMQ 4.4.1 and Valkey 9 for Redis ([ci.yml](../../.github/workflows/ci.yml)).
  - Local: an Apple M1 laptop with 8 cores, on macOS, with rustc 1.100.1 and the services of [docker-compose.yml](../../docker-compose.yml).
  - Data: every test makes its own. Fast tests use in-memory adapters. Service-backed tests make a scratch schema, bucket or queue, and remove it afterwards.
- **Test dates and operators:**
  - CI ran from 2026-12-04 to 2026-12-06 (UTC), started by pushes to the pull requests and, since the stack merged, to `main`.
  - The local runs were on 2026-12-04, by the coding agent ([agent involvement](#agent-involvement-and-evidence-origin)).
- **Strategy and requirement baseline:** [testing.md](../testing.md); FR-01 to FR-21 in the [PRD](prd.md); NFR-01 to NFR-17 in the [nonfunctional requirements](nonfunctional-requirements.md).

## Results

| Test or requirement | Command or method | Expected result | Actual observation | Status | Evidence |
|---|---|---|---|---|---|
| T-01 Format and lint | `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings` | No change, no warning | None | PASS | [CI job, `c615b15`](https://github.com/nilesuan/bento-rs/actions/runs/47364609118/job/145150893120) |
| T-02 Minimum Rust version | `cargo +1.94 check --workspace --all-targets --locked` on rustc 1.94.1 | Builds | Built | PASS | [CI job, `c615b15`](https://github.com/nilesuan/bento-rs/actions/runs/47364609118/job/145150892988) |
| T-03 Every test, with services | `cargo test --workspace --locked -- --include-ignored`, with the five services | Every test passes | 92 test binaries: 578 passed, 0 failed, 0 ignored | PASS | [CI job, `c615b15`](https://github.com/nilesuan/bento-rs/actions/runs/47364609118/job/145150893088) |
| T-04 Container image | `docker/build-push-action` builds the [Dockerfile](../../Dockerfile) | Builds | Built | PASS | [CI job, `c615b15`](https://github.com/nilesuan/bento-rs/actions/runs/47364609118/job/145150892430) |
| T-05 Fast tests, no services (FR-18, NFR-03) | `cargo test --workspace --locked`, with the tests already built | Passes with no service running, in seconds | 493 passed, 0 failed, 85 ignored, in 5 seconds | NOT RUN: no retained evidence | Local run on `c615b15`, 2026-12-04 |
| T-06 Each lower pull request on its own | The four CI checks at the head of each of #1 to #13 | All pass | All four pass on each ([runs](#ci-runs-of-the-stack)) | PASS | CI runs below |
| T-07 FR-01 to FR-17 | The tests named in each acceptance criterion of the [PRD](prd.md#prioritized-requirements), within T-03 | They pass | They passed | PASS | T-03 |
| T-08 FR-19 and FR-20 | Review: AGENTS.md and the ADRs match the code; the [register](register.md) covers every subject | They match | Reviewed in two passes (#133), by reviewers who had not written what they read, and each finding checked in the code: at `253e802`, on 2026-12-29, 56 of the 178 decision records and docs/AGENTS.md; at `9dee03f`, on 2026-12-30, the other 122 records, the 56 again for what had changed since, and the other 11 AGENTS.md files. The code holds every decision but one: where a person lets an app in, refusals of `sign_in` can be logged twice every 5 seconds, where [ADR 0137](../adr/0137-log-refused-attempts-once-every-5-seconds-for-each-flow.md) says once (#557, Low). What else did not match was in the text: 24 records whose status line or index row did not name a later record that changed them; names that ADR 0134 and #497 changed, and commands that #343 moved, now mapped in the [index](../adr/README.md); a rule of CI's that no record had, now [ADR 0191](../adr/0191-test-the-package-that-makes-projects-with-every-change-that-affects-a-package.md); five instructions; and the two documents that #551 corrected. The register gives a location for each of its 35 documents and 41 subjects, the Maintainer owns them all, and every product document is in it | PASS, with #557 open then, and fixed on 2027-01-01 | Main's push runs of `ci.yml` passed on both commits: [52530243284](https://github.com/nilesuan/bento-rs/actions/runs/52530243284) and [52768467771](https://github.com/nilesuan/bento-rs/actions/runs/52768467771). Fixed in #502, #551 and #559. Left: [ADR 0020](../adr/0020-jobs-on-sqs.md)'s 3-second lease in SQS's checks, a test's detail; [ADR 0089](../adr/0089-check-that-markdown-links-resolve.md)'s note that only xtask uses `unicode-properties`, which `framework` uses too since #555; and what #512 to #514 and #555 wrote into the texts of accepted records, 0180 to 0182 and 0184, with a remark each in 0040, 0122 and 0146: it stays, and [ADR 0187](../adr/0187-leave-a-record-as-it-is-once-it-is-on-main.md) names it. NOT RUN: GitHub's settings that records name, such as the required checks, which a review offline cannot read, and the hand trials that the reviewers listed, such as a merged migration edited on a stacked branch |
| T-09 Shutdown (NFR-10) | `bento serve` and `bento work` against local Postgres, each sent SIGTERM while idle | Each exits 0 after its workers stop | Both exited 0 within 0.03 seconds of the signal, after logging "notification worker stopped", "job worker stopped" and "stopped" | NOT RUN: no retained evidence | Local run on `c615b15`, 2026-12-04. Also by hand in #13 and #14, after running jobs |
| T-10 Telemetry, by hand (FR-15) | Against Grafana's otel-lgtm image and a fake Sentry DSN: an upload that fails, sent with a known `traceparent` | A trace, metrics and logs in one trace; a Sentry event; no token or query string in any of them | As expected. SIGTERM stopped the server in under a second | PASS | The description of #10, at its own head; not repeated on `c615b15` |
| T-11 Jobs in SQS, end to end, by hand (FR-12) | The real binary on ElasticMQ, with `APP_RUN_WORKERS=false`, then `bento work` | A deleted file's job waits in the queue, and `bento work` runs it | As expected | PASS | The description of #13 |
| T-12 Jobs in RabbitMQ, by hand (FR-12) | RabbitMQ 4.4.1: how each return changes the counts; a 5-second consumer timeout; the guide's policy; the real binary | Every return counts as a try; no second copy after a closed channel; the policy applies | As expected | PASS | The description of #14 |
| T-13 RabbitMQ contract, repeated | The RabbitMQ set of the queue contract, eight times in a row | No failure, nothing left behind | No failure, about 3 seconds each, no queue left | PASS | The description of #14 |
| T-14 Links in the documentation (#16) | A script that resolves every relative link and heading anchor in the repository's Markdown files | None broken | 63 files, none broken; the 24 reference-style links in `docs/product` resolve too. External links are not checked | PASS | Run locally on the tree committed as #16, 2026-12-04 |
| T-15 What CI checks (FR-21) | `cargo test -p xtask`. Its rules run on a model workspace, and on this one for a change to each module's crates. Then a users change's selection is timed against the whole workspace: every workspace file touched, as on a fresh checkout, and the five services running | No other module checked; nothing for docs; fewer tests built and run | The 13 new checks pass. Whole workspace: 55 test binaries built in 14 seconds, then 591 tests in 42. Users selection, 4 of 38 packages: 10 binaries in 9 seconds, then 119 tests in 7 | PASS | Local run on the tree committed as #17, 2026-12-04. CI has not run a partial selection yet: #17 changes the workflow, so its own run checks everything |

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

### CI runs on main since the stack

Since the stack, each pull request is squash-merged into `main`: #34, then the fixes decided on 2026-12-05, then #48, which plans the OpenAPI document. Each push ran CI on `main`, which checks everything ([ADR 0022](../adr/0022-check-what-a-change-affects.md)): the six checks, and the whole workspace's tests against the five services, `--include-ignored`. Each pull request's own runs, and its local runs, are in its description, and for a known issue in its [closure evidence](known-issues.md#closure-evidence).

| Pull request | Commit on `main` | Run (UTC; 2026-12-06 unless dated) | Result | Tests that show the change |
|---|---|---|---|---|
| #34 the stack is on `main`, which is protected (docs) | `c6ca27e` | [47579801062](https://github.com/nilesuan/bento-rs/actions/runs/47579801062), 2026-12-05 22:57 | 6 of 6 pass; 803 tests passed, 0 failed | Docs only |
| #46 a WARN at each start with `MAIL_TRANSPORT=log` (KI-12) | `9bea13e` | [47587443857](https://github.com/nilesuan/bento-rs/actions/runs/47587443857), 00:22 | 6 of 6 pass; 804 tests passed, 0 failed | `each_start_that_uses_the_log_transport_warns_once` |
| #41 CORS for listed origins (KI-03) | `5f55dce` | [47588299750](https://github.com/nilesuan/bento-rs/actions/runs/47588299750), 00:32 | 6 of 6 pass; 809 tests passed, 0 failed | [KI-03's closure evidence](known-issues.md#closure-evidence) |
| #40 every error in problem details | `43800e1` | [47589655603](https://github.com/nilesuan/bento-rs/actions/runs/47589655603), 00:47 | 6 of 6 pass; 812 tests passed, 0 failed | `a_path_that_no_route_has_is_a_problem`, `a_method_that_a_route_does_not_take_is_a_problem_that_lists_those_it_takes`, `a_request_that_runs_out_of_time_is_a_problem` |
| #35 versioning, the API's promise, and the decisions (docs) | `f99223b` | [47593905841](https://github.com/nilesuan/bento-rs/actions/runs/47593905841), 01:36 | 6 of 6 pass; 812 tests passed, 0 failed | Docs only |
| #37 retention (KI-05) | `c47a196` | [47598768181](https://github.com/nilesuan/bento-rs/actions/runs/47598768181), 02:32 | 6 of 6 pass; 843 tests passed, 0 failed | [KI-05's closure evidence](known-issues.md#closure-evidence) |
| #43 records of changes to access (KI-15) | `bf40c64` | [47610416089](https://github.com/nilesuan/bento-rs/actions/runs/47610416089), 04:53 | 6 of 6 pass; 866 tests passed, 0 failed | [KI-15's closure evidence](known-issues.md#closure-evidence) |
| #39 GraphQL `Int` values that fit 32 bits; five fields nullable, a breaking change | `7d24741` | [47613560797](https://github.com/nilesuan/bento-rs/actions/runs/47613560797), 05:32 | 6 of 6 pass; 882 tests passed, 0 failed | `graphql_sends_a_total_its_int_holds`, `graphql_sends_a_size_its_int_holds`, `a_stored_total_graphqls_int_cannot_hold_is_a_field_error`, `a_stored_size_graphqls_int_cannot_hold_is_a_field_error`, `refuses_a_total_graphql_cannot_send`, `uploads_are_at_most_what_graphql_can_count`, `the_object_is_null_however_its_failed_int_is_asked_for` |
| #38 only confirmed provider addresses (KI-13) | `b47e76e` | [47614429280](https://github.com/nilesuan/bento-rs/actions/runs/47614429280), 05:43 | 6 of 6 pass; 886 tests passed, 0 failed | [KI-13's closure evidence](known-issues.md#closure-evidence) |
| #45 commands that run without the provider or RabbitMQ | `3519925` | [47615673106](https://github.com/nilesuan/bento-rs/actions/runs/47615673106), 05:59 | 6 of 6 pass; 902 tests passed, 0 failed | `the_commands_that_repair_access_run_while_the_provider_and_rabbitmq_are_down`, `work_runs_while_the_provider_is_down_and_serve_does_not_start`, `serve_and_work_do_not_start_while_rabbitmq_is_down`, `made_with_new_it_reaches_the_provider_only_at_the_first_token`, `a_queue_made_with_new_reaches_the_broker_only_when_first_used` |
| #42 attempt limits (KI-02) | `3c0a19c` | [47616977663](https://github.com/nilesuan/bento-rs/actions/runs/47616977663), 06:15 | 6 of 6 pass; 954 tests passed, 0 failed | [KI-02's closure evidence](known-issues.md#closure-evidence) |
| #44 drain before stopping, probes for `bento work`, the build's commit | `50c9b32` | [47618145960](https://github.com/nilesuan/bento-rs/actions/runs/47618145960), 06:29 | 6 of 6 pass; 978 tests passed, 0 failed | `draining_stops_readiness_at_once_and_returns_after_the_delay`, `serve_answers_readiness_with_503_and_serves_until_the_delay_ends`, `once_stopping_only_readiness_fails_and_every_request_is_still_served`, `work_answers_the_probes_on_its_own_port_and_nothing_else`, `work_is_not_ready_while_it_cannot_reach_the_job_queue`, `liveness_fails_when_a_loop_stalls_or_ends`, `told_to_stop_it_sends_the_email_in_hand_and_gives_the_rest_back_due_at_once`, `the_resource_names_the_commit_only_when_the_build_did`, `sentrys_release_is_the_version_and_the_build_its_commit` |
| #36 an older release leaves a newer one's jobs and built-ins (KI-14) | `9122da5` | [47619140719](https://github.com/nilesuan/bento-rs/actions/runs/47619140719), 06:41 | 6 of 6 pass; 1009 tests passed, 0 failed | [KI-14's closure evidence](known-issues.md#closure-evidence) |
| #47 erase a user and their data in every module (KI-16) | `f437cd4` | [47620098848](https://github.com/nilesuan/bento-rs/actions/runs/47620098848), 06:52 | 6 of 6 pass; 1072 tests passed, 0 failed | [KI-16's closure evidence](known-issues.md#closure-evidence) |
| #48 docs: the roadmap plans the OpenAPI document (KI-08) | `d06d492` | [47622056768](https://github.com/nilesuan/bento-rs/actions/runs/47622056768), 07:16 | 6 of 6 pass; 1072 tests passed, 0 failed | None: it changes the roadmap only |

What these runs do not cover: a rollout and a rollback against a deployment, a drain behind a real load balancer, attempt limits against a running server, and CORS in a browser: NOT RUN.

## Defects and gaps

| ID | Reproduction and impact | Severity | Priority | Owner | State | Evidence |
|---|---|---|---|---|---|---|
| DEF-01 | Three types that hold an email's body derived `Debug`, so any `{:?}` printed the link in it, and with it a working token. Found while building #6 | High | Fix before release | Maintainer | Closed: fixed in #7 | The `debug_output_leaves_out_the_body` tests |
| DEF-02 | A local image build could ship code compiled from another checkout. The build cache is shared on the machine, and Cargo skips a crate whose files are older than its last build. CI was not affected | Medium | Fix before release | Maintainer | Closed: fixed in #9 | The description of #9 |
| DEF-03 | A job that RabbitMQ had back after a nack or a consumer timeout was not counted as a try, so it could run without end | High | Fix before release | Maintainer | Closed: fixed in #14 before it was pushed | `every_time_rabbitmq_has_a_job_back_counts_as_a_try` |
| DEF-04 | The image's runtime base, `gcr.io/distroless/cc-debian12`, is no longer updated by its publisher | High | Fix before release | Maintainer | Fixed by #18 | [Known issues](known-issues.md), KI-01 |
| DEF-05 | Found by reading the code while writing #16, and not reproduced: `/graphql` read any body and any batch (KI-10, fixed by #20); the example secret was accepted (KI-11, fixed by #19); the `log` mail transport logged bodies (KI-12, fixed by #32); an absent `email_verified` counted as confirmed (KI-13, fixed by #38); rolling back changed access data (KI-14, fixed by #36) | High to Medium | Fix KI-13 and KI-14 before 0.1.0, as decided on 2026-12-05, each with closure evidence | Maintainer | Closed: each is fixed | [Known issues](known-issues.md) |
| DEF-06 | Found the same way: GraphQL's token responses, GraphiQL and suggestions (KI-17); `Debug` details in error logs (KI-18); a race between verifying an address and a password reset (KI-19); two crates without `build.rs` (DEBT-07): features had its script from #4, and #107 gives jobs one | Low | KI-17 in the next release, and KI-18 later, as decided on 2026-12-11 ([known issues](known-issues.md#ki-06-to-ki-09-and-ki-17-to-ki-20)); KI-17 is fixed by #144, in 0.2.0; #206 narrows KI-18 to the messages that quote an input, in 0.2.0; KI-19 was fixed before 0.1.0, by `c4a2212`, as the security review found (#132); DEBT-07, before 0.1.0, is fixed by #107 | Maintainer | Open: KI-18 is decided and narrowed, and KI-17, KI-19 and DEBT-07 are fixed | [Known issues](known-issues.md), [technical debt](tech-debt.md) |
| GAP-01 | AWS is not tested: ElasticMQ stands in for SQS, S3Mock for S3, and a fake for SES's API. Differences in limits, permissions and errors would go unseen | Medium | Before a project deploys on AWS | The project | Open | [testing.md](../testing.md) |
| GAP-02 | The identity providers are tested through a fake OIDC provider, not through Firebase, Auth0, Cognito, Entra ID, Okta or Keycloak. Keycloak 26.8.4 was tried on 2026-12-23, outside CI, against `835a796` (#84), with a second realm as a company's own provider, over OpenID Connect and SAML. People signed in. One whose address Keycloak's token called unconfirmed was refused. With **Trust Email** on, Keycloak asked nobody to confirm an address, even with **Verify email** on. It called confirmed one outside the company's domain, and one that the company's token said nothing about, and each made a user. A token that Keycloak renewed after the company had disabled its user was accepted, until a policy denied that user everything; the guide's [three steps](../guides/use-an-identity-provider.md#when-someone-leaves-a-company), run as printed, then shut out someone with two users and three identities. The first two were undone as it says, and the first also for the only admin, who had denied themselves. Run again against `de539a7`, the first two also shut an account of someone's own that the company's identity led to. Until then, a password that whoever read the company's mail had set for it at the provider let them in, even once its address was changed there and that identity unlinked. The other five providers: NOT RUN | Medium | Before a project uses one | The project | Open | [provider.rs](../../server/tests/api/provider.rs) |
| GAP-03 | The mail providers' APIs are tested against fakes, and SMTP against Mailpit | Low | Before a project uses one | The project | Open | The notifications tests |
| GAP-04 | Telemetry was checked by hand against otel-lgtm and a fake Sentry DSN only, not against a hosted backend | Low | Before a project uses one | The project | Open | T-10 |
| GAP-05 | Soak testing (#578) and a penetration test or equivalent security assessment are NOT RUN. Load was first measured on 2027-01-01 ([load](#load), #573). Since #160, property tests generate inputs for the parsers of untrusted text, 256 for each of 34 properties at every run of the tests ([testing](../testing.md#writing-tests)). Fuzzing covers the domain's parsers of untrusted text alone: CI is set to fuzz them on each pull request that can affect a package, and each night ([ADR 0062](../adr/0062-fuzz-the-parsers-of-untrusted-text.md)). #159's run [49096801892](https://github.com/nilesuan/bento-rs/actions/runs/49096801892) fuzzed each of the 12 targets for about 25 seconds, from an empty corpus, on `b041974` on 2026-12-13, and found no crash, as did `main`'s run [49125888814](https://github.com/nilesuan/bento-rs/actions/runs/49125888814) on `2233c0f` the same day. The nightly hour gave each target about 5 minutes on `48f94bc` on 2026-12-24 ([run 51564014896](https://github.com/nilesuan/bento-rs/actions/runs/51564014896)), and found no crash. Dependabot watches `main`, and since #115, CI checks crates against RustSec's advisories and the licences that `deny.toml` allows when the branch's changes since it left `main` can affect a package, and on each push to `main` ([ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md)). The DAST workflow tests the running server from outside, on each pull request that can change it and on `main` ([ADR 0065](../adr/0065-test-the-running-server-from-outside.md)): on 2026-12-13, Schemathesis found no server errors on #165's `b67035d` ([run 49103035138](https://github.com/nilesuan/bento-rs/actions/runs/49103035138)). On `main` at `a6e4fbb` ([run 49140768645](https://github.com/nilesuan/bento-rs/actions/runs/49140768645)), Schemathesis was skipped, and ZAP and Nuclei reported nothing above medium risk | Medium | Before a project faces the internet | Maintainer | Open | [Risks](risks.md), RISK-05 |
| GAP-06 | Shutdown is not tested with a request or a job in flight at the signal. Since #44, CI stops `serve` and `work` with SIGTERM (`server/tests/probes.rs`), a test checks that requests are served while readiness answers 503, and since #56, another tells the job worker, which now sends the emails too, to stop with a job in hand, though not by the signal. Since #430, four more tell `serve` to stop, though not by the signal, with a request in hand, with one whose headers are still arriving, with one whose headers never end, and with a client that takes nothing of its answer ([serve.rs](../../framework/src/serve.rs)) | Low | Next release | Maintainer | Open | T-09; [CI runs on main](#ci-runs-on-main-since-the-stack) |
| GAP-07 | Only Postgres 18 is tested | Low | When a project needs another version | The project | Open | [docker-compose.yml](../../docker-compose.yml), which CI starts Postgres from since #52 |

## Quality attributes and operational checks

- **Performance and capacity:** measured since #573, on two machines ([load](#load)). There is no target ([NFR-13](nonfunctional-requirements.md)).
- **Accessibility:** N/A. Bento has no user interface.
- **Security:** the authentication, session and authorization tests pass (T-03), including refresh-token reuse, tokens from another issuer, policies with conditions, and data hidden as 404. The image is scanned with Grype on each change that can change it (#28, above): that covers Debian's packages and the crates in the binary, and nothing else. No penetration test has been run, and fuzzing covers the domain's parsers of untrusted text alone (GAP-05). The DAST workflow ([ADR 0065](../adr/0065-test-the-running-server-from-outside.md)) first ran in CI on 2026-12-13. On #165's `b67035d`, Schemathesis generated 2,514 test cases over the 70 operations without a server error, and graphql-cop found only the six findings that [KI-17](known-issues.md) and THR-03 accept ([job](https://github.com/nilesuan/bento-rs/actions/runs/49103035138/job/151045426090)). On `main`'s `a6e4fbb`, in run [49140768645](https://github.com/nilesuan/bento-rs/actions/runs/49140768645), ZAP raised 3 alerts of medium risk and 7 of low, none of high, all on the GraphiQL page that `GET /graphql` serves, and Nuclei found GraphiQL, of low severity, and 10 headers that `/` lacks, which the threat model leaves to the proxy. Locally, on 2026-12-13, against the server built from `278f100`, Schemathesis sent 2,514 requests without a server error, and ZAP and Nuclei found no injection and nothing above medium risk: all of it about the GraphiQL page, or headers that the threat model leaves to the proxy. The [threat model](threat-model.md) is a design review, not a test.
- **Compatibility:** builds on the latest stable. Rust 1.94.1, the floor since #21, checks the workspace with #21's dependencies in CI's minimum-version job: on #21 (run [47421816857](https://github.com/nilesuan/bento-rs/actions/runs/47421816857)), and on each push to `main` since, the last on `50c9b32` (run [47618145960](https://github.com/nilesuan/bento-rs/actions/runs/47618145960)), with rustc 1.94.1. Postgres 18 and RabbitMQ 4.4.1 are the versions tested.
- **Data integrity:** every Postgres adapter passes its port's contract (T-03). Migrations run from an empty database in every CI run. Upgrading from an earlier release is N/A for the first one; a test does so for the later ones, and goes back, since #575 ([ADR 0240](../adr/0240-go-through-each-upgrade-in-a-test.md)).
- **Observability:** T-10, and `server/tests/telemetry.rs` within T-03, which runs the real binary against a fake OTLP collector.
- **Migration, rollback and restore:** N/A for Bento. Each project tests its own restore ([runbook](runbook.md)).

### Load

What 0.5.0 (`609e53f`) handled on 2027-01-01, as the [load tests](../guides/measure-load.md) of #602 measured it ([ADR 0241](../adr/0241-measure-load-beside-the-last-release.md)). They are the first numbers, and no target. It ran as a plain `cargo build --release -p server` makes it, with its default settings, but for GraphQL, which was on, and the limits on signing up and in, which were off. On each machine, the server, Postgres and the load shared 4 cores and 16 GB of memory, so the numbers say what that machine did that day, and not what another would:

- **GitHub's runner:** Intel Xeon 6973P-C, Postgres 18.7, 00:30Z to 00:35Z, in run [53061002470](https://github.com/nilesuan/bento-rs/actions/runs/53061002470).
- **A container:** Intel Xeon at 2.10 GHz, Postgres 16.16, 00:14Z to 00:16Z. The coding agent ran it, and its report is in the description of #602.

| Requests | Connections | Runner: a second | 99 in 100 within | CPU a request | Container: a second | 99 in 100 within | CPU a request |
|---|---:|---:|---:|---:|---:|---:|---:|
| Whether it runs, `/health/live` | 32 | 94,400 | 0.84 ms | 0.026 ms | 69,400 | 1.39 ms | 0.037 ms |
| Read oneself | 32 | 1,910 | 28 ms | 0.48 ms | 4,360 | 12 ms | 0.51 ms |
| Read an order | 32 | 1,920 | 28 ms | 0.47 ms | 4,440 | 11 ms | 0.48 ms |
| List 20 orders | 32 | 1,080 | 43 ms | 1.02 ms | 2,050 | 21 ms | 1.10 ms |
| List 20 orders, GraphQL | 32 | 1,010 | 46 ms | 1.33 ms | 1,740 | 27 ms | 1.54 ms |
| Place an order | 32 | 1,880 | 27 ms | 0.48 ms | 3,350 | 23 ms | 0.53 ms |
| Sign in | 8 | 133 | 90 ms | 24 ms | 157 | 67 ms | 22 ms |
| An app's mix of these | 32 | 1,480 | 39 ms | 0.72 ms | 2,900 | 18 ms | 0.75 ms |

- **Right:** every answer was, with more requests than it could take too, and every order that it confirmed was there, once.
- **Where it slows down:** of the app's mix, 99 in 100 were answered within 100 ms up to 1,330 requests a second on the runner, and 2,610 in the container. At about half of what it handles, they took up to 9.21 ms and 6.00 ms.
- **With 512 requests at once:** it refused none, and answered 99 in 100 within 514 ms and 263 ms. `/health/live` took at most 4.01 ms and 2.49 ms meanwhile, and a light load was as quick afterwards as before. It held at most 204 MB and 226 MB of memory.
- **The same code twice:** the runner measured #602's branch (`7451262`) beside 0.5.0, whose server has the same code, and called all eight kinds of requests alike. So did the container, for 20 connections to the database instead of the default 10.
- **Not measured:** a long run (#578), several instances, and a database or people at the end of a real network.

## Recommendation

- **Acceptance criteria met:** FR-01 to FR-17 have passing evidence on `c615b15`, and so do the gates NFR-01, NFR-02, NFR-04 to NFR-06, NFR-09 and NFR-12. NFR-07 has passing evidence for `Debug` output only: logs are not tested, and KI-18 is open; since #206, which narrows KI-18, `web`'s tests read an internal error's log, and CI ran them on `429d71c` ([run 51086077752](https://github.com/nilesuan/bento-rs/actions/runs/51086077752)); KI-12 was fixed by #32. FR-18, NFR-03 and NFR-10 have no retained evidence: T-05 and T-09 ran locally, but their output was not kept. Since #44, CI sends SIGTERM to `serve` and `work` on `main`, with no email or job in hand; the notification worker's stop with an email in hand was tested by telling it to stop, as SIGTERM does, not by the signal itself, and since #56, which removed that worker, the job worker's stop with a job in hand is tested in the same way ([nonfunctional requirements](nonfunctional-requirements.md)). A job in progress at the signal has not been run. FR-21's rules pass in #17's own CI run (T-15); its timings ran locally only. FR-19, FR-20, NFR-08, NFR-11 and NFR-17 rest on review: the maintainer decided on 2026-12-11 to release 0.1.0 without it (#133, #134, #135, #136). NFR-08's and NFR-11's ran on 2026-12-12 and passed, NFR-11's with findings. NFR-17's ran on 2026-12-23, and 23 of 0.1.0's 92 pull requests did not meet it ([nonfunctional requirements](nonfunctional-requirements.md#evidence)). T-08, which FR-19 and FR-20 rest on, ran on 2026-12-30 and passed, with one decision that the code does not hold yet (#133, #557).
- **Remaining risks:** the [known issues](known-issues.md), KI-06 to KI-09 and KI-17 to KI-20 among them, decided on 2026-12-11, of which 0.2.0 fixes KI-08 and KI-17 and narrows KI-18; the [risks](risks.md).
- **Recommendation:** ready with conditions. Release 0.1.0 after the maintainer's review, once the [release gates](status.md#blockers-and-next-actions) pass on the candidate: KI-06 to KI-09 and KI-17 to KI-20 have recorded decisions, the other open issues are closed, and closure evidence covers every fix required for 0.1.0.
- **Actual release decision:** release 0.1.0 with conditions, decided by the maintainer on 2026-12-11, and released that day as `v0.1.0`, on `d4873ee` ([status](status.md#boundary-decision-and-updates)). Then release KI-27's fixes as 0.2.0, decided by the maintainer on 2026-12-15, once #150, #175 and #182 had merged, which they had by 2026-12-16, and on 2026-12-16 that it waits for the fixes of KI-08, KI-17, KI-26 and KI-28's weaknesses still open then, which had all merged by 2026-12-22 at 23:20Z; it was released on 2026-12-23 as `v0.2.0`, on `0bd03ef` ([status](status.md#boundary-decision-and-updates)). Then release every change merged since as 0.3.0, decided by the maintainer on 2026-12-24, and released on 2026-12-25 as `v0.3.0`, on `ddb6b1d` ([status](status.md#boundary-decision-and-updates)). Then release every change merged since as 0.4.0, proposed by the maintainer on 2026-12-26, and released on 2026-12-27 as `v0.4.0`, on `678fcd7` ([status](status.md#boundary-decision-and-updates)). Then release every change merged since as 0.5.0, asked for by the maintainer on 2026-12-29, and released on 2026-12-31 as `v0.5.0`, on `609e53f` ([status](status.md#boundary-decision-and-updates)). This report makes no recommendation for 0.2.0, 0.3.0, 0.4.0 or 0.5.0, and was not run again for any of them but T-08, for 0.5.0: the release gates of each are the push run of `ci.yml` on its release commit.

## Review assessment

N/A: no quality score is required for this release.

## Agent involvement and evidence origin

- A coding agent, Claude Code, wrote the code, the tests and these documents. It ran the local checks and pushed each pull request. The model recorded for the session that wrote #14 and #16 is `claude-opus-5-5`. For earlier pull requests no model version was recorded.
- T-01 to T-04 and T-06 ran on GitHub's runners, and their results are GitHub's own records, linked above.
- T-05 and T-09 were run by the agent on `c615b15`, on 2026-12-04. Their logs were not kept, so under the rule below they count as NOT RUN until they run again with their output kept.
- T-10 to T-13 are as the agent recorded them in the pull request descriptions. Reruns were not recorded.
- No run records exist beyond the pull request descriptions ([AI-assisted delivery](ai-assisted-delivery.md)). An agent's statement that something passed is not the evidence; the CI records are.

## AI experiment evidence

N/A: Bento has no AI features to evaluate.

## Operating and security evidence

Telemetry was exercised by hand (T-10). No alert or runbook has been exercised, since Bento itself is not deployed. No AI security testing applies.

## Security assessment evidence

The security review of the code against the threat model, run on 2026-12-11 and 2026-12-12 by a coding agent under the Maintainer's supervision, is recorded in the [threat model](threat-model.md#verification-and-security-review) (#132). It found the four high vulnerabilities of [KI-27](known-issues.md), which 0.1.0 has, and `main` has fixed since 2026-12-15, and the six weaknesses of KI-28. No independent assessment has been run. Each project assesses what it deploys.

## Input qualification and exclusions

- **Fixtures:** each suite makes its own data. The service-backed suites use scratch schemas, buckets and queues, which a drop guard removes even after a failure.
- **Excluded checks:** 85 tests are ignored by default because they need a service. CI runs every one of them (T-03 reports none ignored). No test is recorded as flaky or retired.
- **Reconciliation, for T-03:** 578 required, 578 attempted, 578 passed, 0 failed, 0 errored, 0 skipped, 0 pending.

## Completion check

- [x] Results identify the exact build, environment, method, and evidence.
- [x] Failures, blocked checks, and untested scope are visible.
- [x] The recommendation is supported by evidence and separated from release authority.
