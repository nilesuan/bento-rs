# Lifecycle status and next actions

| Field | Value |
|---|---|
| Document ID | DOC-01 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-05 |
| Review trigger | At each boundary below, when the stack changes, and when evidence or ownership changes |
| Related work | [Register](register.md), [delivery plan](delivery-plan.md), [test report](test-report.md), [known issues](known-issues.md), [open pull requests](https://github.com/nilesuan/bento-rs/pulls) |

## Current position

| Field | Current value |
|---|---|
| Tracked scope and baseline | Release 0.1.0: `main` (`0b2231d`) with pull requests #1 to #14, #16 and #17; the code candidate is `c615b15` |
| Parent product operating state | Not live: nothing has been released, and no project has been made from the template |
| Current delivery stage | S5 Build, closing: every pull request is built and passes CI, and review is pending. S6 Verification has started alongside it |
| Active parallel work | S6: the [test report](test-report.md) and [known issues](known-issues.md); S8: the [maintenance plan](maintenance-plan.md), for after the release. Outside the stack: #15, the maintainer's Claude Code workflows, based on `main` |
| Last completed boundary | S1 to S3 for 0.1.0, on 2026-12-04: the maintainer asked for each capability, and the order is the stack ([delivery plan](delivery-plan.md)) |
| Next boundary and target scope | The release decision for 0.1.0: merge #1 to #14, #16 and #17 onto `main`, then tag and release |
| Assessment | Not ready: KI-01, KI-10, KI-11 and the review are open (below) |
| Next review and coordinator | When the maintainer has reviewed the stack; Maintainer |

## Stage position

| Stage | State | Scope and evidence | Remaining action |
|---|---|---|---|
| S1 Discovery | Complete for 0.1.0 | [Product brief](product-brief.md) and [assumptions](assumptions.md). The evidence is the maintainer's own need | Test ASM-07 and ASM-08 with the first project |
| S2 Requirements | Complete for 0.1.0 | [PRD](prd.md) and [nonfunctional requirements](nonfunctional-requirements.md) | Decide the PRD's open questions |
| S3 Planning | Complete for 0.1.0 | [Roadmap](roadmap.md), [delivery plan](delivery-plan.md) and [risks](risks.md) | Agree the release gates and the maintenance schedule |
| S4 Design and build readiness | Complete for 0.1.0 | Each step's design was recorded before or with its build, in [ADRs](../adr/README.md) 0001 to 0022 and [architecture](../architecture.md). The [C4 views](c4.md), [data model](data-model.md), [API contract](api-contract.md) and [threat model](threat-model.md) were written afterwards, in #16 | Review the threat model against the code |
| S5 Build | Active | #1 to #14 and #16, each passing CI; #17's run is on its pull request | The maintainer's review of each pull request |
| S6 Verification and operational readiness | Active | [Test report](test-report.md): passing on `c615b15`, with gaps; [known issues](known-issues.md) | Fix KI-01, KI-10 and KI-11; decide KI-02, KI-04, KI-05 and KI-12 to KI-16; review the security of the stack |
| S7 Launch | Not started | The release is a merge, a tag and a GitHub release ([delivery plan](delivery-plan.md#milestones-and-decisions)) | After S6 |
| S8 Operations | Not started | The [maintenance plan](maintenance-plan.md) is ready to use | After the release |
| S9 Improvement | Not started | The first project's experience ([assumptions](assumptions.md#validation-plan)) | After the first project |
| S10 Retirement | N/A | Not planned | None |

## Documents needed for the next boundary

The boundary is the release decision for 0.1.0. The [register](register.md) holds every document's location; this table assesses only what the decision needs.

| Need and authoritative link | Timing or trigger | Action | Readiness | Gap and owner | Due before |
|---|---|---|---|---|---|
| Scope and acceptance: [PRD](prd.md) | Now | Create | In review | Open questions undecided; Maintainer | 0.1.0 |
| Quality gates: [nonfunctional requirements](nonfunctional-requirements.md) | Now | Create | In review | NFR-08, NFR-11 and NFR-17 rest on review; Maintainer | 0.1.0 |
| Verification evidence: [test report](test-report.md) | Now | Create | In review | T-08, the review of FR-19 and FR-20, not run; Maintainer | 0.1.0 |
| Known issues and decisions: [known issues](known-issues.md) | Now | Create | In review | No decision recorded; Maintainer | 0.1.0 |
| Risks: [risks](risks.md) | Now | Create | In review | No risk accepted yet; Maintainer | 0.1.0 |
| Design: [architecture](../architecture.md), [ADRs](../adr/README.md) | Now | Reuse | Sufficient | None | None |
| Security: [threat model](threat-model.md), [SECURITY.md](../../SECURITY.md) | Now | Create | In review | No security review of the stack, and no response targets; Maintainer | 0.1.0 |
| Release notes: [changelog](../../CHANGELOG.md) | Now | Create | In progress | The release's date and section; Maintainer | 0.1.0 |
| Versioning and release policy | Now | Create | Missing | Undecided ([register](register.md#gaps-and-actions)); Maintainer | 0.1.0 |
| Operations: [build and deployment](build-and-deployment.md), [runbook](runbook.md), [observability plan](observability-plan.md) | Now | Create | In review | None for the template; each project completes its own; Maintainer | 0.1.0 |
| Maintenance: [maintenance plan](maintenance-plan.md) | Later, after the release | Create | In review | The schedule is not agreed; Maintainer | The first maintenance cycle |
| Production readiness, SLOs, incident response, backups | Conditional: a project deploys | N/A for the template | N/A | Each project | That project's launch |

## Blockers and next actions

| Priority | Blocking question or task | Work permitted while open | Completion evidence | Owner | Due |
|---|---|---|---|---|---|
| 1 | The image's runtime base gets no more updates ([KI-01](known-issues.md)) | Review of the stack | A pull request that builds on Debian 13, with CI passing | Maintainer | 0.1.0 |
| 1 | `/graphql` takes any body and batch, and the example secret is accepted ([KI-10, KI-11](known-issues.md)) | Review of the stack | Pull requests with limits and a startup check, with tests | Maintainer | 0.1.0 |
| 2 | Review of #1 to #14, #16 and #17 | Fixes on the stack; the decisions below | Each pull request approved | Maintainer | 0.1.0 |
| 3 | Decisions on KI-02, KI-04, KI-05 and KI-12 to KI-16, and the PRD's open questions | Review | Decisions recorded in [known issues](known-issues.md#risk-decision) and the [PRD](prd.md#open-questions-and-decision) | Maintainer | 0.1.0 |
| 4 | Versioning policy and SECURITY.md's response targets | Review | Both written down | Maintainer | 0.1.0 |
| 5 | Branch protection on `main` ([RISK-09](risks.md)) | Everything | The four existing checks required before the first merge. What changed, which #17 adds, required from #17's merge on: until then no pull request below it reports it | Maintainer | Before the first merge, and again at #17's |

The next actions, in order:
1. Fix KI-01, KI-10 and KI-11, each in a pull request of its own, stacked on #16: #18, #20 and #19. None depends on the review.
2. Review the stack from #1 up, those three included. Turn on branch protection before the first merge.
3. Merge in order ([delivery plan](delivery-plan.md#ordered-work)), and check that the release commit holds the three fixes before tagging.
4. Record the decisions.
5. Tag 0.1.0 and publish its release notes.

DEBT-02, raising the minimum Rust to 1.94.1, can happen at any time ([tech debt](tech-debt.md)).

## Boundary decision and updates

No boundary decision has been recorded for 0.1.0. The [test report](test-report.md#recommendation) recommends a release with conditions; that is a recommendation, not the decision. Record the decision here, with its date and any restrictions, once the maintainer makes it.

This record is maintained by hand. Update it when evidence, ownership, requirements, dependencies or the release state change.

## Agent assistance for this scope

| Field | Current value |
|---|---|
| Assistance boundary | Bounded implementation: a coding agent writes each pull request, and the maintainer reviews and merges it |
| Task, context and implementation baseline | The maintainer's requests; [AGENTS.md](../../AGENTS.md); #1 to #14, #16 and #17 |
| Accountable owner and action authority | Maintainer. The standing authority and its gaps are in [AI-assisted delivery](ai-assisted-delivery.md) |
| Applicable control and evaluation evidence | CI on every pull request; no control stops a merge ([AI-assisted delivery](ai-assisted-delivery.md#enforcement-design)) |
| Latest run, review and handoff | #17, CI that checks only what a change can affect; review pending |
| Next agent-specific action | A separate identity for agents, if "never merge" must be enforced; Maintainer; no date |

## AI evaluation progress

N/A: the template has no AI features.

## Measurement and AI security progress

The telemetry is defined and was exercised by hand in #10 ([observability plan](observability-plan.md), [test report](test-report.md), T-10). There is no deployment, so no alert or runbook has been exercised. AI security is N/A: there are no AI features.

## Cybersecurity and incident readiness

- **Assets and controls:** the [threat model](threat-model.md).
- **Vulnerabilities:** no report has come in. Dependabot shows no alert on `main` ([maintenance plan](maintenance-plan.md#vulnerability-and-security-operations-loop)).
- **Exposure:** KI-01, KI-02, KI-04 and KI-10 to KI-13 are open, with no exception granted.
- **Assessment:** no security assessment has been run.
- **Intake:** private vulnerability reporting is on. [SECURITY.md](../../SECURITY.md) is published once #16 merges.
- **Incidents:** none, and no incident is active.

## Acquisition checkpoint

N/A: no acquisition is in scope.

## Completion check

- [x] Current scope, product operating state, and change stage are distinct.
- [x] Each need has timing, a content assessment, and an owner for any gap.
- [x] Next actions and actual boundary decisions are traceable to current evidence.
