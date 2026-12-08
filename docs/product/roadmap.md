# Product roadmap

| Field | Value |
|---|---|
| Document ID | DOC-07 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) and what may follow |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-06 |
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
| Now | A project can start from working, tested foundations | Release 0.1.0: the initial template and the stack of pull requests ([PRD](prd.md), [delivery plan](delivery-plan.md#ordered-work)) | The maintainer's requests | Every CI check passes on the release commit. The [known issue gate](known-issues.md#known-issues) is met: KI-06 to KI-09 and KI-17 to KI-20 have recorded decisions, the other open issues are closed, and closure evidence covers every fix required for 0.1.0. The first project is created from the release | High: built and in review | The maintainer's review of the stack | Maintainer |
| Now | A deployment rolls out, rolls back and stops safely | Done before 0.1.0: workers leave job kinds they do not know, and an older build leaves newer built-ins alone (KI-14, #36); a delay before shutdown while readiness answers 503, a health signal for `bento work` and the commit beside the version (#44); commands that repair access start while a provider is down (#45). Decided on 2026-12-05 | [PRD](prd.md#open-questions-and-decision) | A rollback and a rollout pass a test each | High: done | None | Maintainer |
| Now | Clients know what the API promises | Done before 0.1.0: problem details for unknown routes, wrong methods and request timeouts (#40), where those responses had empty bodies; GraphQL `Int` values that fit 32 bits (#39); a written compatibility policy ([ADR 0037](../adr/0037-what-the-api-promises-its-clients.md)) and versioning policy ([ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md)). Decided on 2026-12-05 | [API contract](api-contract.md); [PRD](prd.md#open-questions-and-decision) | REST errors from routes and middleware have problem details, except OAuth token errors and readiness failures, which return their own JSON. Hyper can return 400, 414 or 431 without a body. GraphQL operation errors are in `errors` in a 200 response. No value overflows `Int` | High: done | None | Maintainer |
| Now | A project need not add its own attempt limits or CORS before it faces the internet | Done before 0.1.0: limits on sign-in, sign-up, the emails and the token endpoint (#42), and CORS, off until a setting lists the origins (#41). Moved from Next on 2026-12-06 | architecture.md says those endpoints need it before they face the internet; [threat model](threat-model.md); KI-02, KI-03 | A project exposes the API with no attempt limit or CORS of its own to add. TLS in front, and the rest of the deployment's work in the [threat model](threat-model.md), stay the project's | High: done | None | Maintainer |
| Now | The API survives abuse and misconfiguration | Decided on 2026-12-05, instead of refusing `log` outside development: a warning at each start that uses the `log` mail transport, which sends nothing (#46); refusing a provider's unconfirmed addresses (KI-13, #38). Done before 0.1.0: those, limits on `/graphql` (#20), refusing the example `AUTH_JWT_SECRET` (#19), `no-store` on GraphQL's answers (#24), and a `log` transport that logs no body (#32) | [Known issues](known-issues.md), KI-12, KI-13 and KI-17 | Each has a test | High: done | None | Maintainer |
| Now | Old data does not pile up | Done before 0.1.0: deleting expired tokens, expired or revoked client secrets, sent or failed notifications, and eligible dead jobs after configured retention periods (#37). Moved from Next on 2026-12-06 | Listed as not included; [privacy](privacy.md); KI-05 | The sweep applies retention periods to refresh tokens, email link tokens, client secrets, settled notifications and dead jobs eligible for sweeping. Access change records are kept indefinitely ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)) | High: done | None | Maintainer |
| Now | Accountable access and erasable data | Done before 0.1.0: a record of who changed roles, policies and client secrets (#43); erasing a user's data across modules (#47). Moved from Later on 2026-12-06 | KI-15 and KI-16; [privacy](privacy.md) | Access change records identify the acting user or service account when applicable. CLI repairs with `grant-role`, `attach-policy` or `detach-policy` are recorded as system changes without the operator's identity. Earlier releases can make unrecorded changes during a rollout or after a rollback ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). One request starts erasure across modules | High: done | None | Maintainer |
| Next | Vulnerable dependencies are noticed before they merge | Advisory and licence checks in CI (issue #69) | Dependabot watches `main` only, and nothing checks licences ([maintenance plan](maintenance-plan.md)) | CI fails on a dependency with a known advisory or a licence not allowed | High | None | Maintainer |
| Next | One way to run background work | Move the email outbox onto the jobs module (issue #56) | Two worker loops with their own retries today | Notifications queue jobs through `kernel::Jobs`; one retry policy | Medium: decided on 2026-12-05 for 0.2.0, not 0.1.0 | Jobs merged (#12) | Maintainer |
| Next | Dashboards and alerts can rely on telemetry | Telemetry names promised stable; spans and metrics for GraphQL operations, job and outbox backlogs and security events; an instance identifier; whether `baggage` stays a default propagator (issue #61) | The PRD's question, decided on 2026-12-05 for 0.2.0, not 0.1.0; [observability plan](observability-plan.md) | The observability plan lists the stable names, and each new signal has a test | Medium | None | Maintainer |
| Next | Clients can generate code for the REST API | An OpenAPI document of every REST route, generated from the handlers and the wire types with utoipa and utoipa-axum, which register a route and its entry together. It is committed as `server/openapi.json` and checked in CI like the GraphQL schema, and a second check fails a change that breaks REST clients. The server serves it at `/api/openapi.json`, with no viewer bundled. Approach chosen on 2026-12-06 (issue #67) | Listed as not included; [KI-08](known-issues.md). REST is the half of the API that no check covers, while [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md) promises clients stability. Services that sign in as service accounts are the likeliest to generate a client | The document matches the routes on every change, and CI fails a change that breaks a REST client unless the change says it is breaking | High: approach chosen on 2026-12-06; release not set | A decision record for the generator and the checks; room within the AGENTS.md size limit for the rule it adds | Maintainer |
| Later | Fixes reach projects made earlier | A way to carry template fixes into existing projects, such as fix notes written to be ported (issue #70) | [ASM-08](assumptions.md): no update path | Evidence needed: what porting the first fix cost | Low | The first project | Maintainer |
| Later | More channels | SMS and push notifications: each a new kind of message and a sender port ([notifications domain](../../modules/notifications/domain/src/lib.rs)) (issue #66) | Requested as "maybe in the future" | A message reaches a phone through each channel | Medium | A project that needs it | Maintainer |
| Later | Modules react to each other without calling | Asynchronous integration events between modules (issue #62) | Listed as not included | One module reacts to another's event with no dependency between them | Low | A design decision (ADR) | Maintainer |
| Later | Richer jobs | Recurring jobs, a job's progress, cancelling a job in flight (issue #64) | Listed as not included | Evidence needed: a project's use | Low | A project that needs it | Maintainer |
| Later | Large files | Streaming uploads and downloads (issue #57), presigned S3 URLs, and a sweeper for contents left without a record (issue #58) | Contents are held in memory up to `FILES_MAX_BYTES` | Evidence needed: a project's file sizes | Low | A project that needs it | Maintainer |
| Later | Stronger accounts | Multi-factor authentication without a provider, account lockout, changing an email address, passwords and a provider together (issue #65) | Listed as not included | Evidence needed | Low | A project that needs it | Maintainer |
| Later | More brokers | Other job queues, such as Azure Service Bus or NATS JetStream, as adapters that pass the contract (issue #63) | ADR 0020 and 0021 set the pattern | The contract passes | Low | A project that needs it | Maintainer |

## Commitments and boundaries

- **External commitments:** none. Nobody outside the maintainer has been promised anything.
- **Assumptions behind forecasts:** one maintainer reviews everything, and coding agents implement it ([ai-assisted delivery](ai-assisted-delivery.md)). The order of Next assumes that the first projects face the internet ([assumptions](assumptions.md)).
- **Work deliberately deferred:** everything under Later, until a project needs it. A template that holds every feature becomes one that every project deletes code from.
- **Capacity reserved for maintenance:** each release includes dependency updates and a check against the minimum Rust version ([maintenance plan](maintenance-plan.md)).

## Review and changes

| Date | Change | Evidence or constraint | Decision owner | Communication |
|---|---|---|---|---|
| 2026-12-04 | Roadmap created from the requests so far and the "not included" list | Pull request #16 | Maintainer | Pull request #16 |
| 2026-12-06 | Rate limiting, CORS, retention, the record of access changes, erasure and safe rollouts moved to Now; the outbox move and the telemetry questions set for 0.2.0 | The maintainer's decisions on the [known issues](known-issues.md#risk-decision) and the [PRD's questions](prd.md#open-questions-and-decision) | Maintainer | #35 |
| 2026-12-06 | The OpenAPI document's approach chosen: generated with utoipa, committed and checked in CI like the GraphQL schema, with a check for breaking changes. It stays in Next | The maintainer's request; [KI-08](known-issues.md) | Maintainer | #48 |
| 2026-12-06 | The Now items decided on 2026-12-05 are done: #36 to #47 merged | Each passed CI on `main` ([test report](test-report.md#ci-runs-on-main-since-the-stack)) | Maintainer | The pull requests |
| 2026-12-07 | Each Next and Later row names its issue: #56 to #58, #61 to #67, #69 and #70 | The issues that the maintainer asked for | Maintainer | Pull request #75 |

## Links

Each Now item is a pull request ([delivery plan](delivery-plan.md)). Next and Later items become feature briefs or issues when a project needs them; there is no backlog beyond this page yet ([register](register.md)).

## Completion check

- [x] Items describe intended outcomes and their success measures.
- [x] Forecasts and commitments are clearly distinguished.
- [x] Priority changes have reasons and owners.
