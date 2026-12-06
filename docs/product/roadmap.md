# Product roadmap

| Field | Value |
|---|---|
| Document ID | DOC-07 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) and what may follow |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-05 |
| Review trigger | At each release, when a project made from the template reports a need, and when an assumption is tested |
| Related work | [Product brief](product-brief.md), [PRD](prd.md), [delivery plan](delivery-plan.md), [assumptions](assumptions.md), [not included](../architecture.md#not-included-yet) |

## Direction and planning horizon

The template is meant to be the starting point for the maintainer's future Rust APIs ([product brief](product-brief.md)).
- **Now** is the first release, 0.1.0.
- **Next** holds what a project is likely to need before it faces the internet or grows.
- **Later** holds the rest of what [architecture.md](../architecture.md#not-included-yet) leaves out.

No date on this page is a commitment. The order of Next and Later is a forecast, and it changes when a real project needs something first.

## Roadmap

| Horizon | Outcome or problem | Candidate capability | Evidence and rationale | Success measure | Confidence | Dependency | Owner |
|---|---|---|---|---|---|---|---|
| Now | A project can start from working, tested foundations | Release 0.1.0: the initial template and the stack of pull requests ([PRD](prd.md), [delivery plan](delivery-plan.md#ordered-work)) | The maintainer's requests | Every CI check passes on the release commit; the first project is created from it | High: built and in review | The maintainer's review of the stack | Maintainer |
| Next | A project can prepare the API for internet traffic | Done before 0.1.0: attempt limits on selected identity flows (#42) and CORS for the origins a project lists (#41). Before exposing the API, the project must limit requests per address at its gateway or proxy for the rest of the API and bound concurrent file transfers | [New project guide](../guides/new-project.md#4-configure-sign-in-and-email); [KI-06](known-issues.md#known-issues): simultaneous large uploads and downloads can exhaust memory | The project verifies that gateway limits apply and that concurrent file transfers stay within its memory budget | Medium | Gateway and transfer limits configured by the project | Maintainer |
| Next | The API survives abuse and misconfiguration | Refusing the `log` mail transport outside development. Done before 0.1.0: limits on `/graphql` (#20), refusing the example `AUTH_JWT_SECRET` (#19), `no-store` on GraphQL's answers (#24), and a `log` transport that logs no body (#32) | [Known issues](known-issues.md), KI-12 and KI-17 | Each has a test | High | None | Maintainer |
| Next | Vulnerable dependencies are noticed before they merge | Advisory and licence checks in CI | Dependabot watches `main` only, and nothing checks licences ([maintenance plan](maintenance-plan.md)) | CI fails on a dependency with a known advisory or a licence not allowed | High | None | Maintainer |
| Next | One way to run background work | Move the email outbox onto the jobs module | Two worker loops with their own retries today | Notifications queue jobs through `kernel::Jobs`; one retry policy | Medium | Jobs merged (#12) | Maintainer |
| Next | Clients can generate code for the REST API | An OpenAPI document, checked in CI like the GraphQL schema | Listed as not included | The document matches the routes on every change | Medium | None | Maintainer |
| Next | Old data does not pile up | Deleting expired tokens, delivered notifications and old dead jobs, after set periods | Listed as not included; [privacy](privacy.md) | Each table with old rows has a retention period and a job that applies it | Medium | Jobs merged (#12) | Maintainer |
| Later | Fixes reach projects made earlier | A way to carry template fixes into existing projects, such as fix notes written to be ported | [ASM-08](assumptions.md): no update path | Evidence needed: what porting the first fix cost | Low | The first project | Maintainer |
| Later | More channels | SMS and push notifications: each a new kind of message and a sender port ([notifications domain](../../modules/notifications/domain/src/lib.rs)) | Requested as "maybe in the future" | A message reaches a phone through each channel | Medium | A project that needs it | Maintainer |
| Later | Modules react to each other without calling | Asynchronous integration events between modules | Listed as not included | One module reacts to another's event with no dependency between them | Low | A design decision (ADR) | Maintainer |
| Later | Richer jobs | Recurring jobs, a job's progress, cancelling a job in flight | Listed as not included | Evidence needed: a project's use | Low | A project that needs it | Maintainer |
| Later | Large files | Streaming uploads and downloads, presigned S3 URLs, and a sweeper for contents left without a record | Contents are held in memory up to `FILES_MAX_BYTES` | Evidence needed: a project's file sizes | Low | A project that needs it | Maintainer |
| Later | Accountable access and erasable data | A record of who changed roles and policies; deleting a user's data across modules | KI-15 and KI-16; [privacy](privacy.md) | Each change to access names its author; one command erases a user | Medium | A project that needs it | Maintainer |
| Later | Stronger accounts | Multi-factor authentication without a provider, account lockout, changing an email address, passwords and a provider together | Listed as not included | Evidence needed | Low | A project that needs it | Maintainer |
| Later | More brokers | Other job queues, such as Azure Service Bus or NATS JetStream, as adapters that pass the contract | ADR 0020 and 0021 set the pattern | The contract passes | Low | A project that needs it | Maintainer |

## Commitments and boundaries

- **External commitments:** none. Nobody outside the maintainer has been promised anything.
- **Assumptions behind forecasts:** one maintainer reviews everything, and coding agents implement it ([ai-assisted delivery](ai-assisted-delivery.md)). The order of Next assumes that the first projects face the internet ([assumptions](assumptions.md)).
- **Work deliberately deferred:** everything under Later, until a project needs it. A template that holds every feature becomes one that every project deletes code from.
- **Capacity reserved for maintenance:** each release includes dependency updates and a check against the minimum Rust version ([maintenance plan](maintenance-plan.md)).

## Review and changes

| Date | Change | Evidence or constraint | Decision owner | Communication |
|---|---|---|---|---|
| 2026-12-05 | Roadmap created from the requests so far and the "not included" list | Pull request #16 | Maintainer | Pull request #16 |

## Links

Each Now item is a pull request ([delivery plan](delivery-plan.md)). Next and Later items become feature briefs or issues when a project needs them; there is no backlog beyond this page yet ([register](register.md)).

## Completion check

- [x] Items describe intended outcomes and their success measures.
- [x] Forecasts and commitments are clearly distinguished.
- [x] Priority changes have reasons and owners.
