# Privacy and data lifecycle design

| Field | Value |
|---|---|
| Document ID | DOC-14 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-05 |
| Review trigger | When data purposes, fields, recipients, storage, or obligations change: a new module, table, column, logged field, adapter or processor; and, for a project's copy, before it holds real data |
| Related work | [Data model](data-model.md); [threat model](threat-model.md); [observability plan](observability-plan.md); [architecture: data](../architecture.md#data) and [telemetry](../architecture.md#telemetry); [known issues](known-issues.md); [roadmap](roadmap.md) |

## Scope and responsible owners

The template at `c615b15`, with every adapter; it holds no one's data until a project deploys it. **Subjects:** account holders, anyone whose address is entered at sign-up, people named in files or free text, and every caller, by IP address. **Purposes:** accounts, authorization, the examples, account emails, jobs, operations. **Jurisdictions:** unknown. **Owners:** the Maintainer for the code and this record; the project for its deployment and obligations, and for naming who determines them. **Out of scope:** clients, processors' handling, backups.

## Data inventory

Database readers see every table; "No API" means only they do.

| Data category | Source | Purpose and necessity | Storage and location | Access | Recipient or processor | Retention | Deletion method |
|---|---|---|---|---|---|---|---|
| Account: address, name, id, sign-up time | Sign-up, or a provider's first token | Sign-in, lookup, email; name only in emails and responses | `users.users` | The user, `support`, `admin` | Email relay or API | Indefinite | None |
| Credential: Argon2id hash; confirmed, created, updated times | The person | Sign-in; confirmation | `identity.credentials` | No API | None | Indefinite | None; resets replace it |
| Sessions: refresh-token hashes, ids, times | Sign-in, refresh | Staying signed in; catching reuse | `identity.refresh_tokens` | No API | None | A session ends at sign-out, reuse, a reset, or its last token's expiry (30 days by default). Each token is deleted `AUTH_TOKEN_RETENTION_DAYS` (30) after it expires | The sweeper, every hour ([ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)) |
| Revoked sessions, client secrets and service accounts: ids only | Sign-out, reset, reuse, revocation, deletion | Refusing their access tokens at once ([ADR 0026](../adr/0026-revoke-access-tokens.md)) | Redis, on the identity module's cache server; memory without one | No API | None | An hour and a minute, the longest an access token may live, whatever its setting. In Redis, gone then. In memory, refused for as long, then kept until the next revocation forgets the entries whose time has passed, or the process stops | None |
| Email-link tokens: hash, user id, purpose, times | Sign-up; link and reset requests | Proving the address is theirs | `identity.one_time_tokens` | No API | None | One use within 48 hours (verification) or 1 hour (reset); deleted `AUTH_TOKEN_RETENTION_DAYS` (30) after it expires, used or not | The sweeper |
| Provider identity: issuer, subject, user id, time | The provider's first token | Finding users by token, not address | `identity.external_identities` | No API | None | Indefinite, even after removal at the provider | None |
| Access token: user id, issuer, times | Signed at sign-in, refresh | Lookup-free authentication | The client only | The client | None | 15 minutes by default | Expiry |
| Email outbox: recipient, subject, body with name and working link, status, attempts, last error | Verification and reset emails | Reliable sending | `notifications.notifications`, by address | No API | SMTP relay or email API; the recipient's provider | Pending: until sent or given up on. Sent or failed: deleted `MAIL_RETENTION_DAYS` (30) after the last try | The sweeper |
| Orders: customer id, total, status, times | The user | Example | `orders.orders` | The customer, `support`, `admin` | None | Indefinite | None; cancellable |
| Files: owner id, name, type, size, key, time; content | The user | Example | `files.files` (at `FILES_DATABASE_URL` if set); content in a directory, S3 or memory | Owner, `admin`, roles given `FilesReadOnlyAccess` (none by default) | S3, if chosen: content by key | Until deleted | Owner or admin: record at once, content by a job |
| Rollouts: up to 1,000 user ids, a share, who changed it, when | Admins | Features for chosen users | `features.rollouts` | `admin`; `support` reads | None | Until replaced; rows kept | Replacing the list |
| Role assignments: user id, role, time | Admins; `bento grant-role` | Authorization | `access.role_assignments` | The user, own roles; `admin` | None | Until revoked | Revoked, or its role deleted |
| Records of changes to who may do what: the actor's kind and id, the action, the URNs of the resource and of what it was linked to, the principal's id, the time | Every write to policies, roles, groups and what they are given; creating or deleting a service account, and creating or revoking its secrets; the built-ins' install at startup; `bento grant-role`, `attach-policy` and `detach-policy` | Answering who gave or took away a permission, and when ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). A URN holds a role's, group's or policy's name, which admins choose; a policy's name may be an email address | `access.changes`, `identity.changes`; a copy in the logs, the `change recorded` event | `admin` (`GET /api/v1/access/changes`, `GET /api/v1/identity/changes`) | Log backends, through the event | Kept for good, beyond the user's and the resource's deletion ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)); the logs' copy per backend | None |
| Jobs and dead jobs: kind, payload (a file key), tries, errors, times, trace headers | Use cases (here, `files:DeleteContent`) | Background work | `jobs.jobs` or the broker; `jobs.dead_jobs` | `admin` reads dead jobs | SQS or RabbitMQ, if chosen | Until done; dead jobs until deleted or retried, or `JOBS_DEAD_RETENTION_DAYS` (90) after they died; brokers per their settings | The worker; an admin; the sweeper |
| Cache: `customer-exists:<user id>` | Orders | Saving a lookup | Redis or Valkey, with `CACHE_URL` | Cache operators | The cache's host | 10 minutes | Expiry |
| Caller's IP address | Connection, or `APP_CLIENT_IP_HEADER` | `request:SourceIp` policies; limits on attempts | Memory, per request; not logged | None | None | The request | Not kept |
| Counts of attempts: a keyed hash (HMAC-SHA256 under a key derived from `AUTH_JWT_SECRET`) of the flow and the caller's address (IPv6 by its /64), the email tried, or the user, with a count | Sign-in, sign-up, reset and verification-link requests, the token endpoint | Limiting how often they are tried ([ADR 0038](../adr/0038-limit-attempts.md)) | The identity module's cache server, `identity:attempts:<hash>`, or memory without one | Cache operators, who cannot tell whose a key is without the secret | The cache's host | On the cache server, the window, 15 minutes by default (`AUTH_LIMIT_WINDOW_SECS`). In memory, a closed window stays until its key is counted again, until the map has doubled since its last sweep (never below 1,024 keys), or until the process stops | On the cache server, expiry. In memory, replaced, swept, or gone with the process |
| Logs, traces, metrics, error reports | Server, workers | Operations | stdout; OTLP and Sentry if set | Backend operators | OTLP vendor; Sentry | Per backend | Per backend |

## Lifecycle and user expectations

**Collection.** Sign-up asks for an address, a name and a password; a provider's first token supplies address and name, once ([guide](../guides/use-an-identity-provider.md#users-and-their-identities)). No user interface: no notice or consent.

**Sharing.** Only with the processors above, when configured, plus the Postgres host and an identity provider, which sees the server's IP address. Up to 300 characters of an email API's refusal are kept; no tracking option is set.

**Correction and export.** No API changes an address or name; passwords can be reset; the rest is SQL ([data model](data-model.md#lifecycle-and-recovery)). No export beyond the API's reads.

**Deletion, as it is today.**

| What | Can it be deleted? |
|---|---|
| A user | No. Nothing in the API, commands or repositories deletes a user, so their credential, sessions, link tokens, provider link, orders and emails stay too. Only SQL removes them, schema by schema (no foreign key crosses modules; [KI-16](known-issues.md)) |
| A session | It can be ended by sign-out, by a used token coming back, or, for all of them, by a password reset; its access tokens stop at once. Each of its rows is deleted `AUTH_TOKEN_RETENTION_DAYS` after the token expired |
| An email-link token | It is used or it expires, and is deleted `AUTH_TOKEN_RETENTION_DAYS` after it expired. A successful reset voids the user's other reset links |
| A file | Yes, by its owner or an admin, over REST (`DELETE /api/v1/files/{id}`) or GraphQL: the record at once, the content by a `files:DeleteContent` job (up to 10 tries, growing waits). Content stays if the job cannot be queued (logged, with the key) or dies (it waits as a dead job), or if an upload fails after storing it and its clean-up fails too. Nothing sweeps it ([KI-07](known-issues.md)) |
| A notification | Sent and failed emails are deleted, with their addresses, `MAIL_RETENTION_DAYS` after their last try; pending ones stay until they are. Nothing deletes one on request. Since #32 only a pending email keeps its body and its link ([KI-04](known-issues.md)) |
| A dead job | Yes, by an admin, with `DELETE /api/v1/jobs/dead/{id}` or over GraphQL, and by the sweeper `JOBS_DEAD_RETENTION_DAYS` after it died. Retrying one queues it again and deletes the row |
| An order | No. It can be cancelled |
| A role assignment | Yes. An admin revokes it, or it goes with its role |
| A user in a rollout | Yes, when an admin replaces the rollout's list |
| A cache entry | It expires after 10 minutes |
| Logs, traces and error reports | Each backend keeps them as long as it is set to |

**Backups and copies.** None in the template; a project's backups and replicas copy every table, and a restore brings deleted data back. Sent emails and telemetry stay where they went. **Expectations:** account emails only; no analytics or marketing.

## Data minimization and telemetry

- **Fields that are unnecessary or prohibited:** prohibited are secrets, connection strings and email bodies in logs, traces, error reports and `Debug`, and secrets in job payloads ([AGENTS.md](../../AGENTS.md) rule 14; [conventions](../conventions.md)); unnecessary are sent bodies, still kept with working links ([THR-06](threat-model.md)).
- **Masking, aggregation, or de-identification:** hashed passwords and tokens; `Debug` that hides secrets and bodies, though types holding an address show it (none is logged); metrics by route, not path; UUIDv7 user ids (not provider users'), which reveal sign-up times.
- **Logging and analytics restrictions:** spans hold paths, which can hold ids, but no query, headers, body, user or IP address ([observability.rs](../../server/src/observability.rs)). New provider users, and admins changing rollouts, are logged by user id; internal errors log `Debug` details, which can quote rows ([error.rs](../../shared/web/src/error.rs), [KI-18](known-issues.md)); `MAIL_TRANSPORT=log` logs whole emails ([THR-07](threat-model.md), [KI-12](known-issues.md)); `grant-role` prints the address. Sentry's `send_default_pii` is off ([telemetry.rs](../../shared/platform/src/telemetry.rs)); nothing is exported until configured ([NFR-08](nonfunctional-requirements.md)); when traces are, callers' trace context and baggage are continued, and kept with queued jobs. No analytics.
- **Research and incident evidence handling:** no controlled location; a project keeps investigation copies private to its responders.

## Obligations and decisions

| Requirement or question | Source or responsible advice | Owner | Decision | Verification |
|---|---|---|---|---|
| Laws and roles; legal basis; processor agreements and transfers ([email guide](../guides/send-email.md) lists EU endpoints); notice and choices; breaches; special categories and children's data | The project's legal advice | The project | Pending | Its records, agreements, notice, procedures |
| Retention for each table and backend | The [roadmap](roadmap.md) | The project; the Maintainer for a template job | Decided by #37 for tokens, emails and dead jobs: deleted 30, 30 and 90 days after they stopped being needed, periods that each project sets ([ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)). Pending for the project's own tables and backends | `the_sweep_deletes_each_kind_of_row_once_its_retention_period_has_passed`, and the deletion checks of each port's contract |
| Requests from people: access, correction, export, deletion | Legal advice | The project; the Maintainer for tooling | Pending: none exists ([KI-16](known-issues.md)) | A tested procedure |
| Whether sent emails keep their bodies | [THR-06](threat-model.md), [KI-04](known-issues.md) | Maintainer | Decided by #32: they do not | `a_body_is_kept_only_until_the_email_is_sent_or_given_up` |
| Email tracking, which routes link tokens through the provider | Provider settings | The project | Pending | Those settings |

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:db66633315cc4a99f30f6bf27b73a78343852a6da82f50f2e92ff5b4c608c56d -->

## Verification and exceptions

Passed in CI run 47364609118 ([test report](test-report.md)): `files_are_private_to_their_owner` and `only_admins_see_dead_jobs_until_a_policy_shares_them` (access), `deleting_a_file_queues_a_job_that_removes_its_content` (deletion), `debug_output_redacts_secrets` (redaction). NFR-08: NOT RUN, reviewed only. Retention (#37): `the_sweep_deletes_each_kind_of_row_once_its_retention_period_has_passed`, and the contracts' deletion checks against memory and Postgres, passed in CI run [47585654609](https://github.com/nilesuan/bento-rs/actions/runs/47585654609) on `6653bf5`, 2026-12-06, and locally on `e7b93b6` and `879f822`, 2026-12-06. CI for `e7b93b6`: NOT RUN ([closure evidence](known-issues.md#closure-evidence)). N/A, as none exists: deletion propagation, export, backup expiry. A project with deletion duties keeps a list to reapply after restores. No exceptions.

<!-- /coderabbit-ai-generated:v1 -->

## Data used by engineering assistants

Coding agents build the template ([AI-assisted delivery](ai-assisted-delivery.md)) from a repository with no real data; their providers and settings are an open question for the Maintainer.

## Evaluation data lifecycle

N/A: no AI features, so no evaluation data.

## Telemetry and security testing data

N/A beyond the telemetry above: tests use discarded fixtures.

## Incident evidence and breach assessment

N/A: no real data ([SECURITY.md](../../SECURITY.md) covers template flaws); each project owns this.

## Operational privacy records

N/A: the template keeps none; a deletion request today needs SQL in every schema and the blob store.

## Data acquired through a transaction

N/A: no data is acquired from another organization.

## Public explanations and enforced choices

N/A: no user interface, notice or consent state; each project writes its notice from the inventory.

## Completion check

- [ ] Each data category has a necessary purpose, owner, retention rule, and deletion method. Since #37 tokens, emails and dead jobs have both; most other categories are kept until someone deletes them, and have no deletion method yet.
- [ ] Downstream systems, telemetry, backups, and restores are covered. Backups and restores are left to each project.
- [x] Applicable obligations and unresolved decisions have responsible owners.
