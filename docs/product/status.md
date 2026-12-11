# Lifecycle status and next actions

| Field | Value |
|---|---|
| Document ID | DOC-01 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-11 |
| Review trigger | At each boundary below, when the stack changes, and when evidence or ownership changes |
| Related work | [Register](register.md), [delivery plan](delivery-plan.md), [test report](test-report.md), [known issues](known-issues.md), [open pull requests](https://github.com/nilesuan/bento-rs/pulls) |

## Current position

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:d5d350d0f458348eebeff8370b57bcdaf4156ec52ddca35c835ca2ba2b7ba1ca -->

| Field | Current value |
|---|---|
| Tracked scope and baseline | Release 0.1.0: `main`, which holds the whole stack of the [delivery plan](delivery-plan.md#ordered-work) since 2026-12-05 (`ce0be9a`), and every fix decided on 2026-12-05 since `f437cd4`, on 2026-12-06; the candidate is `main` |
| Parent product operating state | Not live: nothing has been released, and no project has been made from the template |
| Current delivery stage | S7 Launch: on 2026-12-11 the maintainer decided to release 0.1.0 with conditions ([below](#boundary-decision-and-updates)). S6 Verification closed with them: the stack was merged into `main` on 2026-12-05, and the fixes decided on 2026-12-05 by the end of 2026-12-06; CI passes there |
| Active parallel work | S6: the [test report](test-report.md) and [known issues](known-issues.md); S8: the [maintenance plan](maintenance-plan.md), for after the release. #15 and #31, the Claude Code workflows, are merged |
| Last completed boundary | S1 to S3 for 0.1.0, on 2026-12-04: the maintainer asked for each capability, and the order is the stack ([delivery plan](delivery-plan.md)) |
| Next boundary and target scope | The release of 0.1.0: pass push CI on the candidate commit on `main` and record the pre-release reviews, then tag it `v0.1.0`. Publish the GitHub release once the tag’s image workflow succeeds |
| Assessment | Ready with conditions, as the maintainer decided on 2026-12-11: the security review and the reviews of T-08, NFR-08, NFR-11 and NFR-17 did not run, and are accepted for 0.1.0 ([below](#boundary-decision-and-updates)) |
| Next review and coordinator | Once 0.1.0 is tagged and published; Maintainer |

<!-- /coderabbit-ai-generated:v1 -->

## Stage position

| Stage | State | Scope and evidence | Remaining action |
|---|---|---|---|
| S1 Discovery | Complete for 0.1.0 | [Product brief](product-brief.md) and [assumptions](assumptions.md). The evidence is the maintainer's own need | Test ASM-07 and ASM-08 with the first project |
| S2 Requirements | Complete for 0.1.0 | [PRD](prd.md) and [nonfunctional requirements](nonfunctional-requirements.md). The open questions were decided on 2026-12-05 | None |
| S3 Planning | Complete for 0.1.0 | [Roadmap](roadmap.md), [delivery plan](delivery-plan.md) and [risks](risks.md) | Agree the release gates and the maintenance schedule |
| S4 Design and build readiness | Complete for 0.1.0 | Each step's design was recorded before or with its build, in the [ADRs](../adr/README.md) and [architecture](../architecture.md). The [C4 views](c4.md), [data model](data-model.md), [API contract](api-contract.md) and [threat model](threat-model.md) were written afterwards, in #16 | Review the threat model against the code |
| S5 Build | Complete for 0.1.0 | The stack, each pull request with its own CI run, merged on 2026-12-05 ([delivery plan](delivery-plan.md#ordered-work)). The fixes decided on 2026-12-05 merged on 2026-12-06, each passing CI on `main` ([test report](test-report.md#ci-runs-on-main-since-the-stack)) | A fix, if the security review or a decision on another known issue calls for one |
| S6 Verification and operational readiness | Complete for 0.1.0, with conditions, on 2026-12-11 | [Test report](test-report.md): passing on `c615b15`, with gaps; the push run of `ci.yml` on `main` passed at each merge since, except on `de152b8`, whose image scan failed ([48251622126](https://github.com/nilesuan/bento-rs/actions/runs/48251622126), [KI-25](known-issues.md)), and on `bfd8afc`, whose Dependencies job failed ([48446664158](https://github.com/nilesuan/bento-rs/actions/runs/48446664158)). The last before the release decision passed, on `a349dc5`, in run [48833479604](https://github.com/nilesuan/bento-rs/actions/runs/48833479604), and the report's other checks have not run again on `main`. [Known issues](known-issues.md): those decided on 2026-12-05 are fixed, and the rest were decided on 2026-12-11 | The reviews accepted as NOT RUN, each in its issue: #132, #133, #134, #135 and #136 |
| S7 Launch | Active since 2026-12-11 | The release is a merge, a tag and a GitHub release ([delivery plan](delivery-plan.md#milestones-and-decisions)). The decision is recorded [below](#boundary-decision-and-updates) | Tag `v0.1.0`, publish its image and its GitHub release, then record them here |
| S8 Operations | Not started | The [maintenance plan](maintenance-plan.md) is ready to use | After the release |
| S9 Improvement | Not started | The first project's experience ([assumptions](assumptions.md#validation-plan)) | After the first project |
| S10 Retirement | N/A | Not planned | None |

## Documents needed for the next boundary

The boundary is the release decision for 0.1.0. The [register](register.md) holds every document's location; this table assesses only what the decision needs.

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:84c4e64bf67f7e431f3266e4fe453955d0ca761c03138ffb5726c3284d4a9747 -->

| Need and authoritative link | Timing or trigger | Action | Readiness | Gap and owner | Due before |
|---|---|---|---|---|---|
| Scope and acceptance: [PRD](prd.md) | Now | Create | In review | None: the open questions were decided on 2026-12-05 | 0.1.0 |
| Quality gates: [nonfunctional requirements](nonfunctional-requirements.md) | Now | Create | In review | NFR-08, NFR-11 and NFR-17 rest on review, NOT RUN and accepted for 0.1.0 (#134, #135, #136); Maintainer | Not set |
| Verification evidence: [test report](test-report.md) | Now | Create | In review | T-08, the review of FR-19 and FR-20, NOT RUN and accepted for 0.1.0 (#133); Maintainer | Not set |
| Known issues and decisions: [known issues](known-issues.md) | Now | Create | Sufficient | None: KI-06 to KI-09 and KI-17 to KI-20 were decided on 2026-12-11 | None |
| Risks: [risks](risks.md) | Now | Create | In review | No risk accepted: RISK-01, RISK-04, RISK-06, RISK-07, RISK-08 and RISK-10 stay open ([decision](#boundary-decision-and-updates)); Maintainer | Not set |
| Design: [architecture](../architecture.md), [ADRs](../adr/README.md) | Now | Reuse | Sufficient | None | None |
| Security: [threat model](threat-model.md), [SECURITY.md](../../SECURITY.md) | Now | Create | In review | No security review of the stack: NOT RUN and accepted for 0.1.0 (#132). No response time is promised, as the maintainer decided on 2026-12-11; Maintainer | Not set |
| Release notes: [changelog](../../CHANGELOG.md) | Now | Create | Sufficient | The 0.1.0 section is ready; record the release date after tagging | None |
| Versioning and release policy: [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md), [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md) | Now | Create | Sufficient | None | None |
| Operations: [build and deployment](build-and-deployment.md), [runbook](runbook.md), [observability plan](observability-plan.md) | Now | Create | In review | None for the template; each project completes its own; Maintainer | 0.1.0 |
| Maintenance: [maintenance plan](maintenance-plan.md) | Later, after the release | Create | In review | The schedule is not agreed; Maintainer | The first maintenance cycle |
| Production readiness, SLOs, incident response, backups | Conditional: a project deploys | N/A for the template | N/A | Each project | That project's launch |

<!-- /coderabbit-ai-generated:v1 -->

## Blockers and next actions

| Priority | Blocking question or task | Work permitted while open | Completion evidence | Owner | Due |
|---|---|---|---|---|---|
| 1 | Accepted as NOT RUN for 0.1.0 on 2026-12-11: the security review of the stack, against the [threat model](threat-model.md) ([register](register.md)). It follows in #132 | Everything | Its findings recorded, and each fixed or accepted | Maintainer | Not set |
| 2 | Accepted as NOT RUN for 0.1.0 on 2026-12-11: the reviews that requirements rest on, T-08, of FR-19 and FR-20 ([test report](test-report.md)), and those of NFR-08, NFR-11 and NFR-17 ([nonfunctional requirements](nonfunctional-requirements.md)). Each follows in its issue: #133, #134, #135 and #136 | Everything | Each review passes, recorded where its requirement is; or a failure is accepted, with its date | Maintainer | Not set |
| 3 | Done on 2026-12-06: the fixes decided on 2026-12-05, KI-02, KI-03, KI-05 and KI-13 to KI-16, and the PRD's questions decided for 0.1.0 ([known issues](known-issues.md#risk-decision), [PRD](prd.md#open-questions-and-decision)) | Review | Each fix merged and verified, with its commit, CI run and date in the [closure evidence](known-issues.md#closure-evidence) | Maintainer | 0.1.0 |
| 4 | Done on 2026-12-11: SECURITY.md's response targets. It promises no response time, as the maintainer decided. The versioning policy is done: [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md) | Review | Written down | Maintainer | 0.1.0 |
| 5 | Done on 2026-12-11: decisions on the other open known issues, KI-06 to KI-09 and KI-17 to KI-20, each as its row proposed ([known issues](known-issues.md#ki-06-to-ki-09-and-ki-17-to-ki-20)). None calls for a fix before 0.1.0 | Review | Each decision recorded under [Risk decision](known-issues.md#risk-decision), with [closure evidence](known-issues.md#closure-evidence) for any fix required before 0.1.0 | Maintainer | 0.1.0 |

Done on 2026-12-05: the stack is merged into `main` (`ce0be9a`), with the fixes for KI-01 (#18), KI-11 (#19), KI-10 (#20), KI-21 (#30), KI-04 and KI-12 (#32), and an image whose scan passes (#33); `main` required CI's six checks, and since 2026-12-07 the eleven of the tiers ([RISK-09](risks.md)). No pull request carries an approving review on GitHub: the maintainer merged after the review of #1 and its fixes.

Done on 2026-12-05: the maintainer decided KI-02, KI-03, KI-05 and KI-13 to KI-16, fix each before 0.1.0, and every open question of the PRD, all for 0.1.0 except moving the email outbox onto the jobs module and the new telemetry, deferred to 0.2.0 ([known issues](known-issues.md#risk-decision), [PRD](prd.md#open-questions-and-decision)). The versioning policy is [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md), and what the API promises its clients [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md).

Merged on 2026-12-06, each passing CI on `main` ([test report](test-report.md#ci-runs-on-main-since-the-stack)): #46, the warning at each start with the `log` mail transport (KI-12); #41, CORS (KI-03); #40, problem details for every error; #35, the decisions and ADRs 0036 and 0037; #37, retention (KI-05, [ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)); #43, records of changes to access (KI-15, [ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)); #39, GraphQL's `Int`, which makes five fields nullable; #38, only confirmed provider addresses (KI-13, [ADR 0043](../adr/0043-only-confirmed-provider-addresses.md)); #45, the commands that run without the provider or RabbitMQ; #42, attempt limits (KI-02, [ADR 0038](../adr/0038-limit-attempts.md)); #44, draining, the workers' probes and the build's commit ([ADR 0044](../adr/0044-drain-probe-workers-and-name-the-commit.md)); #36, a newer release's jobs and built-ins that an older one leaves (KI-14, [ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)); #47, erasing a user in every module (KI-16, [ADR 0042](../adr/0042-erase-a-user-in-every-module.md)); and #48, the roadmap's plan for the OpenAPI document (KI-08). #34, which records that the stack is on `main`, merged at 22:57 UTC on 2026-12-05.
<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:be5904daa2eb56de54e504c8aa339c0cc0789375646e4707b0748345b3917932 -->

The next actions, in order:
1. Merge the release decision into `main` and wait for the push run of `ci.yml` on that commit to pass ([release gates](delivery-plan.md#ready-and-done)).
2. Before tagging, complete the reviews in the [maintenance schedule](maintenance-plan.md#maintenance-schedule) and record their results:
   - Review Dependabot alerts and updates for dependencies and images, and run `cargo deny --locked check` against the candidate's `Cargo.lock`. Record the result with the candidate commit and UTC date. Put any updates in a pull request with passing CI, and use the resulting commit on `main` as the candidate once its push CI passes.
   - Review repository collaborators, ruleset bypass lists and agent credentials; revoke unused tokens. Confirm GitHub private vulnerability reporting is enabled. Record the date and outcome of each check here, including any already completed for this release.
3. Tag the qualified commit `v0.1.0` and wait for its [Release image workflow](../../.github/workflows/release.yml) to succeed before publishing the GitHub release. If it fails, hold publication, fix the cause and rerun on the tag. If the fix needs a different commit, follow the [procedure for giving up the failed tag](build-and-deployment.md#deployment-procedure) and qualify the new commit before tagging it. Use the changelog's 0.1.0 section as the GitHub release notes.
4. Record the actual release date in the changelog after tagging. Record the release here: the tag, the image's digest, the runs and the date.
5. Run the reviews that 0.1.0 shipped without, each in its issue: #132, #133, #134, #135 and #136.

<!-- /coderabbit-ai-generated:v1 -->

DEBT-02 is done in #21: the minimum Rust is 1.94.1, and the AWS SDK crates are at their newest releases ([ADR 0023](../adr/0023-minimum-rust-1-94-1.md)).

## Boundary decision and updates

**Release 0.1.0, with conditions: decided by the maintainer on 2026-12-11.** The [test report](test-report.md#recommendation) recommended a release with conditions. The decision:
<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:63ca75ddb6a7e7670eb771b600d4fbf454d0bec79b7f686302dca97898b0ab5e -->

- **The release:** tag the candidate commit on `main` that holds this decision after its push run of `ci.yml` passes and the pre-release reviews are recorded, as described in the [next actions](#blockers-and-next-actions).

<!-- /coderabbit-ai-generated:v1 -->
- **Not run, and accepted for 0.1.0:**
  - the security review of the stack, against the [threat model](threat-model.md) (#132);
  - the reviews that FR-19 and FR-20 (T-08, #133), NFR-08 (#134), NFR-11 (#135) and NFR-17 (#136) rest on;
  - the test report's checks that CI does not run, which were not run again on the candidate: their evidence stays as the [test report](test-report.md) records it;
  - a security test, such as a penetration test, which the [register](register.md) had due before 0.1.0.

  Each stays NOT RUN where its evidence lives. The changelog's section names the reviews.
- **Known issues:** KI-06 to KI-09 and KI-17 to KI-20, each decided as its row proposed ([known issues](known-issues.md#ki-06-to-ki-09-and-ki-17-to-ki-20)).
- **SECURITY.md's response targets:** none. It promises no response time, and stays as it is.
- **Risks:** none is accepted. RISK-01, RISK-04, RISK-06, RISK-07, RISK-08 and RISK-10 stay open ([risks](risks.md)).

This record is maintained by hand. Update it when evidence, ownership, requirements, dependencies or the release state change.

## Agent assistance for this scope

| Field | Current value |
|---|---|
| Assistance boundary | Bounded implementation: a coding agent writes each pull request, and the maintainer reviews and merges it |
| Task, context and implementation baseline | The maintainer's requests; [AGENTS.md](../../AGENTS.md); the stack's pull requests |
| Accountable owner and action authority | Maintainer. The standing authority and its gaps are in [AI-assisted delivery](ai-assisted-delivery.md) |
| Applicable control and evaluation evidence | CI on every pull request; no control stops a merge ([AI-assisted delivery](ai-assisted-delivery.md#enforcement-design)) |
| Latest run, review and handoff | The fixes decided on 2026-12-05, each written by a coding agent in a pull request of its own, merged on 2026-12-06, each with its CI run on `main` in the [test report](test-report.md#ci-runs-on-main-since-the-stack) |
| Next agent-specific action | A separate identity for agents, if "never merge" must be enforced; Maintainer; no date |

## AI evaluation progress

N/A: the template has no AI features.

## Measurement and AI security progress

The telemetry is defined and was exercised by hand in #10 ([observability plan](observability-plan.md), [test report](test-report.md), T-10). There is no deployment, so no alert or runbook has been exercised. AI security is N/A: there are no AI features.

## Cybersecurity and incident readiness

- **Assets and controls:** the [threat model](threat-model.md).
- **Vulnerabilities:** no report has come in. Dependabot shows no alert on `main` ([maintenance plan](maintenance-plan.md#vulnerability-and-security-operations-loop)).
- **Exposure:** KI-02 is fixed by #42, KI-13 by #38, KI-15 by #43 and KI-16 by #47 ([closure evidence](known-issues.md#closure-evidence)); the [threat model](threat-model.md#threat-and-treatment-ledger) records the remaining OIDC risks. KI-04 and KI-12 are fixed by #32.
- **Assessment:** no security assessment has been run.
- **Intake:** private vulnerability reporting is on. [SECURITY.md](../../SECURITY.md) is published on `main` since #16 merged, on 2026-12-05; it promises no response time, as the maintainer decided on 2026-12-11.
- **Incidents:** none, and no incident is active.

## Acquisition checkpoint

N/A: no acquisition is in scope.

## Completion check

- [x] Current scope, product operating state, and change stage are distinct.
- [x] Each need has timing, a content assessment, and an owner for any gap.
- [x] Next actions and actual boundary decisions are traceable to current evidence.
