# Document register

| Field | Value |
|---|---|
| Document ID | DOC-02 |
| Product or service | Bento, the Rust API framework |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-30 |
| Review trigger | When a document, owner, scope or authoritative location changes |
| Related work | [Status](status.md), [docs index](../README.md), [AGENTS.md](../../AGENTS.md) |

## Product and scope

- **Product and lifecycle stage:** Bento, a framework for Rust APIs. 0.1.0 was released on 2026-12-11, with conditions, and no project has been built on it yet. 0.2.0, with the fixes for five vulnerabilities of 0.1.0, was released on 2026-12-23. 0.3.0, with every change since, the fixes of what was found in 0.2.0 among them, but for KI-45 and KI-46, which are open in it ([known issues](known-issues.md#known-issues)), was released on 2026-12-25 ([status](status.md)). 0.4.0, with every change since, #380's and #381's fixes of those two among them, and the change by which a project's modules plug in, with a file for each, and no edit to Bento's own code ([ADR 0134](../adr/0134-plug-modules-in-through-one-trait.md)), was released on 2026-12-27, as the maintainer proposed on 2026-12-26 ([status](status.md)). 0.5.0, with every change since, the first release that a project can take as packages, was released on 2026-12-31, as the maintainer asked on 2026-12-29 ([status](status.md)).
- **Documentation coordinator:** Maintainer.
- **Shared terms and naming:**
  - Terms are defined in the [glossary](../glossary.md), and explained in [architecture.md](../architecture.md) and [conventions.md](../conventions.md).
  - Product documents live in `docs/product/`, with IDs DOC-01 onwards.
  - Requirements are FR-nn and NFR-nn, assumptions ASM-nn, risks RISK-nn, dependencies DEP-nn, known issues KI-nn and debt DEBT-nn.
- **Access policy for sensitive documents:** none of these documents is sensitive, since the repository is public. Vulnerability reports stay in GitHub's private advisories ([SECURITY.md](../../SECURITY.md)).

The documents describe Bento itself. A project that is a copy of this repository starts with a copy of them, which the [guide](../guides/new-project.md#5-make-it-yours) says to take over or delete. One that `cargo bento new` makes has none of them.

## Register

Every document here is owned by the Maintainer, and was last reviewed on 2026-12-04 or since, as its own header records.

| ID | Document or family | Authoritative location | Status | Audience | Next review |
|---|---|---|---|---|---|
| DOC-01 | Lifecycle status | [status.md](status.md) | Draft | Maintainer | At each boundary |
| DOC-02 | Document register | This file | Draft | Maintainer | When a document changes |
| DOC-03 | Product brief | [product-brief.md](product-brief.md) | Draft | Maintainer, adopters | The decision to publish the first packages |
| DOC-04 | Assumptions log | [assumptions.md](assumptions.md) | Draft | Maintainer | Each release, and the first project |
| DOC-05 | Product requirements | [prd.md](prd.md) | Draft | Maintainer, contributors | When scope changes |
| DOC-06 | Nonfunctional requirements | [nonfunctional-requirements.md](nonfunctional-requirements.md) | Draft | Maintainer, contributors | When a gate changes |
| DOC-07 | Roadmap | [roadmap.md](roadmap.md) | Draft | Maintainer, adopters | Each release |
| DOC-08 | Delivery plan, with the release gates and the definition of ready | [delivery-plan.md](delivery-plan.md) | Draft | Maintainer | When the stack changes |
| DOC-09 | Risk and dependency register | [risks.md](risks.md) | Draft | Maintainer | Each release |
| DOC-10 | Architecture views (C4) | [c4.md](c4.md) | Draft | Contributors, operators | When a module, adapter or container changes |
| DOC-11 | Data model | [data-model.md](data-model.md) | Draft | Contributors | With each migration |
| DOC-12 | API contract | [api-contract.md](api-contract.md), with [schema.graphql](../../server/schema.graphql) as the GraphQL source | Draft | Client developers | When a route, type or error code changes |
| DOC-13 | Threat model, with the security design | [threat-model.md](threat-model.md) | Draft | Maintainer, reviewers | Each release, and each change to authentication, authorization or an external service |
| DOC-14 | Privacy and data lifecycle | [privacy.md](privacy.md) | Draft | Maintainer, projects | When personal data changes |
| DOC-15 | Build and deployment, with the delivery pipeline | [build-and-deployment.md](build-and-deployment.md) | Draft | Operators | When the image, CI or configuration changes |
| DOC-16 | Observability plan | [observability-plan.md](observability-plan.md) | Draft | Operators | When telemetry changes |
| DOC-17 | Runbook | [runbook.md](runbook.md) | Draft | Operators | When an operation changes |
| DOC-18 | Test report | [test-report.md](test-report.md) | Draft | Maintainer | When the candidate changes |
| DOC-19 | Known issues and risk acceptance | [known-issues.md](known-issues.md) | Draft | Maintainer, adopters | The release decision |
| DOC-20 | Maintenance plan, with the vulnerability operations and supply chain | [maintenance-plan.md](maintenance-plan.md) | Draft | Maintainer | Each release |
| DOC-21 | Technical debt register | [tech-debt.md](tech-debt.md) | Draft | Maintainer | Each release |
| DOC-22 | AI-assisted delivery: authority, controls, review, context | [ai-assisted-delivery.md](ai-assisted-delivery.md) | Draft | Maintainer | When an agent's access or tools change |
| DOC-23 | Vulnerability disclosure policy | [SECURITY.md](../../SECURITY.md), public copy; its internal record is in the [maintenance plan](maintenance-plan.md#vulnerability-and-security-operations-loop) | Published on `main` since #16 merged, on 2026-12-05 | Reporters | Each release |
| DOC-24 | Release notes | [CHANGELOG.md](../../CHANGELOG.md) | Unreleased section | Adopters | Each release |
| DOC-25 | Architecture description | [architecture.md](../architecture.md) | Current | Contributors, agents | With each design change |
| DOC-26 | Decision records | [adr/](../adr/README.md), numbered from 0001; the index lists them all | Accepted, each as dated | Contributors, agents | When a decision changes |
| DOC-27 | Engineering standards | [conventions.md](../conventions.md) | Current | Contributors, agents | With each convention |
| DOC-28 | Test strategy | [testing.md](../testing.md) | Current | Contributors, agents | When the test approach changes |
| DOC-29 | Developer guides | [guides/](../guides/) | Current | Contributors, agents | With the code they describe |
| DOC-30 | Agent context, commands, rules and definition of done | [AGENTS.md](../../AGENTS.md), and an AGENTS.md in each folder that it lists; Claude Code reads each through the [CLAUDE.md](../../CLAUDE.md) beside it | Current | Agents, contributors | With every command, rule or layout change |
| DOC-31 | Contribution guide, who decides what, the code of conduct, what to decide before building, and pull request and issue templates | [CONTRIBUTING.md](../../CONTRIBUTING.md), [GOVERNANCE.md](../../GOVERNANCE.md), [CODE_OF_CONDUCT.md](../../CODE_OF_CONDUCT.md), [decide-first.md](../decide-first.md), [pull request template](../../.github/pull_request_template.md), [issue templates](../../.github/ISSUE_TEMPLATE/) | Current | Contributors | When the process changes |
| DOC-32 | Repository README, with what is included, the commands and the environment guide | [README.md](../../README.md), [whats-included.md](../whats-included.md), [commands.md](../commands.md), [.env.example](../../.env.example), [docker-compose.yml](../../docker-compose.yml) | Current | Everyone | With each command or setting |
| DOC-33 | Licence | [LICENSE](../../LICENSE), MIT | Current | Everyone | If the licence changes |
| DOC-34 | Security assurance case: what is promised about security, and why each promise should hold | [assurance-case.md](assurance-case.md) | Draft | Adopters, reviewers | Each release, and each change to authentication, authorization or a trust boundary |
| DOC-35 | Glossary: what the words mean, and which are only planned | [glossary.md](../glossary.md) | Current | Everyone | With each new word |

"Current" marks a document that is kept up to date by the definition of done. Those that are older than this register were not re-assessed line by line for this release.

## Applicability and combinations

The handbook's areas, and what this repository does with each. Every decision is the Maintainer's.

| Topic | Separate document, combined, or N/A | Location or rationale | Revisit trigger |
|---|---|---|---|
| Stakeholder map | N/A | One maintainer, someone who can take over from them ([GOVERNANCE.md](../../GOVERNANCE.md#if-the-maintainer-is-away)), and no other stakeholder yet | A second maintainer or a sponsor |
| User research | Missing | No research beyond the maintainer's own need ([product brief](product-brief.md)) | A second adopter |
| UX design and design specifications | Combined | One page for people, where they let an app into their account: what it says, and why, in [ADR 0165](../adr/0165-let-people-connect-apps-on-a-page-of-this-server.md), and how it looks in the [guide](../guides/let-people-connect-apps.md#2-what-people-see). GraphiQL is a developer tool | A second page, or a project's user interface |
| Security design | Combined | In the [threat model](threat-model.md), with [architecture.md](../architecture.md#security), and the [assurance case](assurance-case.md), which argues why it should hold; the limits on attempts at the account flows and the token endpoint in [ADR 0038](../adr/0038-limit-attempts.md) | None |
| Build notes and environment guide | Combined | In the [README](../../README.md), [commands](../commands.md), `.env.example` and [build and deployment](build-and-deployment.md) | None |
| Alert catalog, dashboard catalog, SLOs and error budgets, service tier, service ownership | N/A for Bento; conditional for a project | Nothing is deployed. The [observability plan](observability-plan.md) holds the signals a project builds them from | A project deploys |
| Incident response, backup and recovery | N/A for Bento; conditional for a project | No service and no data. The [runbook](runbook.md) holds Bento's procedures | A project deploys |
| Analytics tracking | N/A | No product analytics | A project needs them |
| Launch plan, rollout and rollback | Combined | The release steps are in the [delivery plan](delivery-plan.md); a tag is the rollout. A deployment's rollout is in [build and deployment](build-and-deployment.md), with how an instance drains and its workers are probed in [ADR 0044](../adr/0044-drain-probe-workers-and-name-the-commit.md), and how two releases run at once and roll back in [ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md) | None |
| Production readiness | Conditional | Each project, before it faces users | A project deploys |
| Go-to-market, onboarding, launch communications | N/A | An open-source framework with no market plan; its README is the user guide | A decision to promote it |
| Incident records, postmortems, operational and capacity reviews | Conditional | None yet | The first incident, or a deployed project |
| Improvement review | Conditional | None yet | Three months into the first project |
| Retirement | N/A | Not planned | A decision to stop maintaining Bento |
| Work items | Combined | GitHub issues, with the [issue templates](../../.github/ISSUE_TEMPLATE/), and pull requests | None |
| Quality standards: definition of done, definition of ready, release gates, severity scale | Combined | The [definition of done](../../AGENTS.md#definition-of-done); the rest in the [delivery plan](delivery-plan.md#ready-and-done) and the [known issues](known-issues.md#scope-and-classification) | None |
| Team delivery and engineering leadership | N/A | One maintainer | A second maintainer |
| Branching strategy, commit messages, pull requests, code review | Combined | The [delivery plan](delivery-plan.md#ordered-work), [AGENTS.md](../../AGENTS.md), [CONTRIBUTING.md](../../CONTRIBUTING.md) and the [pull request template](../../.github/pull_request_template.md) | None |
| Versioning and release policy | Combined | [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md) for what a number promises, [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md) for the API's clients, what a release needs first in the [delivery plan](delivery-plan.md#ready-and-done), and its steps in [build and deployment](build-and-deployment.md#make-a-release) | When a release breaks either promise |
| Security review of the stack | Combined | In the [threat model](threat-model.md#verification-and-security-review): on 2026-12-11 and 2026-12-12, a coding agent reviewed the code at `35c8573`, 0.1.0's, against it, under the Maintainer's supervision (#132). It found the four high vulnerabilities of [KI-27](known-issues.md), and the weaknesses of KI-28. No independent review has been run. The maintainer had decided on 2026-12-11 to release 0.1.0 without it ([status](status.md#boundary-decision-and-updates)) | The threat model's review triggers; an independent review, when a project needs one |
| Governance and commercial: strategy, budget, terms, agreements | N/A | MIT-licensed, unfunded, with no service agreement. The product brief holds the strategy | Funding or a commercial use |
| Specialist packs: billing, mobile, data pipelines, AI evaluation | N/A | Bento has none of them | A project adds one |
| Localization | Conditional | Errors and emails are in English; stored names keep any language | A project serves other languages |
| Supply chain security | Combined | In the [maintenance plan](maintenance-plan.md#vulnerability-and-security-operations-loop): `Cargo.lock`, Dependabot, push protection, CI's check of every crate's advisories, licences and sources ([ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md)), since #157 its scan of every commit for secrets ([ADR 0061](../adr/0061-scan-every-commit-for-secrets-with-betterleaks.md)), and a weekly rescan of the newest release's image, and of `main`'s crates for advisories ([ADR 0066](../adr/0066-rescan-the-released-image-and-mains-crates-every-week.md)) | None |
| Third-party notices | Missing | No list of the licences of the crates that the binary and the image ship with. Since #115, CI checks each crate's licence against those that `deny.toml` allows, but writes no notices ([risks](risks.md), RISK-05) | Before a project distributes the binary or the image |
| Configuration and secrets | Combined | [architecture.md](../architecture.md#configuration) and `.env.example` | None |
| Repository governance | Combined | [GOVERNANCE.md](../../GOVERNANCE.md) says who decides what. What enforces it is in [risks](risks.md) (RISK-09) and [AI-assisted delivery](ai-assisted-delivery.md#enforcement-design) | A second maintainer |
| Infrastructure design, resilience experiments | N/A for Bento | No infrastructure | A project deploys |
| Feature flag register and change records | N/A for Bento | Its features are declared in code (`FEATURES`); their rollouts are data in each deployment, and who set each one, and when, is recorded ([ADR 0049](../adr/0049-record-every-admin-action.md)). An instance of an earlier release can still save a rollout without a record during deployment or after a rollback, so the audit list may be incomplete during those periods | A project deploys |
| RFCs and deprecations | Combined | Decisions go in [ADRs](../adr/README.md) | None |
| AI evaluation, AI security and model lifecycle | N/A | Bento has no AI features | A project adds an AI feature |
| Vulnerability register and security test report | Combined and Missing | The vulnerability register is in the [maintenance plan](maintenance-plan.md#vulnerability-and-security-operations-loop), since the five advisories of [KI-27](known-issues.md) were published on 2026-12-15. A penetration test or equivalent security assessment is still due; none ran for 0.1.0, nor before the decisions to release 0.2.0 and 0.3.0 ([status](status.md#boundary-decision-and-updates)). The DAST workflow first ran in CI on 2026-12-13: Schemathesis found no server errors on #165's `b67035d` ([run 49103035138](https://github.com/nilesuan/bento-rs/actions/runs/49103035138)); ZAP and Nuclei reported nothing above medium risk on `main` at `a6e4fbb` ([run 49140768645](https://github.com/nilesuan/bento-rs/actions/runs/49140768645)), where Schemathesis was skipped ([test report](test-report.md), [ADR 0065](../adr/0065-test-the-running-server-from-outside.md)) | Each vulnerability report, which the register adds; a penetration test or equivalent security assessment when the maintainer schedules one |
| Inherited software assessment | N/A | New code, not inherited | None |
| Identity and access operations, access reviews | Combined | The design in [architecture.md](../architecture.md#security); who changed access, and when, in the records of changes ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)), which admins read in one list ([ADR 0047](../adr/0047-one-list-of-every-modules-changes.md)); repository access in the [maintenance plan](maintenance-plan.md#maintenance-schedule) | A project deploys |
| Test data and suite maintenance | Combined | [testing.md](../testing.md) and the [test report](test-report.md#input-qualification-and-exclusions) | None |
| Privacy operations: requests, retention | Combined and conditional | [Privacy](privacy.md). Bento deletes what its modules keep once a retention period has passed ([ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)), and each project sets the periods. An admin erases a user in every module with one request ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)); each project answers requests | A project holds real users' data |
| Support and on-call, business continuity | N/A | No service; GitHub holds the repository | A project deploys |
| Data operations | Combined | The [data model](data-model.md) | None |
| Trust and safety | N/A | Files are private to their owner, and nothing is published | A project shares files or publishes content |
| Accessibility operations | Combined | [NFR-14](nonfunctional-requirements.md#quality-requirements), for the one page that people see | A project adds a user interface |
| Acquisition and due diligence | N/A | None | An acquisition |

## Gaps and actions

| Missing or outdated information | Impact | Required evidence | Owner | Due |
|---|---|---|---|---|
| Third-party notices | The licence terms of the shipped crates are not shown | A generated list, such as from `cargo about` | Maintainer | Before a project distributes the image |
| User research | Bento fits one maintainer's needs, unconfirmed by anyone else | Interviews or the use of a second adopter | Maintainer | A second adopter |

## Lifecycle checkpoints

The current stage, the next boundary and its readiness are in the [lifecycle status](status.md). The authoritative list of gaps is the table above.

- **Discovery decision:** proceed, from the maintainer's requests of 2026-12-04 ([product brief](product-brief.md#decision)).
- **Build scope agreed:** each capability was asked for by the maintainer, with no separate sign-off ([PRD](prd.md#open-questions-and-decision)).
- **Launch readiness:** for 0.1.0, ready with conditions, as the maintainer decided on 2026-12-11, and released that day ([status](status.md#boundary-decision-and-updates), [test report](test-report.md#recommendation)). For 0.2.0, ready, as the maintainer decided on 2026-12-15, once #150, #175 and #182 had merged, and on 2026-12-16, once the fixes of KI-08, KI-17, KI-26 and KI-28 had merged, and released on 2026-12-23 ([status](status.md#boundary-decision-and-updates)). For 0.3.0, ready, as the maintainer decided on 2026-12-24, with every change merged since 0.2.0, and released on 2026-12-25 ([status](status.md#boundary-decision-and-updates)). For 0.4.0, ready, as the maintainer proposed on 2026-12-26, with every change merged since 0.3.0, and released on 2026-12-27 ([status](status.md#boundary-decision-and-updates)). For 0.5.0, ready, as the maintainer asked on 2026-12-29, with every change merged since 0.4.0, and released on 2026-12-31 ([status](status.md#boundary-decision-and-updates)).
- **Operational review:** N/A until a project deploys.
- **Retirement decision:** N/A.

## Acquisition information

N/A: no acquisition is in scope.

## Completion check

- [x] Every applicable lifecycle area has an owner and an authoritative location.
- [x] Combined or inapplicable documents have a recorded rationale.
- [x] Documentation gaps have owners and follow-up dates: each has an owner, and the event that brings it up again.
