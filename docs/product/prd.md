# Product requirements document

| Field | Value |
|---|---|
| Document ID | DOC-05 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-23 |
| Review trigger | When a capability is added to or dropped from the release, or a requirement's acceptance changes |
| Related work | [Product brief](product-brief.md), [nonfunctional requirements](nonfunctional-requirements.md), [delivery plan](delivery-plan.md), [architecture](../architecture.md), [test report](test-report.md) |

## Problem and evidence

Every new Rust API needs the same foundations, and building them each time is slow and produces projects that differ for no reason ([product brief](product-brief.md)). The first release gives the maintainer, and teams like theirs, a template with those foundations built, tested and documented for people and agents. The evidence is the maintainer's requests of 2026-12-04; there is no wider research.

## Goals and measures

| Outcome | Metric and baseline | Target | Measurement window | Owner |
|---|---|---|---|---|
| A new project starts from working foundations | Time from creating the repository to a first new use case passing CI. Baseline: not measured | Not set | The first project made from 0.1.0 | Maintainer |
| The release is trustworthy to copy | Every CI check passes on the release commit, including the tests against Postgres, S3, SQS, RabbitMQ and Redis | All pass | The release commit | Maintainer |
| Agents can extend it | A coding agent adds a use case by following [add a use case](../guides/add-a-use-case.md), with no structural rework in review. Baseline: not measured | Not set | The first project's first month | Maintainer |

## Users and critical journeys

| Role | What they do | Critical path |
|---|---|---|
| Developer starting a project | Creates a repository from the template and renames it | [New project](../guides/new-project.md): `cargo xtask rename <name>`, `docker compose up -d`, `cargo run -p server` |
| Developer or agent adding a feature | Adds a use case, a module, an adapter or a job | [Add a use case](../guides/add-a-use-case.md), [add a module](../guides/add-a-module.md), [run work in the background](../guides/run-work-in-the-background.md) |
| API client and its end user | Signs up or signs in, then calls REST or GraphQL | Sign up, verify the email address, sign in, call an endpoint with the access token, refresh it |
| Admin | Manages roles, policies, feature rollouts and dead jobs | Grant the first admin with `bento grant-role`, then use the admin endpoints |
| Operator | Configures, deploys and watches the service | [Build and deployment](build-and-deployment.md), [runbook](runbook.md), [observability](../guides/observability.md) |

The smallest useful end-to-end experience: a renamed project that serves sign-up, sign-in and one example module over REST and GraphQL, with its tests passing.

## Scope and non-goals

- **Included in this release:** the requirements below. They are the work of the stack of pull requests in the [delivery plan](delivery-plan.md#ordered-work), on the initial template on `main`.
- **Added on 2026-12-05**, by the [decisions below](#open-questions-and-decision): attempt limits on the account flows and the token endpoint ([KI-02](known-issues.md), done in #42), CORS for listed origins ([KI-03](known-issues.md), done in #41), deleting old rows ([KI-05](known-issues.md), done in #37), a record of changes to access ([KI-15](known-issues.md), done in #43) and erasing a user ([KI-16](known-issues.md), done in #47), each in a pull request of its own.
- **Explicit exclusions:** what [architecture.md](../architecture.md#not-included-yet) lists as not included yet, including multi-factor authentication without a provider, account lockout, SMS and push sending, integration events between modules and recurring jobs, and, in 0.1.0, an OpenAPI document, which #67 adds after it ([KI-08](known-issues.md)); and what it [leaves out by design](../architecture.md#left-out-by-design): server-rendered pages; cookie sessions; MySQL, MariaDB and SQLite; an ORM; and numbered pages. There is no user interface beyond GraphiQL.
- **Later candidates:** the [roadmap](roadmap.md). Listing them there is not a commitment.
- **Constraints:**
  - one maintainer;
  - Rust 1.95.0 or later;
  - an MIT licence;
  - RabbitMQ 4.4 or later for jobs in RabbitMQ.

## Prioritized requirements

Sources: "request" is the maintainer's request in the conversation that commissioned the template; the pull request is where the requirement was built.

| Requirement ID | Need and expected behaviour | Priority and rationale | Source | Acceptance criterion |
|---|---|---|---|---|
| FR-01 | A modular monolith: each module is a set of crates, one per layer, built into one `bento` binary | Must: the template's shape | Request; initial template | `cargo build` produces one binary that serves every module |
| FR-02 | The dependency rule holds: inner layers use no framework or I/O crate, and no module depends on another | Must: what keeps modules swappable | Request; initial template, #5 | `cargo xtask architecture` fails on a violation, and passes in CI ([xtask/src/architecture.rs](../../xtask/src/architecture.rs)) |
| FR-03 | REST and GraphQL serve the same use cases, with one set of wire types; the GraphQL schema is committed | Must: requested | Request; initial template | [rest.rs](../../server/tests/api/rest.rs) and [graphql.rs](../../server/tests/api/graphql.rs) pass; `graphql_schema_matches_the_committed_snapshot` passes |
| FR-04 | Accounts: sign-up, sign-in, sign-out, email verification and password reset. Argon2id hashes; short access tokens; refresh tokens that rotate, where reuse ends the session | Must: requested | Request; #1 | [identity.rs](../../server/tests/api/identity.rs) passes, including `refresh_tokens_rotate_and_a_reused_one_ends_the_session` and `weak_passwords_are_refused` |
| FR-05 | An OIDC identity provider can keep the accounts instead, configured by environment variables, with tokens checked against its keys | Should: requested, swappable providers | Request; #6 | [provider.rs](../../server/tests/api/provider.rs) passes, including `tokens_it_did_not_sign_for_this_api_are_refused` |
| FR-06 | IAM-style authorization: policies of actions, resources and conditions, attached to roles, groups, users and service accounts, denied unless allowed; admins change them at run time; other people's data answers 404 | Must: requested | Request; #1, #23, #24 | [access.rs](../../server/tests/api/access.rs) passes, including `policies_admins_write_apply_at_once_and_a_deny_wins` |
| FR-07 | Email goes through an outbox that a worker sends and retries, over SMTP or a provider's API; bodies never appear in Debug output | Must: requested | Request; #1, #7, #8 | The notifications contract and provider tests pass ([notifications tests](../../modules/notifications/infrastructure/)); identity's emailed-link tests pass |
| FR-08 | Files: users upload, download, list and delete their own files; contents in a directory or S3; policies can limit uploads | Must: requested | Request; #2 | [files.rs](../../server/tests/api/files.rs) passes; the blob store contract passes for directory, S3 and memory |
| FR-09 | Each module uses the central database and cache unless given its own database, read replica or cache by one variable | Should: requested | Request; #3 | The resource and configuration tests in [shared/platform](../../shared/platform/src/) pass |
| FR-10 | Feature flags, off by default: released to named users, a share of users or everyone, at run time; a feature that is off does not exist for the caller | Must: requested | Request; #4 | [features.rs](../../server/tests/api/features.rs) passes, including `a_feature_is_off_until_an_admin_turns_it_on` |
| FR-11 | Background jobs: queued by use cases, run with a timeout, retried with growing, jittered waits, and kept when they die for admins to retry or delete | Must: requested | Request; #12 | [jobs.rs](../../server/tests/api/jobs.rs) passes; the job queue contract passes |
| FR-12 | Jobs can wait in Postgres, SQS or RabbitMQ, chosen by `JOBS_QUEUE`, with no change to modules | Should: requested adapters | Request; #12, #13, #14 | The job queue contract passes for memory, Postgres, SQS and RabbitMQ ([jobs tests](../../modules/jobs/infrastructure/tests/)) |
| FR-13 | Lists come a page at a time by cursor: REST returns cursors, GraphQL returns Relay connections | Must: requested | Request; #11 | `lists_are_read_a_page_at_a_time` and `lists_are_relay_connections` pass |
| FR-14 | One error model: stable codes, RFC 9457 problem details over REST, the same codes in GraphQL extensions | Must: consistent clients | Initial template | `errors_are_problem_details_with_a_stable_code` and `errors_carry_code_and_reason_extensions` pass |
| FR-15 | Telemetry over OpenTelemetry and errors to Sentry, chosen by environment variables, with nothing exported until configured | Should: requested, switchable | Request; #10 | The telemetry and observability tests in [shared/platform](../../shared/platform/src/telemetry.rs) and [server](../../server/src/observability.rs) pass |
| FR-16 | Production basics: configuration from the environment, structured logs, request ids, timeouts, health probes, graceful shutdown, a small container image | Must: a template must run as is | Initial template, #9 | `health_probes_answer` and `every_response_carries_a_request_id` pass; CI builds the image |
| FR-17 | A new project takes its own name in one command | Must: the template's first step | Initial template | The tests in [xtask/src/rename.rs](../../xtask/src/rename.rs) pass, and a copy renamed to `my-api` compiles, keeps the template's migrations and follows the architecture rules, which Format and lint checks since #312 and #324 |
| FR-18 | `cargo test --workspace` needs no database, broker or network | Must: fast feedback for agents | Initial template | The default test run passes with no services running ([testing](../testing.md)) |
| FR-19 | Agents have instructions, for the repository and for each folder with rules of its own, decision records, guides, and checks that say how to fix what they catch | Must: AI-first | Request; initial template; #29 | [AGENTS.md](../../AGENTS.md), the folders' AGENTS.md files and the [ADRs](../adr/README.md) exist and match the code. `cargo xtask architecture` checks that the instruction files are paired, linked, and within Codex's 32 KiB |
| FR-20 | The product's documentation follows the maintainer's handbook | Should: requested | Request; #16 | The [document register](register.md) lists an owner and a location for every applicable subject |
| FR-21 | A pull request is checked only for the packages its change can affect | Should: requested | Request; #17 | A change to one module's code checks the crates built from it, `server` and `xtask`, and no other module; a change only under a package's `tests/`, `benches/` or `examples/` checks that package and `xtask`; a change to the docs checks `xtask` alone, whose architecture test checks their links; `main` checks everything ([test](../../xtask/tests/affected.rs), [ADR 0022](../adr/0022-check-what-a-change-affects.md), [ADR 0089](../adr/0089-check-that-markdown-links-resolve.md)) |
| FR-22 | Programs sign in as service accounts: they trade a client secret that expires for an access token, by OAuth's client credentials grant, and rotate their own secrets; roles, groups and policies apply to them as to users | Must: requested, instead of a long-lived token ([ADR 0025](../adr/0025-service-accounts.md)) | Request; #24 | [service_accounts.rs](../../server/tests/api/service_accounts.rs) passes, including `a_service_account_rotates_its_own_secrets_and_no_one_elses` and `the_token_endpoint_answers_as_oauth_does` |
| FR-23 | A signed-out access token cannot be used: signing out, a password reset and a reused refresh token stop the session's access tokens at once, as revoking a client secret and deleting a service account stop theirs, on every instance that shares the list of revoked tokens: with more than one instance, that takes `CACHE_URL` or `IDENTITY_CACHE_URL`, and without, a sign-out reaches only the instance that took it ([KI-20](known-issues.md)) | Must: requested | Request; #25 | [identity.rs](../../server/tests/api/identity.rs) and [service_accounts.rs](../../server/tests/api/service_accounts.rs) pass, including `signing_out_ends_the_session_and_its_access_tokens_at_once`; the revoked-token contract passes in memory and Valkey |
| FR-24 | Every table's primary key is made of UUIDs; what callers look a row up by, a name or a hash, is unique beside it | Must: requested ([ADR 0028](../adr/0028-uuid-primary-keys.md)) | Request; #26 | `cargo xtask migrations --all` passes, and `every_primary_key_is_made_of_uuids` refuses other keys; the access contract's `ids_last_and_a_name_has_one` passes in memory and Postgres |
| FR-25 | Resources are named by URNs, `urn:<app>:<tenant>:<module>:<type>/<id>`, with a slot for a tenant left empty; policies match them with `*` and `?` in any part | Must: requested ([ADR 0029](../adr/0029-urn-resource-names.md)) | Request; #27 | The catalog's `resources_are_urns_of_this_application_and_a_known_type` passes, and `policies_admins_write_apply_at_once_and_a_deny_wins` is denied on `urn:bento::users:user/*` |
| FR-26 | The image is built from pinned inputs and scanned, and a release publishes it signed, with an SBOM and provenance | Should: requested ([ADR 0030](../adr/0030-pin-scan-and-sign-the-image.md)) | Request; #28 | CI's Docker image job scans every change that can change the image. The release workflow first ran for `v0.1.0`, on 2026-12-11, and passed: it published the image scanned and signed, with an SBOM and provenance ([status](status.md#boundary-decision-and-updates)) |

## Business rules and edge cases

- **Authorization:** denied unless a policy allows it, and an explicit deny wins. Reading someone else's data answers 404, so its existence is not revealed. A caller without a token is anonymous, and only the `anonymous` role's policies apply to it. A service account holds `service`, never `authenticated`, plus what it was given ([architecture](../architecture.md#security)).
- **Validation:** invalid input answers 422 with the field's problem, and a malformed REST request gets the same error format. A `POST /graphql` body that is not a GraphQL request answers 422 in problem details too, since #20. A well-formed request whose query has a syntax error answers 200, with the error in `errors`, as GraphQL does.
- **Duplicates:** an email address can belong to one account only. A refresh token works once, and using it again ends its session.
- **Features:** a feature that is off, or whose state cannot be read, behaves as if it does not exist.
- **Jobs:**
  - a job runs at least once, and its handler must be idempotent;
  - order is best effort;
  - while a job unique by a key waits or runs, another of its kind with that key is not queued ([ADR 0086](../adr/0086-let-a-job-be-unique-by-a-key.md));
  - a payload holds at most 64 KiB and never a secret;
  - only `Internal` errors are retried; any other error kills the job at once ([background jobs](../architecture.md#background-jobs)).
- **Files:** the configured maximum size applies to every upload, and a download cannot run as a page in the browser.
- **Partial failure:** email waits in an outbox in Postgres, and jobs in their queue, until a worker delivers them. When the mail provider or the blob store fails, queued work waits and is tried again, within limits. An email is tried eight times, over 16 to 32 minutes, and is then `failed`, as is one the provider refuses: it is never sent again, even once the provider recovers, and the user asks again ([runbook](runbook.md), RB-06). A job sends each email, and dies with it. A job is tried as often as its kind allows, then kept as a dead job for an admin. An upload is not queued: when the blob store fails, it answers the error, and the caller sends it again. Saving a change and queueing its job are two steps, not one transaction, so a failure between them leaves the change saved. Most use cases then return the error. Deleting a file returns success instead, since its record is gone, and logs that its content is left behind. Queuing an email returns success too, since the email is in the outbox by then: every minute, the workers queue a job for each email that no job has sent ten minutes after it was due. No sweeper removes contents left behind yet ([not included](../architecture.md#not-included-yet)).

Shared terms are defined in [architecture.md](../architecture.md) and [conventions.md](../conventions.md).

## Quality and operations

[Nonfunctional requirements](nonfunctional-requirements.md) covers maintainability, compatibility, security, privacy, reliability, portability and observability. Performance, capacity and recovery targets belong to each project. [Observability plan](observability-plan.md), [threat model](threat-model.md), [privacy](privacy.md) and [runbook](runbook.md) hold the details.

## Dependencies and rollout

The release depends on the stack's pull requests being merged onto `main`, from the top down, so that their migrations arrive together in their final form ([ADR 0027](../adr/0027-merged-means-on-the-default-branch.md)). Each is based on the one before it. There are no existing consumers, so 0.1.0 has no compatibility or migration concerns of its own. Projects are created from `main` once it is released. The sequence, release gates and communication are in the [delivery plan](delivery-plan.md).

## Open questions and decision

| Question or risk | Evidence needed | Owner | Due | Decision |
|---|---|---|---|---|
| Merge the stack one pull request at a time, or squash it? | The maintainer's review of the stack | Maintainer | Before 0.1.0 | Decided and done on 2026-12-05: one pull request at a time, from the top down, each into the one below it, and #1 into `main` as a merge commit ([ADR 0027](../adr/0027-merged-means-on-the-default-branch.md)). Each keeps its own commits and CI runs |
| What does a version number promise for a template, where projects copy the code rather than depend on it? | A versioning policy ([delivery plan](delivery-plan.md)) | Maintainer | Before 0.1.0 | Decided on 2026-12-05: [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md). The number says what taking a release costs a project: a patch only fixes, and security fixes come as patches; a minor adds; a major changes what a project's modules are built on, as a minor may before 1.0.0. Each project sets its own version ([new project](../guides/new-project.md#5-make-it-yours)) |
| Should the template include rate limiting and CORS rather than leave them to each project? | [ASM-07](assumptions.md); the threat model's residual risks | Maintainer | Before the first project faces the internet | Decided on 2026-12-05: both, before 0.1.0, each in a pull request of its own. Limits on the sign-in, sign-up, email and token flows ([KI-02](known-issues.md)); CORS, off until a setting lists the allowed origins ([KI-03](known-issues.md)). Done: the limits in #42, CORS in #41 |
| Should the email outbox move onto the jobs module? | A design for one worker model instead of two | Maintainer | After 0.1.0 | Decided on 2026-12-05: not in 0.1.0. Revisit for 0.2.0 ([roadmap](roadmap.md)); 0.2.0, decided on 2026-12-15 and 2026-12-16, does not hold it. Done after 0.2.0, by #56, taken up on 2026-12-23 with the other open issues that could be built at once, as the Maintainer asked: a job sends each email, and the outbox has no worker of its own any more ([ADR 0103](../adr/0103-send-email-through-jobs.md)) |
| What does the API promise its clients across releases: which changes break it, how a field or route is retired, whether 0.x releases may break without notice, and whether the changelog lists API changes? | A compatibility and deprecation policy; the [API contract](api-contract.md) | Maintainer | Before the first project ships an API | Decided on 2026-12-05: [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md). It defines a breaking change, retires a field or route by deprecating it for at least one release first, lets a 0.x release break the example API only with notice in the changelog, and lists every change to the HTTP surface there |
| Should every error answer in problem details, including unknown routes, wrong methods and timeouts? Before #40, those had empty bodies. Since #20, a `POST /graphql` body that is not a GraphQL request envelope answers in problem details; a query with a syntax error inside a valid envelope still answers 200 with `errors`, as the API contract says | The [API contract](api-contract.md) | Maintainer | Next release | Decided on 2026-12-05: yes, in 0.1.0 rather than the next release, in a pull request of its own: unknown routes, wrong methods and timeouts answer in problem details. A query with a syntax error inside a valid envelope keeps GraphQL's 200 with `errors`. Done in #40 |
| GraphQL declares `totalCents`, `sizeBytes` and `expiresIn` as `Int`, which the GraphQL specification limits to 32 bits, while the server holds 64. Keep `Int`, or move to a 64-bit scalar before clients depend on it? | Whether a project expects totals over 21 million in cents, or files over 2 GiB | Maintainer | Before the first project ships an API | Decided on 2026-12-05: keep `Int`, and never send a value it cannot hold, in a pull request of its own, done in #39: orders refuse a total over 2,147,483,647 cents, and the server refuses a `FILES_MAX_BYTES` over 2 GiB less one byte; uploads are held in memory anyway ([KI-06](known-issues.md)). A project that needs more moves its own schema to a wider scalar |
| Which telemetry names are a stable interface that dashboards and alerts may rely on? Should GraphQL operations, job and outbox backlogs, and security events get spans and metrics of their own? Should an instance identifier be set by default, and should `baggage` stay a default propagator, given that jobs store it? | The [observability plan](observability-plan.md) | Maintainer | Next release | Decided on 2026-12-05: not in 0.1.0. Revisit for 0.2.0, with the [observability plan](observability-plan.md); 0.2.0, decided on 2026-12-15 and 2026-12-16, does not hold it, and no revisit is recorded: pending, the Maintainer's. Until then no telemetry name is promised to stay |
| How should a deployment stop and roll out: a delay before shutdown while readiness answers 503, a health signal for `bento work`, which serves no HTTP, a commit in `service.version` (now the crate's version), and rules for running two versions at once ([KI-14](known-issues.md))? | The [runbook](runbook.md) and [build and deployment](build-and-deployment.md) | Maintainer | Before the first project deploys | Decided on 2026-12-05: all four, before 0.1.0. A delay before shutdown while readiness answers 503, a health signal for `bento work` and the commit beside the version, in a pull request of their own; the rules for running two versions at once with the fix for [KI-14](known-issues.md). Done: the first three in #44 ([ADR 0044](../adr/0044-drain-probe-workers-and-name-the-commit.md)), the rules in #36 ([ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)) |
| Should `bento work` and the commands that repair access (`grant-role`, `attach-policy`, `detach-policy`), none of which checks a token, start while the identity provider is down, and the repair commands while RabbitMQ is down? Before #45, every command that wires the modules contacted each, when configured, as it started | A lockout drill with each down | Maintainer | Next release | Decided on 2026-12-05: yes, in a pull request of its own. The commands that check no token start without reaching the identity provider, and the repair commands without reaching the job queue, so that an admin can repair access during an outage. Done in #45 |
| Which data does the template delete, and when? Periods for tokens, sent emails and dead jobs; erasing a person's data ([KI-16](known-issues.md)); dropping a removed module's schema | The [privacy](privacy.md) and [data model](data-model.md) records | Maintainer | Before the first project holds real users' data | Decided on 2026-12-05: the template deletes expired and used tokens, sent and failed emails and dead jobs after periods that settings set ([KI-05](known-issues.md)), and erases a user's data in every module when an admin asks ([KI-16](known-issues.md)), each in a pull request of its own. A removed module's schema is dropped by hand, once no running release uses it ([new project](../guides/new-project.md#3-keep-or-drop-the-example-modules)). Done: the periods in #37 ([ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)), erasing in #47 ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)) |
| Should the server refuse, outside development, what is unsafe in production: the `log` mail transport, which since #32 logs no body but sends nothing ([KI-12](known-issues.md)), and provider tokens without `email_verified` ([KI-13](known-issues.md))? The example `AUTH_JWT_SECRET` is refused everywhere since #19 ([KI-11](known-issues.md)), so it needed no such rule. | A rule for telling development from production | Maintainer | Before 0.1.0 | Decided on 2026-12-05: no rule tells development from production. What is unsafe is refused everywhere unless a setting says otherwise: the example secret since #19, and a provider's token without `email_verified` unless the provider is declared to confirm every address ([KI-13](known-issues.md)). `MAIL_TRANSPORT=log` stays an explicit choice, and each start that uses it warns that no email is sent. Done: #38 and #46 |

Scope agreement: the maintainer asked for each capability above. No separate scope sign-off has been recorded. On 2026-12-11 the maintainer decided to release 0.1.0 with conditions, and on 2026-12-15 to release the fixes for five vulnerabilities of 0.1.0 as 0.2.0, with every change merged since, and on 2026-12-16 that it waits for the fixes of KI-08, KI-17, KI-26 and KI-28's weaknesses still open then ([status](status.md#boundary-decision-and-updates)).

## Business modeling and architecture handoff

N/A: the template has no business domain of its own. The users and orders modules are examples to replace. A project made from the template writes this section for its own domain.

## Completion check

- [x] Requirements have priorities, source evidence, and observable acceptance criteria.
- [x] Scope, exclusions, critical journeys, and quality requirements are explicit.
- [x] Material unknowns are resolved or have agreed owners and constraints before dependent work starts. Every open question has a decision, recorded on 2026-12-06: those for 0.1.0 are done, and two were deferred to 0.2.0, which does not hold them: when they are revisited is pending.
