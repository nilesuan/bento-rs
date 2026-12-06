# Lifecycle status and next actions

| Field | Value |
|---|---|
| Document ID | DOC-01 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-06 |
| Review trigger | At each boundary below, when the stack changes, and when evidence or ownership changes |
| Related work | [Register](register.md), [delivery plan](delivery-plan.md), [test report](test-report.md), [known issues](known-issues.md), [open pull requests](https://github.com/nilesuan/bento-rs/pulls) |

## Current position

| Field | Current value |
|---|---|
| Tracked scope and baseline | Release 0.1.0: `main`, which holds the whole stack of the [delivery plan](delivery-plan.md#ordered-work) since 2026-12-05 (`ce0be9a`), and was at `50c9b32` on 2026-12-06, with all but two of the fixes decided that day; the candidate is `main` once those two, #36 (KI-14) and #47 (KI-16), merge |
| Parent product operating state | Not live: nothing has been released, and no project has been made from the template |
| Current delivery stage | S5 Build: the stack was merged into `main` on 2026-12-05, and CI passes there. Reopened on 2026-12-06 for the fixes decided that day ([below](#blockers-and-next-actions)). S6 Verification is under way |
| Active parallel work | S5: #36 and #47, the last of the fixes decided on 2026-12-06. S6: the [test report](test-report.md) and [known issues](known-issues.md); S8: the [maintenance plan](maintenance-plan.md), for after the release. #15 and #31, the Claude Code workflows, are merged |
| Last completed boundary | S1 to S3 for 0.1.0, on 2026-12-04: the maintainer asked for each capability, and the order is the stack ([delivery plan](delivery-plan.md)) |
| Next boundary and target scope | The release decision for 0.1.0: the fixes decided on 2026-12-06, the remaining known issue decisions, the security review and the requirements' reviews, then tag and release |
| Assessment | Not ready: the fixes for KI-14 and KI-16, the security review, the requirements' reviews and SECURITY.md's response targets are open (below). KI-06 to KI-09 and KI-17 to KI-20 still need recorded decisions; the versioning policy was recorded on 2026-12-06 |
| Next review and coordinator | When the maintainer has reviewed the stack; Maintainer |

## Stage position

| Stage | State | Scope and evidence | Remaining action |
|---|---|---|---|
| S1 Discovery | Complete for 0.1.0 | [Product brief](product-brief.md) and [assumptions](assumptions.md). The evidence is the maintainer's own need | Test ASM-07 and ASM-08 with the first project |
| S2 Requirements | Complete for 0.1.0 | [PRD](prd.md) and [nonfunctional requirements](nonfunctional-requirements.md). The open questions were decided on 2026-12-06 | None |
| S3 Planning | Complete for 0.1.0 | [Roadmap](roadmap.md), [delivery plan](delivery-plan.md) and [risks](risks.md) | Agree the release gates and the maintenance schedule |
| S4 Design and build readiness | Complete for 0.1.0 | Each step's design was recorded before or with its build, in the [ADRs](../adr/README.md) and [architecture](../architecture.md). The [C4 views](c4.md), [data model](data-model.md), [API contract](api-contract.md) and [threat model](threat-model.md) were written afterwards, in #16 | Review the threat model against the code |
| S5 Build | Active | The stack, each pull request with its own CI run, merged on 2026-12-05 ([delivery plan](delivery-plan.md#ordered-work)). Since 2026-12-06, the fixes decided that day: all but #36 and #47 have merged, each passing CI on `main` ([test report](test-report.md#ci-runs-on-main-since-the-stack)) | Merge #36 and #47 once their CI and review pass |
| S6 Verification and operational readiness | Active | [Test report](test-report.md): passing on `c615b15`, with gaps; CI passes on `main` at each merge since, the last on `50c9b32` in run [47618145960](https://github.com/nilesuan/bento-rs/actions/runs/47618145960), and the report's other checks have not run again on `main`. [Known issues](known-issues.md): of those decided on 2026-12-06, KI-02, KI-03, KI-05, KI-13 and KI-15 are fixed, and KI-14 and KI-16 are in progress | Run the test report again on the candidate once the fixes merge; review the security of the stack |
| S7 Launch | Not started | The release is a merge, a tag and a GitHub release ([delivery plan](delivery-plan.md#milestones-and-decisions)) | After S6 |
| S8 Operations | Not started | The [maintenance plan](maintenance-plan.md) is ready to use | After the release |
| S9 Improvement | Not started | The first project's experience ([assumptions](assumptions.md#validation-plan)) | After the first project |
| S10 Retirement | N/A | Not planned | None |

## Documents needed for the next boundary

The boundary is the release decision for 0.1.0. The [register](register.md) holds every document's location; this table assesses only what the decision needs.

| Need and authoritative link | Timing or trigger | Action | Readiness | Gap and owner | Due before |
|---|---|---|---|---|---|
| Scope and acceptance: [PRD](prd.md) | Now | Create | In review | None: the open questions were decided on 2026-12-06 | 0.1.0 |
| Quality gates: [nonfunctional requirements](nonfunctional-requirements.md) | Now | Create | In review | NFR-08, NFR-11 and NFR-17 rest on review; Maintainer | 0.1.0 |
| Verification evidence: [test report](test-report.md) | Now | Create | In review | T-08, the review of FR-19 and FR-20, not run; Maintainer | 0.1.0 |
| Known issues and decisions: [known issues](known-issues.md) | Now | Create | In review | Decisions recorded on 2026-12-06; the fixes for KI-14 and KI-16 are in progress; Maintainer | 0.1.0 |
| Risks: [risks](risks.md) | Now | Create | In review | No risk accepted yet; Maintainer | 0.1.0 |
| Design: [architecture](../architecture.md), [ADRs](../adr/README.md) | Now | Reuse | Sufficient | None | None |
| Security: [threat model](threat-model.md), [SECURITY.md](../../SECURITY.md) | Now | Create | In review | No security review of the stack, and no response targets; Maintainer | 0.1.0 |
| Release notes: [changelog](../../CHANGELOG.md) | Now | Create | In progress | The release's date and section; Maintainer | 0.1.0 |
| Versioning and release policy: [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md), [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md) | Now | Create | Sufficient | None | None |
| Operations: [build and deployment](build-and-deployment.md), [runbook](runbook.md), [observability plan](observability-plan.md) | Now | Create | In review | None for the template; each project completes its own; Maintainer | 0.1.0 |
| Maintenance: [maintenance plan](maintenance-plan.md) | Later, after the release | Create | In review | The schedule is not agreed; Maintainer | The first maintenance cycle |
| Production readiness, SLOs, incident response, backups | Conditional: a project deploys | N/A for the template | N/A | Each project | That project's launch |

## Blockers and next actions

| Priority | Blocking question or task | Work permitted while open | Completion evidence | Owner | Due |
|---|---|---|---|---|---|
| 1 | Security review of the stack, against the [threat model](threat-model.md) ([register](register.md)) | Everything but the tag | Its findings recorded, and each fixed or accepted | Maintainer | 0.1.0 |
| 2 | The reviews that requirements rest on: T-08, of FR-19 and FR-20 ([test report](test-report.md)), and those of NFR-08, NFR-11 and NFR-17 ([nonfunctional requirements](nonfunctional-requirements.md)) | Everything but the tag | Each review passes, recorded where its requirement is; or a failure is accepted in the [boundary decision](#boundary-decision-and-updates), with its date and any restrictions | Maintainer | 0.1.0 |
| 3 | The fixes decided on 2026-12-06: KI-02, KI-03, KI-05 and KI-13 to KI-16, and the PRD's questions decided for 0.1.0 ([known issues](known-issues.md#risk-decision), [PRD](prd.md#open-questions-and-decision)). All but #36 (KI-14) and #47 (KI-16) have merged | Review | Each fix merged and verified, with its commit, CI run and date in the [closure evidence](known-issues.md#closure-evidence) | Maintainer | 0.1.0 |
| 4 | SECURITY.md's response targets. The versioning policy is done: [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md) | Review | Written down | Maintainer | 0.1.0 |
| 5 | Decisions on the other open known issues, KI-06 to KI-09 and KI-17 to KI-20. Their targets in the [table](known-issues.md#known-issues) are proposals; a release needs each decided ([delivery plan](delivery-plan.md#ready-and-done)) | Review | Each decision recorded under [Risk decision](known-issues.md#risk-decision), with [closure evidence](known-issues.md#closure-evidence) for any fix required before 0.1.0 | Maintainer | 0.1.0 |

Done on 2026-12-05: the stack is merged into `main` (`ce0be9a`), with the fixes for KI-01 (#18), KI-11 (#19), KI-10 (#20), KI-21 (#30), KI-04 and KI-12 (#32), and an image whose scan passes (#33); `main` requires CI's six checks ([RISK-09](risks.md)). No pull request carries an approving review on GitHub: the maintainer merged after the review of #1 and its fixes.

Done on 2026-12-06: the maintainer decided KI-02, KI-03, KI-05 and KI-13 to KI-16, fix each before 0.1.0, and every open question of the PRD, all for 0.1.0 except moving the email outbox onto the jobs module and the new telemetry, deferred to 0.2.0 ([known issues](known-issues.md#risk-decision), [PRD](prd.md#open-questions-and-decision)). The versioning policy is [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md), and what the API promises its clients [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md).

Merged on 2026-12-06, each passing CI on `main` ([test report](test-report.md#ci-runs-on-main-since-the-stack)): #46, the warning at each start with the `log` mail transport (KI-12); #41, CORS (KI-03); #40, problem details for every error; #35, the decisions and ADRs 0036 and 0037; #37, retention (KI-05, [ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)); #43, records of changes to access (KI-15, [ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)); #39, GraphQL's `Int`, which makes five fields nullable; #38, only confirmed provider addresses (KI-13, [ADR 0043](../adr/0043-only-confirmed-provider-addresses.md)); #45, the commands that run without the provider or RabbitMQ; #42, attempt limits (KI-02, [ADR 0038](../adr/0038-limit-attempts.md)); and #44, draining, the workers' probes and the build's commit ([ADR 0044](../adr/0044-drain-probe-workers-and-name-the-commit.md)). #34, which records that the stack is on `main`, merged at 22:57 UTC on 2026-12-05.

The next actions, in order:
1. Merge #36 (KI-14) and #47 (KI-16), the last of the fixes decided on 2026-12-06, and record their closure evidence.
2. Run the security review of the stack against the [threat model](threat-model.md), fixes included, and fix or accept what it finds ([register](register.md)).
3. Run the reviews that requirements rest on: T-08, of FR-19 and FR-20, and those of NFR-08, NFR-11 and NFR-17, and run the test report again on the candidate. Each must pass, or its failure be accepted in the boundary decision, before the tag.
4. Write SECURITY.md's response targets and record the decisions for KI-06 to KI-09 and KI-17 to KI-20. Merge any fix a decision requires before 0.1.0 and record its closure evidence. If a fix changes the candidate, repeat steps 2 and 3 on the new candidate before tagging.
5. Tag 0.1.0 and publish its release notes.

DEBT-02 is done in #21: the minimum Rust is 1.94.1, and the AWS SDK crates are at their newest releases ([ADR 0023](../adr/0023-minimum-rust-1-94-1.md)).

## Boundary decision and updates

No boundary decision has been recorded for 0.1.0. The [test report](test-report.md#recommendation) recommends a release with conditions; that is a recommendation, not the decision. Record the decision here, with its date and any restrictions, once the maintainer makes it.

This record is maintained by hand. Update it when evidence, ownership, requirements, dependencies or the release state change.

## Agent assistance for this scope

| Field | Current value |
|---|---|
| Assistance boundary | Bounded implementation: a coding agent writes each pull request, and the maintainer reviews and merges it |
| Task, context and implementation baseline | The maintainer's requests; [AGENTS.md](../../AGENTS.md); the stack's pull requests |
| Accountable owner and action authority | Maintainer. The standing authority and its gaps are in [AI-assisted delivery](ai-assisted-delivery.md) |
| Applicable control and evaluation evidence | CI on every pull request; no control stops a merge ([AI-assisted delivery](ai-assisted-delivery.md#enforcement-design)) |
| Latest run, review and handoff | The fixes decided on 2026-12-06, each written by a coding agent in a pull request of its own: all but #36 and #47 merged that day, each with its CI run on `main` in the [test report](test-report.md#ci-runs-on-main-since-the-stack). #36 and #47 are in review |
| Next agent-specific action | A separate identity for agents, if "never merge" must be enforced; Maintainer; no date |

## AI evaluation progress

N/A: the template has no AI features.

## Measurement and AI security progress

The telemetry is defined and was exercised by hand in #10 ([observability plan](observability-plan.md), [test report](test-report.md), T-10). There is no deployment, so no alert or runbook has been exercised. AI security is N/A: there are no AI features.

## Cybersecurity and incident readiness

- **Assets and controls:** the [threat model](threat-model.md).
- **Vulnerabilities:** no report has come in. Dependabot shows no alert on `main` ([maintenance plan](maintenance-plan.md#vulnerability-and-security-operations-loop)).
- **Exposure:** KI-02 is fixed by #42, KI-13 by #38 and KI-15 by #43 ([closure evidence](known-issues.md#closure-evidence)); the [threat model](threat-model.md#threat-and-treatment-ledger) records the remaining OIDC risks. KI-04 and KI-12 are fixed by #32.
- **Assessment:** no security assessment has been run.
- **Intake:** private vulnerability reporting is on. [SECURITY.md](../../SECURITY.md) is published on `main` since #16 merged, on 2026-12-05; it promises no response time yet.
- **Incidents:** none, and no incident is active.

## Acquisition checkpoint

N/A: no acquisition is in scope.

## Completion check

- [x] Current scope, product operating state, and change stage are distinct.
- [x] Each need has timing, a content assessment, and an owner for any gap.
- [x] Next actions and actual boundary decisions are traceable to current evidence.
