# Lifecycle status and next actions

| Field | Value |
|---|---|
| Document ID | DOC-01 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0), 0.2.0 and 0.3.0 |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-25 |
| Review trigger | At each boundary below, when the stack changes, and when evidence or ownership changes |
| Related work | [Register](register.md), [delivery plan](delivery-plan.md), [test report](test-report.md), [known issues](known-issues.md), [open pull requests](https://github.com/nilesuan/bento-rs/pulls) |

## Current position

| Field | Current value |
|---|---|
| Tracked scope and baseline | Release 0.3.0 is the tag `v0.3.0`, on `ddb6b1d`, the commit of `main` that holds the decision to release it ([below](#boundary-decision-and-updates)): every change since 0.2.0, the last of them merged on 2026-12-24 at 18:39Z (`abfc20a`). Release 0.2.0 is the tag `v0.2.0`, on `0bd03ef`, the commit of `main` that holds the decision to release it ([below](#boundary-decision-and-updates)): every change since 0.1.0, with KI-27's fixes, merged on 2026-12-15, and the fixes that the maintainer decided 0.2.0 waits for, the last of which merged on 2026-12-22 at 23:20Z (`810457a`). Release 0.1.0 is the tag `v0.1.0`, on `d4873ee`: `main`, which held the whole stack of the [delivery plan](delivery-plan.md#ordered-work) since 2026-12-05 (`ce0be9a`), and every fix decided on 2026-12-05 since `f437cd4`, on 2026-12-06 |
| Parent product operating state | Released: 0.1.0, on 2026-12-11, 0.2.0, on 2026-12-23, and 0.3.0, on 2026-12-25. No project has been made from the template yet, and the template runs nowhere |
| Current delivery stage | S8 Operations, since 0.1.0 was released on 2026-12-11, with conditions. S7 Launch closed for each release with its tag, its image and its GitHub release: for 0.1.0 on 2026-12-11, for 0.2.0 on 2026-12-23, and for 0.3.0 on 2026-12-25 ([below](#boundary-decision-and-updates)) |
| Active parallel work | The last review that 0.1.0 was released without and that has not run: T-08's, #133. NFR-08's, #134, and NFR-11's, #135, passed on 2026-12-12; NFR-17's, #136, ran on 2026-12-23, and the gaps that it found are filled ([what they were](nonfunctional-requirements.md#what-010s-pull-requests-left-out-of-their-docs)); and the security review's, #132, is recorded in the [threat model](threat-model.md#verification-and-security-review). The [maintenance plan](maintenance-plan.md), whose schedule is not agreed. #15 and #31, the Claude Code workflows, are merged |
| Last completed boundary | S7 Launch for 0.3.0, on 2026-12-25: the tag `v0.3.0`, its image, its GitHub release and the advisories of what it fixes ([below](#boundary-decision-and-updates)) |
| Next boundary and target scope | The next release, whose scope is not set: the [roadmap](roadmap.md)'s Next holds the candidates |
| Assessment | 0.3.0: released on 2026-12-25, as the maintainer decided on 2026-12-24, with every change merged since 0.2.0. The push run of `ci.yml` on each merge passed, and so did the release gates, the push run on the release commit ([below](#boundary-decision-and-updates)). 0.2.0: released on 2026-12-23, as the maintainer decided: on 2026-12-15, to release KI-27's fixes as 0.2.0 once #150, #175 and #182 had merged, which they had by 2026-12-16 at 00:23Z; and on 2026-12-16, that it waits for the fixes of KI-08, KI-17, KI-26 and KI-28's open weaknesses too, which had all merged by 2026-12-22 at 23:20Z. The push run of `ci.yml` on each merge passed, and so did the release gates, the push run on the release commit ([below](#boundary-decision-and-updates)). 0.1.0: released with conditions on 2026-12-11: the security review and the reviews of T-08, NFR-08, NFR-11 and NFR-17 did not run, and follow in #132 to #136 ([below](#boundary-decision-and-updates)). NFR-08's and NFR-11's ran on 2026-12-12 and passed, NFR-11's with findings. NFR-17's ran on 2026-12-23, and 23 of 0.1.0's 92 pull requests did not meet it; what they left out of their docs is documented now ([nonfunctional requirements](nonfunctional-requirements.md#evidence)). The security review, run on 2026-12-11 and 2026-12-12 in #132 and recorded in the [threat model](threat-model.md#verification-and-security-review), found four high vulnerabilities in 0.1.0; with a fifth, low, they were fixed on `main` on 2026-12-15, and published as advisories on 2026-12-15, for 0.2.0 ([KI-27](known-issues.md)). Its other findings were decided on 2026-12-12: six weaknesses to fix later ([KI-28](known-issues.md)), and the rest accepted or corrected |
| Next review and coordinator | When a project is made from the template, or when #133 ends; Maintainer |

## Stage position

| Stage | State | Scope and evidence | Remaining action |
|---|---|---|---|
| S1 Discovery | Complete for 0.1.0 | [Product brief](product-brief.md) and [assumptions](assumptions.md). The evidence is the maintainer's own need | Test ASM-07 and ASM-08 with the first project |
| S2 Requirements | Complete for 0.1.0 | [PRD](prd.md) and [nonfunctional requirements](nonfunctional-requirements.md). The open questions were decided on 2026-12-05 | None |
| S3 Planning | Complete for 0.1.0 | [Roadmap](roadmap.md), [delivery plan](delivery-plan.md) and [risks](risks.md) | Agree the release gates and the maintenance schedule |
| S4 Design and build readiness | Complete for 0.1.0 | Each step's design was recorded before or with its build, in the [ADRs](../adr/README.md) and [architecture](../architecture.md). The [C4 views](c4.md), [data model](data-model.md), [API contract](api-contract.md) and [threat model](threat-model.md) were written afterwards, in #16 | Review the threat model against the code |
| S5 Build | Complete for 0.1.0 | The stack, each pull request with its own CI run, merged on 2026-12-05 ([delivery plan](delivery-plan.md#ordered-work)). The fixes decided on 2026-12-05 merged on 2026-12-06, each passing CI on `main` ([test report](test-report.md#ci-runs-on-main-since-the-stack)) | A fix, if the security review or a decision on another known issue calls for one |
| S6 Verification and operational readiness | Complete for 0.1.0, with conditions, on 2026-12-11 | [Test report](test-report.md): passing on `c615b15`, with gaps; the push run of `ci.yml` on `main` passed at each merge since, except on `de152b8`, whose image scan failed ([48251622126](https://github.com/nilesuan/bento-rs/actions/runs/48251622126), [KI-25](known-issues.md)), and on `bfd8afc`, whose Dependencies job failed ([48446664158](https://github.com/nilesuan/bento-rs/actions/runs/48446664158)). The last before the release decision passed, on `a349dc5`, in run [48833479604](https://github.com/nilesuan/bento-rs/actions/runs/48833479604), and so did the release commit's, on `d4873ee`, in run [48884832750](https://github.com/nilesuan/bento-rs/actions/runs/48884832750). For 0.2.0, the push run of `ci.yml` passed on each of the 50 commits that `main` gained from `v0.1.0` to `4dadd0b`, on `810457a`, the last merge its decisions waited for, in run [51196448100](https://github.com/nilesuan/bento-rs/actions/runs/51196448100), and on `a8f1b34`, #277's proofs with Verus and their Proofs job, merged after it, in run [51202040998](https://github.com/nilesuan/bento-rs/actions/runs/51202040998), and on the release commit, `0bd03ef`, in run [51208005610](https://github.com/nilesuan/bento-rs/actions/runs/51208005610); the merges its decisions waited for are listed [below](#boundary-decision-and-updates). For 0.3.0, it passed on each of the 94 commits that `main` gained from `v0.2.0` to `abfc20a`, the last in run [51645559285](https://github.com/nilesuan/bento-rs/actions/runs/51645559285), and on two of them only at a second attempt, which the record [below](#boundary-decision-and-updates) explains, and on the release commit, `ddb6b1d`, in run [51685209974](https://github.com/nilesuan/bento-rs/actions/runs/51685209974). The report's other checks have not run again on `main`. [Known issues](known-issues.md): those decided on 2026-12-05 are fixed, and the rest were decided on 2026-12-11 | The one review accepted as NOT RUN that has not run since: T-08's, #133 |
| S7 Launch | Complete for 0.1.0 on 2026-12-11, for 0.2.0 on 2026-12-23, and for 0.3.0 on 2026-12-25 | For 0.1.0: the tag `v0.1.0` on `d4873ee`, whose push run of `ci.yml` passed ([48884832750](https://github.com/nilesuan/bento-rs/actions/runs/48884832750)); its image, `ghcr.io/nilesuan/bento-rs@sha256:4b2f72979df6c82f0c1ee6e8283a116ffece4a80c9b5952d24707cdeafe22b1d`, published, scanned and signed by run [48886273034](https://github.com/nilesuan/bento-rs/actions/runs/48886273034); and its [GitHub release](https://github.com/nilesuan/bento-rs/releases/tag/v0.1.0). For 0.2.0: the tag `v0.2.0` on `0bd03ef`, whose push run of `ci.yml` passed ([51208005610](https://github.com/nilesuan/bento-rs/actions/runs/51208005610)); its image, `ghcr.io/nilesuan/bento-rs@sha256:b53e53d9d330b6e6d407dc79c3ae6703132516706e01e9f4fbfdfc1fc7d53114`, published, scanned and signed by run [51225885962](https://github.com/nilesuan/bento-rs/actions/runs/51225885962), which shows as failed for its last check alone (#286); and its [GitHub release](https://github.com/nilesuan/bento-rs/releases/tag/v0.2.0). For 0.3.0: the tag `v0.3.0` on `ddb6b1d`, whose push run of `ci.yml` passed ([51685209974](https://github.com/nilesuan/bento-rs/actions/runs/51685209974)); its image, `ghcr.io/nilesuan/bento-rs@sha256:59170e33c48a3133adb21e1d01a2a3c07220d42fbc61562fa903d138fb3986a1`, published, scanned and signed by run [51697503104](https://github.com/nilesuan/bento-rs/actions/runs/51697503104); and its [GitHub release](https://github.com/nilesuan/bento-rs/releases/tag/v0.3.0). The three records are [below](#boundary-decision-and-updates) | None |
| S8 Operations | Active since 2026-12-11 | The [maintenance plan](maintenance-plan.md), whose schedule is a proposal | Agree the schedule; run the review in #133 |
| S9 Improvement | Not started | The first project's experience ([assumptions](assumptions.md#validation-plan)) | After the first project |
| S10 Retirement | N/A | Not planned | None |

## Documents needed for the next boundary

The boundary was the release decision for 0.1.0, made on 2026-12-11, and the table is as it stood then. The decisions to release 0.2.0, on 2026-12-15 and 2026-12-16, and 0.3.0, on 2026-12-24, record no assessment of these documents; their release notes are the changelog's sections, [0.2.0's](../../CHANGELOG.md#020---2026-12-23) and [0.3.0's](../../CHANGELOG.md#030---2026-12-25). What the release after 0.3.0 needs is not assessed yet. The [register](register.md) holds every document's location.

| Need and authoritative link | Timing or trigger | Action | Readiness | Gap and owner | Due before |
|---|---|---|---|---|---|
| Scope and acceptance: [PRD](prd.md) | Now | Create | In review | None: the open questions were decided on 2026-12-05 | 0.1.0 |
| Quality gates: [nonfunctional requirements](nonfunctional-requirements.md) | Now | Create | In review | NFR-17's review ran on 2026-12-23 (#136): 23 of 0.1.0's 92 pull requests did not meet it, and whether to accept that is open. NFR-08's review passed on 2026-12-12 (#134), and so did NFR-11's, with findings (#135); Maintainer | Not set |
| Verification evidence: [test report](test-report.md) | Now | Create | In review | T-08, the review of FR-19 and FR-20, NOT RUN and accepted for 0.1.0 (#133); Maintainer | Not set |
| Known issues and decisions: [known issues](known-issues.md) | Now | Create | Sufficient | None: KI-06 to KI-09 and KI-17 to KI-20 were decided on 2026-12-11, and [KI-30](known-issues.md#ki-30-the-identity-modules-cache-server-in-cluster-mode) on 2026-12-22 | None |
| Risks: [risks](risks.md) | Now | Create | In review | No risk accepted: RISK-01, RISK-04, RISK-06, RISK-07, RISK-08 and RISK-10 stay open ([decision](#boundary-decision-and-updates)); Maintainer | Not set |
| Design: [architecture](../architecture.md), [ADRs](../adr/README.md) | Now | Reuse | Sufficient | None | None |
| Security: [threat model](threat-model.md), [SECURITY.md](../../SECURITY.md) | Now | Create | In review | The security review of the stack, NOT RUN for 0.1.0, ran on 2026-12-11 and 2026-12-12 (#132): a coding agent's, under the Maintainer's supervision, and no independent review ([threat model](threat-model.md#verification-and-security-review)). No response time is promised, as the maintainer decided on 2026-12-11; Maintainer | Not set |
| Release notes: [changelog](../../CHANGELOG.md) | Now | Create | Sufficient | None: the release has its dated section | None |
| Versioning and release policy: [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md), [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md) | Now | Create | Sufficient | None | None |
| Operations: [build and deployment](build-and-deployment.md), [runbook](runbook.md), [observability plan](observability-plan.md) | Now | Create | In review | None for the template; each project completes its own; Maintainer | 0.1.0 |
| Maintenance: [maintenance plan](maintenance-plan.md) | Later, after the release | Create | In review | The schedule is not agreed; Maintainer | The first maintenance cycle |
| Production readiness, SLOs, incident response, backups | Conditional: a project deploys | N/A for the template | N/A | Each project | That project's launch |

## Blockers and next actions

| Priority | Blocking question or task | Work permitted while open | Completion evidence | Owner | Due |
|---|---|---|---|---|---|
| 1 | Done on 2026-12-15: the security review of the stack, against the [threat model](threat-model.md), accepted as NOT RUN for 0.1.0 on 2026-12-11, ran on 2026-12-11 and 2026-12-12 (#132) ([register](register.md)) | Review | Its findings recorded in the [threat model](threat-model.md#verification-and-security-review), and each fixed, to be fixed in its issue ([KI-28](known-issues.md)), or accepted | Maintainer | Done |
| 2 | Accepted as NOT RUN for 0.1.0 on 2026-12-11: the reviews that requirements rest on, T-08, of FR-19 and FR-20 ([test report](test-report.md)), and those of NFR-08, NFR-11 and NFR-17 ([nonfunctional requirements](nonfunctional-requirements.md)). Each follows in its issue: #133, #134, #135 and #136. NFR-08's passed on 2026-12-12 (#134), and so did NFR-11's (#135). NFR-17's ran on 2026-12-23 (#136) and did not pass: 23 of 0.1.0's 92 pull requests left something out of their docs, all of it documented now. Left: T-08's, and accepting NFR-17's result, or not | Everything | Each review passes, recorded where its requirement is; or a failure is accepted, with its date | Maintainer | Not set |
| 3 | Done on 2026-12-06: the fixes decided on 2026-12-05, KI-02, KI-03, KI-05 and KI-13 to KI-16, and the PRD's questions decided for 0.1.0 ([known issues](known-issues.md#risk-decision), [PRD](prd.md#open-questions-and-decision)) | Review | Each fix merged and verified, with its commit, CI run and date in the [closure evidence](known-issues.md#closure-evidence) | Maintainer | 0.1.0 |
| 4 | Done on 2026-12-11: SECURITY.md's response targets. It promises no response time, as the maintainer decided. The versioning policy is done: [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md) | Review | Written down | Maintainer | 0.1.0 |
| 5 | Done on 2026-12-11: decisions on the other open known issues, KI-06 to KI-09 and KI-17 to KI-20, each as its row proposed ([known issues](known-issues.md#ki-06-to-ki-09-and-ki-17-to-ki-20)). None calls for a fix before 0.1.0 | Review | Each decision recorded under [Risk decision](known-issues.md#risk-decision), with [closure evidence](known-issues.md#closure-evidence) for any fix required before 0.1.0 | Maintainer | 0.1.0 |

Done on 2026-12-05: the stack is merged into `main` (`ce0be9a`), with the fixes for KI-01 (#18), KI-11 (#19), KI-10 (#20), KI-21 (#30), KI-04 and KI-12 (#32), and an image whose scan passes (#33); `main` required CI's six checks, and since 2026-12-07 the eleven of the tiers ([RISK-09](risks.md)). No pull request carries an approving review on GitHub: the maintainer merged after the review of #1 and its fixes.

Done on 2026-12-05: the maintainer decided KI-02, KI-03, KI-05 and KI-13 to KI-16, fix each before 0.1.0, and every open question of the PRD, all for 0.1.0 except moving the email outbox onto the jobs module and the new telemetry, deferred to 0.2.0 ([known issues](known-issues.md#risk-decision), [PRD](prd.md#open-questions-and-decision)). The versioning policy is [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md), and what the API promises its clients [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md).

Merged on 2026-12-06, each passing CI on `main` ([test report](test-report.md#ci-runs-on-main-since-the-stack)): #46, the warning at each start with the `log` mail transport (KI-12); #41, CORS (KI-03); #40, problem details for every error; #35, the decisions and ADRs 0036 and 0037; #37, retention (KI-05, [ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)); #43, records of changes to access (KI-15, [ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)); #39, GraphQL's `Int`, which makes five fields nullable; #38, only confirmed provider addresses (KI-13, [ADR 0043](../adr/0043-only-confirmed-provider-addresses.md)); #45, the commands that run without the provider or RabbitMQ; #42, attempt limits (KI-02, [ADR 0038](../adr/0038-limit-attempts.md)); #44, draining, the workers' probes and the build's commit ([ADR 0044](../adr/0044-drain-probe-workers-and-name-the-commit.md)); #36, a newer release's jobs and built-ins that an older one leaves (KI-14, [ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)); #47, erasing a user in every module (KI-16, [ADR 0042](../adr/0042-erase-a-user-in-every-module.md)); and #48, the roadmap's plan for the OpenAPI document (KI-08). #34, which records that the stack is on `main`, merged at 22:57 UTC on 2026-12-05.

Done on 2026-12-11: the release decision merged, the release gates passed on its commit, and the tag published the image and the GitHub release ([below](#boundary-decision-and-updates)).

Done on 2026-12-12: the review that NFR-08 rests on, which passed: with no telemetry setting, the binary connected only to the services its settings name ([nonfunctional requirements](nonfunctional-requirements.md#evidence), #134).

Done on 2026-12-12: the review that NFR-11 rests on, which passed with findings: every migration keeps the running release working, and a new one validates the check that 0.1.0 left `NOT VALID`. Two processes that migrate at once can deadlock ([KI-26](known-issues.md), #152), and the check lacks three rules (#151) ([nonfunctional requirements](nonfunctional-requirements.md#evidence), #135).

Done on 2026-12-15: the fixes for five vulnerabilities of 0.1.0, four of which the security review found (#132), merged on `main`; their advisories were published on 2026-12-15, before a release holds the fixes ([below](#boundary-decision-and-updates), [KI-27](known-issues.md)).

Done on 2026-12-15: the security review's record (#132), in the [threat model](threat-model.md#verification-and-security-review). Its findings were decided on 2026-12-12, each as proposed: KI-27's vulnerabilities fixed; six weaknesses to fix later, each in its issue ([KI-28](known-issues.md)); and the rest accepted, or corrected in the documents. It found KI-19 fixed already, in 0.1.0.

Done on 2026-12-15: the maintainer decided to release KI-27's fixes as 0.2.0, once #150, #175 and #182 had merged, which they had by 2026-12-16 at 00:23Z. On 2026-12-16, the maintainer decided that 0.2.0 waits for the fixes of KI-08, KI-17, KI-26 and KI-28's open weaknesses too, which had all merged by 2026-12-22 at 23:20Z ([below](#boundary-decision-and-updates)). The push run of `ci.yml` on each merge passed.

Done on 2026-12-23: 0.2.0 released. The decision merged, the release gates passed on its commit, and the tag published the image, in a run that then failed its last check (#286); the GitHub release was published, and each of KI-27's five advisories now names 0.2.0 as patched and says that its fix is released in it ([below](#boundary-decision-and-updates)).

Done on 2026-12-23: the review that NFR-17 rests on, of 0.1.0's 92 pull requests. 23 of them left something out of their own docs. Later ones filled most of it, and #136 the rest, so nothing that the review found is missing now ([what each left out](nonfunctional-requirements.md#what-010s-pull-requests-left-out-of-their-docs), #136).

Done on 2026-12-24: the new telemetry, set for 0.2.0 on 2026-12-05 and not in it, so 0.3.0 holds it: names that a release changes only with notice, a span and a duration for each GraphQL operation, the backlogs of jobs and of email, and security events (#61, [PRD](prd.md#open-questions-and-decision)). The email outbox's move onto the jobs module, set for 0.2.0 too, was done on 2026-12-23, in #56.

Done on 2026-12-24: the maintainer decided to release every change merged since 0.2.0, as 0.3.0 ([below](#boundary-decision-and-updates)).

Done on 2026-12-25: 0.3.0 released. The decision merged, the release gates passed on its commit, the tag published the image, and the GitHub release was published; so were the advisories of what it fixes, ten, KI-40's and KI-42's among them, each of which names 0.3.0 as patched ([below](#boundary-decision-and-updates)).

The next actions, in order:
1. Run T-08's review, the last of those accepted as NOT RUN for 0.1.0 (#133).
2. Decide, as the Maintainer, whether SECURITY.md and the [maintenance plan](maintenance-plan.md#vulnerability-and-security-operations-loop) change their order, fixed in private, released, then published, which neither KI-27's advisories nor the fixes in 0.3.0 followed ([known issues](known-issues.md#ki-27-five-vulnerabilities-of-010)).
3. Decide, as the Maintainer, whether to accept NFR-17's result for 0.1.0 ([nonfunctional requirements](nonfunctional-requirements.md#evidence), #136).
4. Fix KI-46 (#381), or decide, as the Maintainer, that it stays. #380 fixes KI-45 on `main`, for the next release ([known issues](known-issues.md#known-issues)).

DEBT-02 is done in #21: the minimum Rust is 1.94.1, and the AWS SDK crates are at their newest releases ([ADR 0023](../adr/0023-minimum-rust-1-94-1.md)).

## Boundary decision and updates

**Release 0.1.0, with conditions: decided by the maintainer on 2026-12-11.** The [test report](test-report.md#recommendation) recommended a release with conditions. The decision:
- **The release:** the commit of `main` that holds this decision, once the run of `ci.yml` for its push passes, since those checks are the release gates ([delivery plan](delivery-plan.md#ready-and-done)). That commit is the one to tag `v0.1.0`.
- **Not run, and accepted for 0.1.0:**
  - the security review of the stack, against the [threat model](threat-model.md) (#132);
  - the reviews that FR-19 and FR-20 (T-08, #133), NFR-08 (#134), NFR-11 (#135) and NFR-17 (#136) rest on;
  - the test report's checks that CI does not run, which were not run again on the candidate: their evidence stays as the [test report](test-report.md) records it;
  - a security test, such as a penetration test, which the [register](register.md) had due before 0.1.0.

  Each stays NOT RUN where its evidence lives. The changelog's section names the reviews.
- **Known issues:** KI-06 to KI-09 and KI-17 to KI-20, each decided as its row proposed ([known issues](known-issues.md#ki-06-to-ki-09-and-ki-17-to-ki-20)).
- **SECURITY.md's response targets:** none. It promises no response time, and stays as it is.
- **Risks:** none is accepted. RISK-01, RISK-04, RISK-06, RISK-07, RISK-08 and RISK-10 stay open ([risks](risks.md)).

**Checks before the release, on 2026-12-11, about 21:15Z.** The [maintenance plan](maintenance-plan.md#maintenance-schedule) lists them before each release, in a schedule that is still a proposal. They were read from GitHub's API while `main` was at `a349dc5`, and no CI run makes them:
- **Access:** one collaborator, with the admin role, and no outside collaborator, pending invitation or deploy key. Each ruleset lists one bypass actor, a repository role, through which the admin's account may bypass it: `main` only in pull requests, `release tags` always. The one repository secret is `CLAUDE_CODE_OAUTH_TOKEN`, and the `release` environment holds none. NOT RUN: the review of the GitHub credentials that agents use, and of unused tokens.
- **Reporting:** private vulnerability reporting is on.
- **Dependencies:** no Dependabot, code scanning or secret scanning alert is open, and no Dependabot pull request. `cargo deny --locked check` runs in the Dependencies job of the push run of `ci.yml` on the release commit, one of the release gates. NOT RUN: updating the actions and the pinned service images, and checking RabbitMQ's supported series.

**Released on 2026-12-11.** The evidence:
- **The release commit:** `d4873ee`, #137 squash-merged into `main` at 22:00:46Z.
- **The release gates:** the push run of `ci.yml` on it, [48884832750](https://github.com/nilesuan/bento-rs/actions/runs/48884832750), passed all 12 jobs, from 22:00:49Z to 22:08:48Z.
- **The tag:** `v0.1.0`, on `d4873ee`, pushed at 22:09:34Z.
- **The image:** run [48886273034](https://github.com/nilesuan/bento-rs/actions/runs/48886273034) of [`release.yml`](../../.github/workflows/release.yml), from 22:09:35Z to 22:17:44Z, checked the commit and where the signing key is kept, built `ghcr.io/nilesuan/bento-rs@sha256:4b2f72979df6c82f0c1ee6e8283a116ffece4a80c9b5952d24707cdeafe22b1d` without a cache, started its binary, scanned it, signed it without a key, verified the signature, then tagged it `0.1.0`, `0.1` and `sha-d4873ee2268f7bfc9467296a2197c51cf7e22aa0`. Its package is public: on 2026-12-11, a client that had not signed in could pull `0.1.0` and the digest.
- **Checked again from outside, the same day:** each of the three tags names that digest. `cosign verify` 3.1.6 passes with the identity that [run the image](../guides/run-the-image.md#1-check-the-image) gives. Grype 0.122.1, the scan's version, matches 24 vulnerabilities in its 454 packages, none with a fix: 6 High, 6 Medium and 3 Low that Debian will not fix, and 9 Negligible. The release's scan, which fails only on a High or Critical one with a fix, logged the 24 as ignored by its rules: those of `only-fixed` alone, since it reads no `grype.yaml`.
- **The [GitHub release](https://github.com/nilesuan/bento-rs/releases/tag/v0.1.0):** published at 22:24:12Z, with the changelog's section as its notes.

**Five advisories against 0.1.0: fixed on `main` on 2026-12-15, and published on 2026-12-15** ([KI-27](known-issues.md), [vulnerability register](maintenance-plan.md#vulnerability-and-security-operations-loop)):
- **Found:** GHSA-r57r-8c2p-xv38, GHSA-r598-5v6v-7f8r, GHSA-q2hr-6j4q-g892 and GHSA-x5pw-28xf-8h9f, high, by the security review of the code against the [threat model](threat-model.md#verification-and-security-review) (#132); GHSA-xvcc-xjrq-j87w, low, on 2026-12-13.
- **Fixed on `main`,** each by a public pull request, squash-merged on 2026-12-15: #183 at 14:24Z, as `facf2f3`, for GHSA-r57r-8c2p-xv38 and GHSA-r598-5v6v-7f8r; #184, as `e28cce6`, for GHSA-q2hr-6j4q-g892; #185, as `1e9cc7e`, for GHSA-x5pw-28xf-8h9f; and #187, as `b34ebf9`, for GHSA-xvcc-xjrq-j87w. Each fix's changelog entry says what a project made from 0.1.0 must change.
- **Published on 2026-12-15:** each advisory named 0.1.0 as affected and no patched version, and said that its fix was on `main`, at its commit, and in no release yet. No CVE was requested. Since 2026-12-23, each names 0.2.0 as patched, and says that its fix is released in it.
- **Not in the order of SECURITY.md,** fixed in private, released, then published, which the maintenance plan follows. GitHub runs no checks in an advisory's temporary private fork, so each fix written there was landed on `main` through a public pull request; and the maintainer asked, on 2026-12-15, for every advisory to be fixed on `main` and its fork deleted, which publishing it does.
- **Decided on 2026-12-15, and done on 2026-12-23:** the fixes are released as 0.2.0, as recorded below.
- **Pending, the Maintainer's decision:** whether SECURITY.md and the maintenance plan change their order.

**Release 0.2.0: decided by the maintainer on 2026-12-15, with what it waits for decided on 2026-12-16.** The decisions:
- **The release:** KI-27's fixes, with every change merged into `main` since 0.1.0. The commit of `main` that holds this record is the one to tag `v0.2.0`, once the push run of `ci.yml` on it passes, since those checks are the release gates ([delivery plan](delivery-plan.md#ready-and-done)).
- **The number:** 0.2.0, a minor, not a patch of 0.1.0, which is how [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md) ships a vulnerability's fix: `main` also holds changes that make a project rework its code, such as #190's, which only a minor may carry before 1.0.0. The [changelog](../../CHANGELOG.md#020---2026-12-23)'s section names some, each entry says what to rework, and the section says that no patch of 0.1.0 holds the fixes.
- **What it waits for:** on 2026-12-15, the fixes of #150, #175 and #182. On 2026-12-16, the fixes of the known issues that had been set for a later release, KI-08 (#67), KI-17 (#144) and KI-26 (#152), and KI-28's weaknesses still open then (#142, #143 and #147). The same day, the maintainer decided that #146's fix, which breaks, goes into 0.2.0.
- **Not in it:** the email outbox's move onto the jobs module and the new telemetry, set for 0.2.0 on 2026-12-05 ([roadmap](roadmap.md)). Both are done since, the move in #56 and the telemetry in #61, so 0.3.0 holds them.

**Its conditions, met by 2026-12-22 at 23:20Z.** Each was squash-merged into `main`, and the push run of `ci.yml` on each passed:
- #175's fix, #196, as `50c5c7f`, on 2026-12-15 at 23:42Z: run [49676416088](https://github.com/nilesuan/bento-rs/actions/runs/49676416088).
- #182's fix, #195, as `d212ac5`, on 2026-12-15 at 23:45Z: run [49676846226](https://github.com/nilesuan/bento-rs/actions/runs/49676846226).
- #150's fix, #197, as `a8e2733`, on 2026-12-16 at 00:23Z: run [49682862024](https://github.com/nilesuan/bento-rs/actions/runs/49682862024). Its Docker image job pulled BuildKit by the digest that #150 pins.
- KI-17's fix, #144's, by #252, as `832006e`, on 2026-12-16 at 06:43Z: run [49737357040](https://github.com/nilesuan/bento-rs/actions/runs/49737357040).
- KI-26's fix, #152's, by #255, as `9b40c96`, on 2026-12-16 at 07:17Z: run [49742380743](https://github.com/nilesuan/bento-rs/actions/runs/49742380743).
- KI-28's weaknesses still open on 2026-12-16: #143's fix, by #248, as `a561df3`, on 2026-12-22 at 08:30Z: run [51011297454](https://github.com/nilesuan/bento-rs/actions/runs/51011297454); #142's, by #257, as `0863c75`, at 09:45Z: run [51025639432](https://github.com/nilesuan/bento-rs/actions/runs/51025639432); and #147's, by #249, as `4dadd0b`, at 22:22Z: run [51185432493](https://github.com/nilesuan/bento-rs/actions/runs/51185432493). The other three had merged before: #150's, above; #146's, by #247, as `433930d`, on 2026-12-16 at 03:00Z: run [49706255394](https://github.com/nilesuan/bento-rs/actions/runs/49706255394); and #145's, by #250, as `a819645`, at 05:22Z: run [49725890650](https://github.com/nilesuan/bento-rs/actions/runs/49725890650).
- KI-08's fix, #67's: the document, by #262, as `4c2f02b`, on 2026-12-22 at 16:48Z: run [51114302185](https://github.com/nilesuan/bento-rs/actions/runs/51114302185); and the check that fails a change that breaks a REST client, by #274, as `810457a`, on 2026-12-22 at 23:20Z: run [51196448100](https://github.com/nilesuan/bento-rs/actions/runs/51196448100).

**Not recorded with the decisions.** Each stays as it is recorded, and is pending, the Maintainer's:
- a review of the decisions due at the next release decision: those of KI-06, KI-07, KI-09, KI-18 and KI-20 ([known issues](known-issues.md#risk-decision)), and of RISK-06, RISK-08 and RISK-10 ([risks](risks.md#acceptance-and-closure));
- the reviews still NOT RUN for 0.2.0, accepted for 0.1.0 only: T-08's (#133), and NFR-17's, which #136 ran on 0.1.0's pull requests alone; and the test report's checks that CI does not run, which were not run again for 0.2.0;
- whether SECURITY.md and the maintenance plan change their order.

**Checks before the release, on 2026-12-22 at 23:22Z.** The [maintenance plan](maintenance-plan.md#maintenance-schedule) lists them before each release, in a schedule that is still a proposal. They were read from GitHub's API while `main` was at `810457a`, and no CI run makes them:
- **Access:** each ruleset lists one bypass actor, a repository role: `main` only in pull requests, `release tags` always, as on 2026-12-11. `main` requires 16 checks and code scanning's results. NOT RUN: the collaborators, outside collaborators, pending invitations and deploy keys, and the secrets of the repository and of the `release` environment, which the coding agent's access could not read; and the review of the GitHub credentials that agents use, and of unused tokens.
- **Reporting:** private vulnerability reporting is on.
- **Dependencies:** no Dependabot alert is open. One Dependabot pull request is open, #199, opened on 2026-12-16 at 00:25Z, which moves `taiki-e/install-action` in `commit.yml`, `mutants.yml` and `rescan.yml`, neither `ci.yml` nor `release.yml`. `cargo deny --locked check` runs in the Dependencies job of the push run of `ci.yml` on the release commit, one of the release gates. NOT RUN: the code scanning and secret scanning alerts, which the coding agent's access could not read; updating the actions and the pinned service images; and checking RabbitMQ's supported series.

**Released on 2026-12-23.** The evidence:
- **The release commit:** `0bd03ef`, #200 squash-merged into `main` at 00:25:43Z.
- **The release gates:** the push run of `ci.yml` on it, [51208005610](https://github.com/nilesuan/bento-rs/actions/runs/51208005610), passed all 18 jobs, from 00:25:46Z to 00:37:35Z.
- **The tag:** `v0.2.0`, on `0bd03ef`. The run of [`release.yml`](../../.github/workflows/release.yml) that it started, [51225885962](https://github.com/nilesuan/bento-rs/actions/runs/51225885962), began at 02:13:18Z.
- **The image:** that run's first attempt published nothing: GitHub's API refused its check of the commit's CI run, for its rate limit. The second, from 05:19:27Z to 05:30:43Z, checked the commit and where the signing key is kept, built `ghcr.io/nilesuan/bento-rs@sha256:b53e53d9d330b6e6d407dc79c3ae6703132516706e01e9f4fbfdfc1fc7d53114`, started its binary, scanned it, signed it without a key, verified the signature, then tagged it `0.2.0`, `0.2` and `sha-0bd03ef7974cb4a67042d0c9e12b5e294e11d151`.
- **The run shows as failed:** once it had pushed the three tags, its last step stopped with exit code 255 while it read them back, and reported none as wrong. The likely cause, and its fix, are #286's. The tags are right, as checked below. The next actions recorded with the decision said to publish no GitHub release if this run failed: it was published at 05:56:18Z, after #286 had recorded, at 05:35Z, that each tag names the signed digest.
- **The pins and the scan's settings of #150:** the run's log shows BuildKit and the SBOM generator pulled by the digests that `release.yml` pins, and Grype 0.122.1 run with `-c` and the file that the step before it writes, `ignore: []` ([NFR-18](nonfunctional-requirements.md#evidence)). The scan, which fails only on a High or Critical vulnerability with a fix, passed: it logged its 25 matches, in 456 packages, as ignored by its rules, those of `only-fixed` alone.
- **Checked again from outside, the same day, at about 06:00Z:** each of the three tags names that digest, for a client that had not signed in. `cosign verify` 3.1.6 passes with the identity that [run the image](../guides/run-the-image.md#1-check-the-image) gives. NOT RUN: Grype without `only-fixed`, so the severities of the 25 matches are not recorded.
- **The [GitHub release](https://github.com/nilesuan/bento-rs/releases/tag/v0.2.0):** published at 05:56:18Z, with the changelog's section as its notes.
- **The advisories:** each of KI-27's five names 0.2.0 as patched, and says that its fix is released in it ([known issues](known-issues.md#ki-27-five-vulnerabilities-of-010)).

**Release 0.3.0: decided by the maintainer on 2026-12-24.** The decision:
- **The release:** every change merged into `main` since 0.2.0, 94 pull requests, from `97b2a71` to `abfc20a`, with the fixes of KI-29 and KI-31 to KI-44 ([known issues](known-issues.md#known-issues)). The commit of `main` that holds this record is the one to tag `v0.3.0`, once the push run of `ci.yml` on it passes, since those checks are the release gates ([delivery plan](delivery-plan.md#ready-and-done)).
- **Who does what:** a coding agent prepares, reviews and merges the pull request that holds this record. The maintainer pushes the tag, and publishes the GitHub release and the advisories.
- **The number:** 0.3.0, a minor. The coding agent took it from [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md), by which the maintainer chooses it, and the maintainer confirms it by pushing the tag. It is not a patch of 0.2.0, which is how that record ships a vulnerability's fix: `main` also holds additions, and changes that make a project rework its code, such as #56's and #279's, which only a minor may carry before 1.0.0. The [changelog](../../CHANGELOG.md#030---2026-12-25)'s section names some, each entry says what to rework, and the section says that no patch of 0.2.0 holds the fixes.
- **In it too:** the email outbox's move onto the jobs module (#56) and the new telemetry (#61), set for 0.2.0 on 2026-12-05 and not in it.

**How its changes were made and reviewed.** A coding agent wrote 90 of the 94 pull requests, and Dependabot 4. They merged from 2026-12-23 at 00:58Z to 2026-12-24 at 18:39Z, and the push run of `ci.yml` on each merge passed, two of them at a second attempt: on `59cc32c`, GitHub's API had refused a call of the Workflow security job ([51238654237](https://github.com/nilesuan/bento-rs/actions/runs/51238654237)), and on `51a138b`, a test of the notifications module had failed, as it does now and then for a reason of its own, which #387 is to fix ([51496885063](https://github.com/nilesuan/bento-rs/actions/runs/51496885063)). GitHub shows no person's review on any of them. CodeRabbit, which reviewed pull requests before, is paused since 2026-12-23, and the maintainer decided that day that a coding agent reviews each pull request and merges it: a separate reviewer, which has not seen the reasoning behind the change, reads the final commit, and the agent merges once every required check passes. One is known to have merged before that review, #315, the design of the packages, which builds nothing: the review came after, and #328 corrects what it found.

**Not recorded with the decision.** Each stays as it is recorded, and is pending, the Maintainer's:
- a decision on KI-46 ([known issues](known-issues.md#known-issues)), found on 2026-12-24, which every release has, 0.3.0 included: a flood can fail requests on an instance that has few database connections open (#381). KI-45, found that day, by which one address can fill the log with refused sign-ins, is fixed on `main` by #380, on 2026-12-25, in no release yet;
- a review of the decisions due at each release decision: those of KI-06, KI-07, KI-09, KI-18, KI-20 and KI-30 ([known issues](known-issues.md#risk-decision)), and of RISK-06, RISK-08 and RISK-10 ([risks](risks.md#acceptance-and-closure));
- a security review of the code merged since 0.1.0's against the [threat model](threat-model.md#verification-and-security-review);
- the reviews still NOT RUN for 0.3.0, accepted for 0.1.0 only: T-08's (#133), and NFR-17's, which #136 ran on 0.1.0's pull requests alone; and the test report's checks that CI does not run, which were not run again for 0.3.0;
- whether SECURITY.md and the maintenance plan change their order.

**Checks before the release, on 2026-12-24 at 22:14Z.** The [maintenance plan](maintenance-plan.md#maintenance-schedule) lists them before each release, in a schedule that is still a proposal. They were read from GitHub's API while `main` was at `abfc20a`, and no CI run makes them:
- **Access:** the rulesets `main` and `release tags` each list one bypass actor, a repository role: `main` only in pull requests, `release tags` always, as on 2026-12-22. `main` requires 18 checks and code scanning's results. A third ruleset, `Copilot review for default branch`, was added on 2026-12-23 at 14:58Z, and lists none. NOT RUN: the collaborators, outside collaborators, pending invitations and deploy keys, and the secrets of the repository and of the `release` environment, which the coding agent's access could not read; and the review of the GitHub credentials that agents use, and of unused tokens.
- **Reporting:** private vulnerability reporting is on.
- **Dependencies:** no Dependabot alert is open, and no Dependabot pull request. `cargo deny --locked check` runs in the Dependencies job of the push run of `ci.yml` on the release commit, one of the release gates. NOT RUN: the code scanning and secret scanning alerts, which the coding agent's access could not read; updating the pinned service images; and checking RabbitMQ's supported series.

**Released on 2026-12-25.** The evidence:
- **The release commit:** `ddb6b1d`, #394 squash-merged into `main` on 2026-12-24 at 23:19:24Z.
- **The release gates:** the push run of `ci.yml` on it, [51685209974](https://github.com/nilesuan/bento-rs/actions/runs/51685209974), passed all 18 jobs, from 23:19:26Z to 23:28:49Z, on 2026-12-24.
- **The tag:** `v0.3.0`, on `ddb6b1d`. The run of [`release.yml`](../../.github/workflows/release.yml) that it started, [51697503104](https://github.com/nilesuan/bento-rs/actions/runs/51697503104), passed at its first attempt, from 00:54:35Z to 01:06:02Z.
- **The image:** that run checked the commit and where the signing key is kept, built `ghcr.io/nilesuan/bento-rs@sha256:59170e33c48a3133adb21e1d01a2a3c07220d42fbc61562fa903d138fb3986a1`, started its binary, scanned it, signed it without a key, verified the signature, then tagged it `0.3.0`, `0.3` and `sha-ddb6b1dad5a5f45c0f87c0f29885da609f2b48f9`.
- **What changed in the workflow since 0.2.0:** each change did what it says, by the run's log. The first step took `v0.3.0` for a version tag, by the pattern that #128 narrowed; the check of the migrations, which #336 changed, found none of `v0.1.0`'s or `v0.2.0`'s changed; and the last step, which #286 mended, pushed the three tags, read each back, and passed.
- **The pins and the scan's settings of #150:** the run's log shows BuildKit and the SBOM generator pulled by the digests that `release.yml` pins, and Grype 0.122.1 run with `-c` and the file that the step before it writes, `ignore: []` ([NFR-18](nonfunctional-requirements.md#evidence)). The scan passed: it logged its 25 matches, in 456 packages, as ignored by its rules, those of `only-fixed` alone.
- **Checked again from outside, the same day, at 01:07Z:** each of the three tags names that digest, for a client that had not signed in. NOT RUN: `cosign verify` from outside, since the coding agent's network reaches neither Sigstore's keys nor the signature; and Grype without `only-fixed`, so the severities of the 25 matches are not recorded.
- **The [GitHub release](https://github.com/nilesuan/bento-rs/releases/tag/v0.3.0):** published the same day, at 01:27:42Z. Its notes are a summary that links to the changelog's section, which is longer than GitHub takes.
- **The advisories:** published the same day, from 01:28:01Z to 01:28:17Z, ten, each with 0.3.0 as patched: [GHSA-3pwc-g5qg-chcr](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-3pwc-g5qg-chcr) (KI-29), [GHSA-95h5-w62p-6qjw](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-95h5-w62p-6qjw) (KI-31), [GHSA-5jj8-683x-9c37](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-5jj8-683x-9c37) (KI-32), [GHSA-cwx3-gmf8-v3hc](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-cwx3-gmf8-v3hc) (KI-33), [GHSA-xqv5-5mvh-x7qw](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-xqv5-5mvh-x7qw) (KI-34), [GHSA-5v3j-p2r5-7fq3](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-5v3j-p2r5-7fq3) (KI-37), [GHSA-6r43-v9h5-9r5j](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-6r43-v9h5-9r5j) (KI-39), [GHSA-589q-6c8j-vr6q](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-589q-6c8j-vr6q) (KI-40), [GHSA-w72j-7424-g6fx](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-w72j-7424-g6fx) (KI-42) and [GHSA-7f33-55pf-xxvh](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-7f33-55pf-xxvh) (KI-44).
- **The upgrade from 0.2.0, tried on 2026-12-24,** on debug builds of `v0.2.0` and of #394's branch, with PostgreSQL 16 and Redis 7.0.15, as the changelog's Required action says it: `bento migrate` of 0.3.0 ran beside 0.2.0's `serve` and `work`; the two releases then served the same sessions, orders and uploads at once; each access token from before got one 401, and its session's refresh worked; and 0.2.0 ran again on the migrated database. Without the grants that it asks for, for a role that cannot change the schema, deleting a user answered 500.

This record is maintained by hand. Update it when evidence, ownership, requirements, dependencies or the release state change.

## Agent assistance for this scope

| Field | Current value |
|---|---|
| Assistance boundary | Bounded implementation: a coding agent writes each pull request, and since 2026-12-23, as the maintainer decided, reviews and merges it too ([above](#boundary-decision-and-updates)). Only the maintainer tags and publishes a release |
| Task, context and implementation baseline | The maintainer's requests; [AGENTS.md](../../AGENTS.md); the stack's pull requests |
| Accountable owner and action authority | Maintainer. The standing authority and its gaps are in [AI-assisted delivery](ai-assisted-delivery.md) |
| Applicable control and evaluation evidence | CI on every pull request; no control stops a merge ([AI-assisted delivery](ai-assisted-delivery.md#enforcement-design)) |
| Latest run, review and handoff | 0.3.0's pull requests, merged on 2026-12-23 and 2026-12-24, each with its push run of `ci.yml` on `main` ([above](#boundary-decision-and-updates)) |
| Next agent-specific action | A separate identity for agents, if what they may merge must be enforced; Maintainer; no date |

## AI evaluation progress

N/A: the template has no AI features.

## Measurement and AI security progress

The telemetry is defined and was exercised by hand in #10 ([observability plan](observability-plan.md), [test report](test-report.md), T-10). There is no deployment, so no alert or runbook has been exercised. AI security is N/A: there are no AI features.

## Cybersecurity and incident readiness

- **Assets and controls:** the [threat model](threat-model.md).
- **Vulnerabilities:** five, in 0.1.0, each published as a GitHub security advisory on 2026-12-15: four high, found by the security review (#132), and one low, found on 2026-12-13. All five are fixed on `main` since 2026-12-15, and in 0.2.0, released on 2026-12-23 ([KI-27](known-issues.md), [vulnerability register](maintenance-plan.md#vulnerability-and-security-operations-loop)). More were found since, in 0.2.0 too, and are fixed in 0.3.0, released on 2026-12-25, and published as ten advisories that day: [KI-29](known-issues.md), [KI-31](known-issues.md), and the others under Security in [0.3.0's section of the changelog](../../CHANGELOG.md#030---2026-12-25). [KI-45 and KI-46](known-issues.md#known-issues), what a flood can still do, are open in every release, each with a workaround; #380 fixes KI-45 on `main`, in no release yet. Dependabot showed no open alert on 2026-12-15, on 2026-12-22 or on 2026-12-24.
- **Exposure:** KI-02 is fixed by #42, KI-13 by #38, KI-15 by #43 and KI-16 by #47 ([closure evidence](known-issues.md#closure-evidence)); the [threat model](threat-model.md#threat-and-treatment-ledger) records the remaining OIDC risks. KI-04 and KI-12 are fixed by #32. A deployment of 0.1.0, and a project made from it, keeps KI-27's vulnerabilities until it takes their fixes, from 0.2.0 or from `main`. A deployment of either release, and a project made from one, keeps what was found in it since until it takes the fixes, from 0.3.0 or from `main`. Neither fixes KI-46, and only `main` fixes KI-45, since #380.
- **Assessment:** the security review of the code against the threat model ran on 2026-12-11 and 2026-12-12, by a coding agent under the Maintainer's supervision, and its record is in the [threat model](threat-model.md#verification-and-security-review) (#132). It found KI-27's four high vulnerabilities and KI-28's six weaknesses. No other security assessment has been run, and no independent one.
- **Intake:** private vulnerability reporting is on. [SECURITY.md](../../SECURITY.md) is published on `main` since #16 merged, on 2026-12-05; it promises no response time, as the maintainer decided on 2026-12-11.
- **Incidents:** none, and no incident is active.

## Acquisition checkpoint

N/A: no acquisition is in scope.

## Completion check

- [x] Current scope, product operating state, and change stage are distinct.
- [x] Each need has timing, a content assessment, and an owner for any gap.
- [x] Next actions and actual boundary decisions are traceable to current evidence.
