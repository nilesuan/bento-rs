# Data model and migration design

| Field | Value |
|---|---|
| Document ID | DOC-11 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-05 |
| Review trigger | When a migration is added; when a module, table, index or reference between modules is added or removed; when what is kept, deleted or migrated changes |
| Related work | [Architecture: data](../architecture.md#data); [ADR 0005](../adr/0005-postgres-schema-per-module.md), [ADR 0012](../adr/0012-module-resources.md), [ADR 0018](../adr/0018-keyset-pagination.md); [nonfunctional requirements](nonfunctional-requirements.md) (NFR-11, NFR-15); [privacy](privacy.md); [runbook](runbook.md); [test report](test-report.md) |

## Context and authority

This document records what bento-rs stores, and the rules that its SQL does not show. The design is in [architecture.md](../architecture.md#data).

- **Owners.** Each module owns its schema and the migration history in it (rule 4 of [AGENTS.md](../../AGENTS.md#rules)). The maintainer owns the template's schemas. A project made from the template owns its data and this document: it adds its own tables, removes what this document says about the modules it drops, and makes the decisions listed under [Lifecycle and recovery](#lifecycle-and-recovery).
- **Placement.** Every schema is in the central database (`DATABASE_URL`), unless its module has its own (`<MODULE>_DATABASE_URL`): [`config.rs`](../../shared/platform/src/config.rs).
- **Other stores**, out of scope here: the cache (only orders uses it, for 10 minutes); file contents, in the blob store ([files](../architecture.md#files)); jobs, in SQS or RabbitMQ if `JOBS_QUEUE` says so. Email and identity providers and telemetry backends keep copies ([privacy](privacy.md)).

## Entities and relationships

No foreign key crosses modules: a module holds another's ids and asks about them, where it must, through a port ([talking to another module](../architecture.md#talking-to-another-module)). The only foreign keys are inside access, and from a client secret to its service account in identity. Sensitivity is personal (about a person), secret (a password hash or a working token) or internal, until the project classifies its data.

| Entity | Purpose | Identifier | Key relationships | Source of truth | Sensitivity |
|---|---|---|---|---|---|
| `users.users` | Users | `id`; `email` unique | Other modules hold its ids | Here; an identity provider's users are copied once, at their first call ([ADR 0015](../adr/0015-identity-providers.md)) | Personal |
| `identity.credentials` | Password hash, verified address | `user_id` | One per user | Here | Secret |
| `identity.refresh_tokens` | Sessions: chains of single-use tokens | `id`; `token_hash` unique | `session_id`, `user_id` | Here | Personal; tokens hashed |
| `identity.one_time_tokens` | Tokens of email links | `id`; `token_hash` unique | `user_id` | Here | Internal; tokens hashed |
| `identity.external_identities` | A provider's user and their account (`AUTH_PROVIDER=oidc`) | `id`; `issuer` and `subject` unique together | `user_id` | The provider; the link here | Personal |
| `identity.service_accounts` | Programs that call the API ([ADR 0025](../adr/0025-service-accounts.md)) | `id`, also the OAuth client id; `name` unique | Access holds its ids, as a principal's | Admins | Internal |
| `identity.client_secrets` | A service account's client secrets | `id`; `token_hash` unique | A foreign key to `service_accounts`, deleted with it | Here; the secret itself only at the service | Secret; hashed |
| `access.policies`, `access.roles` | Policies and roles | `id`; `name` unique | Joined by `role_policies` | Built-ins: the code, at each start. Others: admins | Internal |
| `access.role_policies`, `access.role_assignments` | Attachments; who holds a role | `role_id`, `policy_id`; `principal_id`, `role_id` | Foreign keys to both tables; `principal_id`, a user's or a service account's id | Admins, `bento grant-role` | Internal; personal |
| `access.groups`, `access.group_members` | Groups; who is in them | `id`, with `name` unique; `group_id`, `principal_id` | Members: a foreign key to `groups`; `principal_id`, a user's or a service account's id | Admins | Internal; personal |
| `access.group_roles`, `access.group_policies`, `access.principal_policies` | A group's roles and policies; policies attached to a user or a service account | `group_id`, `role_id`; `group_id`, `policy_id`; `principal_id`, `policy_id` | Foreign keys to `groups`, `roles` and `policies`; `principal_id` | Admins | Internal; personal |
| `access.changes`, `identity.changes` | Who changed policies, roles, groups and what principals hold; who created and deleted service accounts, and created and revoked client secrets; and when ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)) | `id` | `actor_id` and `principal_id`, a user's or a service account's id; `resource` and `related`, URNs. No foreign key, so a record outlives what it names | Here: written with each change, never changed or deleted | Internal; personal |
| Revoked tokens, in Redis on the identity module's cache server, or in memory without one | Access tokens refused before they expire ([ADR 0026](../adr/0026-revoke-access-tokens.md)) | `identity:revoked:session:<id>`, `identity:revoked:principal:<id>`; `identity:revoked:began` | A session's, a client secret's, a service account's or a deleted user's id; no value. The second the list began, which never expires | Here: an entry for an hour and a minute, the longest an access token may live; a deleted user's, `APP_REQUEST_TIMEOUT_SECS` longer ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)) | Internal |
| `features.rollouts` | Who a feature is on for | `id`; `feature` unique | `users` holds user ids; `updated_by` a user's or a service account's | Admins | Internal |
| `notifications.notifications` | Email outbox | `id` | `recipient` is an address; `account_id`, when set, the identity account the email is about, not checked against identity | Here until sent | Personal; secret |
| `files.files` | File records | `id`; `blob_key` unique | `owner_id`; content under `blob_key` | Record here, content in the store | Personal |
| `jobs.jobs`, `jobs.dead_jobs` | Jobs waiting (`JOBS_QUEUE=postgres`); jobs that died, under any queue | `id` | `kind`, declared by a module | Here | Internal; payloads can name people |
| `orders.orders` | Example orders | `id` | `customer_id` | Here | Personal |

## Data dictionary

The migrations hold every type, null rule, check and index: [users](../../modules/users/infrastructure/migrations/20261204000001_create_users.sql), [orders](../../modules/orders/infrastructure/migrations/20261204000002_create_orders.sql), notifications ([1](../../modules/notifications/infrastructure/migrations/20261204000003_create_notifications.sql), [2](../../modules/notifications/infrastructure/migrations/20261205234850_index_recipients.sql)), access ([1](../../modules/access/infrastructure/migrations/20261204000004_create_policies_and_roles.sql), [2](../../modules/access/infrastructure/migrations/20261205010527_create_groups.sql), [3](../../modules/access/infrastructure/migrations/20261205233956_create_changes.sql)), identity ([1](../../modules/identity/infrastructure/migrations/20261204000005_create_identity.sql), [2](../../modules/identity/infrastructure/migrations/20261204090100_create_external_identities.sql), [3](../../modules/identity/infrastructure/migrations/20261205014746_create_service_accounts.sql), [4](../../modules/identity/infrastructure/migrations/20261205235150_create_changes.sql)), [files](../../modules/files/infrastructure/migrations/20261204061514_create_files.sql), [features](../../modules/features/infrastructure/migrations/20261204080321_create_rollouts.sql), [jobs](../../modules/jobs/infrastructure/migrations/20261204130754_create_jobs.sql). Retention is under [Lifecycle and recovery](#lifecycle-and-recovery).

- **Identifiers** come from code, and every primary key is made of them ([ADR 0028](../adr/0028-uuid-primary-keys.md)). Users, orders, files, notifications, jobs, sessions, job leases, service accounts, client secrets, roles, policies, groups and records of changes get a UUIDv7 (`Uuid::now_v7()`) from the domain or the kernel; refresh and one-time tokens, links to a provider's users and rollouts get one from their adapter, as the key of their row. A built-in role or policy gets a UUIDv8 derived from its name, so that instances installing it at once agree. An identity provider's user gets a UUIDv8 derived from issuer and subject, so that racing first calls make one account ([`external.rs`](../../modules/identity/domain/src/external.rs)). No column has a default except sqlx's `installed_on`.
- **Times** are `timestamptz` in UTC, truncated to microseconds by `SystemClock`, so that a time reads back as written ([`clock.rs`](../../shared/kernel/src/clock.rs)).
- **Enumerations** are `text` with a `CHECK`: a new value needs a migration and a change to the adapter's mapping. **Money** is `orders.total_cents`, with no currency: a `BIGINT`, though orders take at most 2,147,483,647 cents, which GraphQL's `Int` holds. An order stored before #39, or by an earlier release while one still runs, may hold more; GraphQL answers its total with a field error, and REST sends it whole ([API contract](api-contract.md#findings)).

| Entity and field | Rule or meaning beyond the SQL |
|---|---|
| `users.users.email` | Trimmed and lower-cased before the unique check; at most 254 bytes |
| `users.users.name` | Trimmed; 1 to 100 characters |
| `identity.credentials.password_hash` | Argon2id, in PHC format |
| `identity.credentials.email_verified_at` | Set once: by the first verification, or by a password reset |
| `identity.refresh_tokens.expires_at` | `AUTH_REFRESH_TOKEN_TTL_SECS` (30 days by default) after the token is issued |
| `identity.refresh_tokens.revoked_at` | Set for a session at sign-out or when a used token is reused, and for all of a user's sessions at a password reset |
| `identity.one_time_tokens.expires_at` | 48 hours to verify an address, 1 hour to reset a password. A reset marks the user's other reset tokens used |
| `identity.service_accounts.description` | Up to 1,000 characters |
| `identity.client_secrets.token_hash` | SHA-256 of a secret of 256 random bits, which only the service keeps |
| `identity.client_secrets.expires_at` | 1 to 365 days after creation, 90 by default. At most two of a service account's secrets work, unrevoked and unexpired: creating one locks the service account and counts them first |
| `identity.client_secrets.revoked_at` | Set once: revoking again keeps the first time |
| `identity.client_secrets.last_used_at` | Set at each exchange for an access token |
| `access.policies.document` | Canonical form, in `json` because `jsonb` would reorder it. Names only what modules declare (`MODULE_ACCESS`) |
| `access.policies.built_in_revision`, `access.roles.built_in_revision` | The revision of the built-ins, `BUILT_INS_REVISION`, that last wrote a built-in; null for one written before #36, and for an admin's. A save never lowers it, and a build leaves what a later revision wrote ([ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)) |
| `access.changes`, `identity.changes` | One row per change that changed something, saved in the change's transaction. `actor_kind` is `user`, `service_account`, `system` (startup and the `bento` commands) or `anonymous`; `actor_id` is null exactly for the last two. `action` is the action the use case asked for. `resource` is what it acted on, and `related` the other resource it linked, by URN; `principal_id` is whom it gave something to or took it from, or the service account concerned. No secret or hash, and users, service accounts and client secrets only by id. But the URNs in `resource` and `related` name policies, roles and groups by the names admins gave them (`urn:bento::access:role/support`), and keep those names for good, after what they name is deleted |
| `access.role_assignments` | The user or service account existed when assigned. `principal_id` holds either's id. The implicit roles, `authenticated`, `service` and `anonymous`, are never assigned |
| `access.group_members`, `access.principal_policies` | The user or service account existed when added, or when the policy was attached. `principal_id` is not checked against the users or identity module afterwards. Deleting a service account, or a user, deletes its rows here and in `role_assignments` |
| `access.group_roles` | The implicit roles are never given to a group |
| `features.rollouts.feature` | `<module>:<PascalCase>`, declared in code. A removed feature's row stays, so its name is never declared again ([rollouts](../architecture.md#rollouts)) |
| `features.rollouts.users` | Not checked against the users module |
| `notifications.notifications.body` | As the sending module wrote it ([finding 1](#findings-from-reading-the-code)) |
| `notifications.notifications.next_attempt_at` | A claim moves it 5 minutes ahead, as a lease. Up to 5 attempts, after 1, 2, 4 and 8 minutes; a refusal fails at once |
| `files.files.name` | Trimmed; no `/`, `\`, control or text-direction characters; not `.` or `..` |
| `files.files.blob_key` | The file's id at upload. Unique, so that deleting one record never deletes another's content |
| `jobs.jobs.payload` | JSON of at most 64 KiB, for a declared `kind`. By rule, ids and never secrets ([guide](../guides/run-work-in-the-background.md#3-queue-jobs-from-a-use-case)) |
| `jobs.jobs.run_at`, `lease` | A claim moves `run_at` to the end of the lease (the longest timeout plus a minute) and sets `lease`; only that lease can end the try |
| `jobs.jobs.last_error`, `jobs.dead_jobs.error` | Cut to 2,000 characters |
| `jobs.jobs.passed_over_at` | When a worker that does not know the job's kind first gave it back untried; null otherwise. A worker that knows the kind clears it when its try fails and gives the job back (`retry`). A try that never ends, as when its worker stops, leaves it, so the day still counts from the first pass-over. A day after it, the job dies ([ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)) |
| `orders.orders.customer_id` | A user who existed when the order was placed |

## Integrity and access

- **In the database:** what the migrations declare. The access adapter turns its foreign-key failures into `access.unknown_role`, `access.unknown_policy`, `access.unknown_group` and `access.policy_in_use`.
- **In the code:** every format, when a value is made; references to users and service accounts where it matters (an order's customer, a role's holder, a group's member, a principal's policy); changes of state (an order is cancelled once, a notification leaves `pending` once); built-ins, read-only through the API. On reading, users, files, notifications, access and features check each row again, orders and identity only their enumerations and hash lengths, jobs nothing. A row that fails is an internal error whose log names the table.
- **Transactions:** every write to access, and creating and deleting a service account and creating and revoking a client secret, saves its record of change in its own transaction, so that neither is saved without the other ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). Beyond that, three span several statements. Retiring a built-in policy that the code lists as retired detaches it from every role, group and principal, then deletes it. Creating a built-in role attaches the built-in policies that already exist, in the same transaction, as creating a built-in policy attaches its roles. Creating a client secret locks its service account, counts the secrets that work, then inserts, so that two at once cannot make a third. Races are settled inside one statement: claims take due rows `FOR UPDATE SKIP LOCKED` and move their due time; a single-use token is spent by `UPDATE ... WHERE used_at IS NULL`, and a refresh that loses counts as reuse; linking an identity, attaching, assigning, adding a member and queuing use `ON CONFLICT`. Where a step writes twice, a failure between leaves a user without a credential (sign-up; a password reset repairs it), content without a record (upload, deletion; logged), a service account without its grants, which access records (deleting it again finishes), or no email ([ADR 0010](../adr/0010-notifications-module.md)).
- **Last write wins** for credentials, policies, roles, rollouts and orders, written back whole with no version column ([findings 4 and 5](#findings-from-reading-the-code)).
- **Replicas:** only the lists of users, orders, files, service accounts, dead jobs and records of changes read from the reader (`DATABASE_READ_URL`, if set). A service account's client secrets are read from the writer.
- **Authorization** is in the use cases ([security](../architecture.md#security)). The database has one login per URL and no row-level security.
- **Encryption:** passwords are Argon2id hashes, and tokens and client secrets SHA-256 hashes, but the outbox keeps link tokens in its bodies ([finding 1](#findings-from-reading-the-code)). No column is encrypted. TLS is the connection string's choice (sqlx is built with rustls); encryption at rest is the database service's.
- **Indexes:** list indexes are filter, time, id ([conventions](../conventions.md#lists)), for keyset paging ([ADR 0018](../adr/0018-keyset-pagination.md)). The others serve revoking sessions, voiding reset tokens, claiming due rows, access's foreign keys, erasing a deleted user, by id (`external_identities_user_idx` among them) or, in the outbox, by the account an email is about (`notifications_account_idx`) and by address (`notifications_recipient_idx`, on `lower(recipient)`), and, since #37, finding the rows past their retention period (`refresh_tokens_expires_at_idx`, `one_time_tokens_expires_at_idx`, and `notifications_settled_idx` on sent and failed emails).
- **Audit:** since #43, `access.changes` and `identity.changes` record who changed what callers may do, and when, and each record is logged too ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)); admins read them at `GET /api/v1/access/changes` and `GET /api/v1/identity/changes`. The tables themselves keep no author: the records do. Rollouts record who set them last, and each change is logged, but keep no history; nor do users, orders, files or jobs.

## Migration and compatibility

- **Where and when.** In each module's `infrastructure/migrations/`, named as rule 10 of [AGENTS.md](../../AGENTS.md#rules) says, and embedded in the binary by `sqlx::migrate!`. With `DATABASE_RUN_MIGRATIONS=true`, the default, every `bento` command migrates as it starts; `bento migrate` migrates and exits ([`main.rs`](../../server/src/main.rs)). Every database, replicas included, must answer first; then each module migrates through its own writer.
- **How (sqlx 0.9.1).** An advisory lock makes instances take turns. The schema and history table are created if missing, so the login needs the right to create schemas. An applied migration that changed or is missing from the binary stops the run. Each migration runs in its own transaction.
- **A merged migration is never edited** ([NFR-11](nonfunctional-requirements.md)): an edit fails every later run with a checksum error. Merged means on `main` ([ADR 0027](../adr/0027-merged-means-on-the-default-branch.md)). Since #22, CI's Migrations job fails a pull request that edits one, and checks each new one against the [rules for changing the schema](../guides/change-the-database-schema.md). #26 rewrote the access, identity and features migrations before any reached `main`: a database that ran their earlier versions refuses them until those schemas are dropped.
- **Existing and proposed versions.** The thirteen migrations above create tables and indexes only. None is proposed for 0.1.0.
- **Expand, backfill, cutover and removal:** since #22, the [guide to changing the schema](../guides/change-the-database-schema.md#common-changes): expand in one release, backfill from a job in batches, switch reads once the backfill is done, and remove in a release after the one that stopped using the old shape. No migration has changed existing data yet. Removing a module leaves its schema in place.
- **Mixed versions:** since #22, a migration must leave the running release working, during the rollout and after a rollback ([the rules](../guides/change-the-database-schema.md#the-rules)), and `cargo xtask migrations` checks what it can of that. [Finding 3](#findings-from-reading-the-code) says what the code does.
- **Validation:** only the migrator's checks. `/health/ready` checks that the databases answer, not their schema.
- **Failure:** a failed migration is rolled back and stops the command, naming the module; modules before it stay migrated. There are no down migrations: recovery is forward, or a restore.
- **Backups before migrating:** the project's decision.

## Lifecycle and recovery

- **Creation, archival, propagation.** Use cases create rows, and every command but `bento migrate` installs the built-ins as it starts. Nothing is archived, and no change reaches the copies held elsewhere.
- **Deleted:** a file's record on request, then its content by a job, retried while the store fails; a job in `jobs.jobs` once done or dead; a dead job when an admin deletes or retries it; roles and policies other than built-ins, attachments and assignments, by admins; a service account by admins, with its client secrets and its rows in access; a user by admins, with their rows in every module and their files' contents, by jobs ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)), and the rows that requests still running when the account went wrote for them, by the erasure's last pass. Since #37, the sweeper deletes, every hour, what is past its retention period ([ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)): refresh and email-link tokens `AUTH_TOKEN_RETENTION_DAYS` (30) after they expired, client secrets as long after they expired or were revoked, sent and failed emails `MAIL_RETENTION_DAYS` (30) after their last try, and dead jobs `JOBS_DEAD_RETENTION_DAYS` (90) after they died, but not an erasure's, `users:EraseUserData` or `files:EraseOwnerFiles`, which waits for an admin. A built-in policy that leaves the code is deleted at the next start; a built-in role that leaves it becomes ordinary.
- **Never deleted, but with their user:** users, orders, credentials, identity links, a notification while it is pending, a user's place in rollouts, and, behind an identity provider, the tokens that the built-in accounts left. **Never deleted:** rollouts, records of changes, which are kept for good by design, a deleted user's id in them included ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)), migration history, the schemas of removed modules, and file contents that a failure orphaned.
- **Correction:** no API changes a user, an order's total or a file's name. A correction is SQL that keeps values the domain accepts, since most adapters check rows as they read them.
- **Erasure:** `DELETE /api/v1/users/{id}`, by admins. The account goes at once; a `users:EraseUserData` job erases the rest: by user id in identity, access, orders, files and rollouts; in the outbox, by the account an email is about, and by address for one about no account. It runs at once and again two minutes later, with the default timeouts, for what requests still running wrote, and each pass is tried again until every module has erased its part. A dead one keeps the user's id and address in its payload until an admin retries or deletes it, however long that takes: the sweep passes over it ([privacy](privacy.md)). The files' contents in the blob store go by jobs of the files module's own, which the erasure queues and does not wait for: a `files:DeleteContent` job for each file, and, past 100 files, a `files:EraseOwnerFiles` job for each next 100. The erasure can end while they wait; one that dies, after its 10 tries, leaves the content, or the files it had left, until an admin retries it, and a dead `files:DeleteContent` job is swept `JOBS_DEAD_RETENTION_DAYS` after it died, which leaves its content for good ([ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)): watch the dead jobs of all three kinds ([RB-05](runbook.md#rb-05-handle-dead-jobs)). The records of changes in access and identity hold users' ids, as actor, principal and in URNs, and are kept for good, a deleted user's included: they name no one without the users table ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). Taking away the user's roles, groups and policies adds one, by the system: `users:DeleteUser` on the user.
- **Backup and restore:** none in the template; Postgres, the blob store and a broker would be backed up apart. A restore can leave records without content (download answers 500) or content without records. It brings back old passwords, and used or revoked refresh tokens until they expire; it resends notifications and reruns jobs done since the backup, which handlers must survive. The cache is not restored.

**Each project decides:** backups, and how a restore is tested; recovery objectives ([NFR-15](nonfunctional-requirements.md)); how long tokens, notifications, dead jobs and its own data are kept (for the first three, `AUTH_TOKEN_RETENTION_DAYS`, `MAIL_RETENTION_DAYS` and `JOBS_DEAD_RETENTION_DAYS`); what of a person's data it must keep when erasing them, and who may ask; whether migrations run at start or as a deploy step, and what a migration keeps working for the version before; database logins, TLS and encryption at rest; which modules get their own database or read a replica.

## Evidence

CI run [47364609118](https://github.com/nilesuan/bento-rs/actions/runs/47364609118), on commit c615b15, passed its four jobs. Its test job ran `cargo test --workspace --locked -- --include-ignored` against Postgres 18, S3Mock, ElasticMQ, RabbitMQ and Valkey: 578 passed, 0 failed.

| Invariant or migration step | Test method | Build and data scope | Result | Evidence |
|---|---|---|---|---|
| Every module's migrations apply to an empty database | `#[sqlx::test]`, a fresh database per check; [`telemetry.rs`](../../server/tests/telemetry.rs) starts `bento` with migrations on | c615b15, CI services | PASS | The run above |
| Postgres adapters behave as the in-memory ones: paging both ways, duplicate email, access's foreign keys, single-use tokens, claims made at once; nothing is written through the reader | Contract suites, `modules/*/infrastructure/tests/contract.rs`, each with a read-only reader | As above | PASS | The run above |
| Migration names; each history in its own schema | Architecture test ([`architecture.rs`](../../xtask/src/architecture.rs)) | As above | PASS | The run above |
| An edited migration, or an older binary on a newer schema, is refused | None; sqlx's source was read | None | NOT RUN | None |
| A deep page costs what the first does | ADR 0018's measurement, its build not recorded | Unknown | NOT RUN | [ADR 0018](../adr/0018-keyset-pagination.md) |
| A restore of Postgres with the blob store | None | A project's deployment | NOT RUN | [Runbook](runbook.md) |

### Findings from reading the code

Each is tracked: 1 as [KI-04](known-issues.md), 2 as [DEBT-07](tech-debt.md), 3 as [KI-14](known-issues.md), 4 as [KI-19](known-issues.md), and 5 and 6 in [DEBT-09](tech-debt.md).

1. **Link tokens in plain text.** The outbox stores each email's body ([`postgres.rs`](../../modules/notifications/infrastructure/src/postgres.rs#L110)), and identity's emails carry working links to verify an address or reset a password ([`mailer.rs`](../../modules/identity/infrastructure/src/mailer.rs)) until used or expired (48 hours, 1 hour). This contradicts the [identity migration's comment](../../modules/identity/infrastructure/migrations/20261204000005_create_identity.sql#L1-L2), "Secrets are never stored" in [architecture.md](../architecture.md#data), and rule 14 of [AGENTS.md](../../AGENTS.md#rules). Fixed by #32 for sent and failed emails, whose body the outbox empties; a pending email still holds its link.
2. **No `build.rs` in features and jobs.** The other six infrastructure crates rebuild when `migrations/` changes ([users' `build.rs`](../../modules/users/infrastructure/build.rs)). Without one, an incremental build can miss a new migration file, as sqlx's documentation of `migrate!` warns.
3. **Mixed versions and rollback.** An older binary that starts with migrations on stops against a schema a newer one migrated. An older instance that starts makes the built-in roles it does not know ordinary, and deletes the built-in policies it does not ship; if the newer version added a role, a newer instance then refuses to start ([`install_built_ins.rs`](../../modules/access/application/src/install_built_ins.rs#L82)). An older worker buries jobs of kinds it does not declare ([`claim_jobs.rs`](../../modules/jobs/application/src/claim_jobs.rs#L42-L44)). Fixed by #32 for the built-ins an older build does not know, which it leaves, and by #36 for those a later revision of the built-ins wrote, which it leaves too, and for jobs of a kind it does not declare, which it passes over for a day before they die ([ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)). A build from before #36 still behaves as above.
4. **Lost update.** Verify-email writes back the whole credential it read ([`verify_email.rs`](../../modules/identity/application/src/verify_email.rs#L41-L49)), so it can undo a password reset made at the same moment.
5. **Cancel race.** Cancelling an order reads, then writes with no condition ([`cancel_order.rs`](../../modules/orders/application/src/cancel_order.rs#L42-L58)): two cancels at once both succeed.
6. **Characters or bytes.** `EmailAddress` documents at most 254 characters but checks 254 bytes ([`email.rs`](../../modules/notifications/domain/src/email.rs#L5-L16)).

## Dataset authority and correction

N/A: the template ships schemas but no dataset. Each schema is the only copy of its module's data, except file contents and a provider's accounts; correction is under [Lifecycle and recovery](#lifecycle-and-recovery).

## Schema and consumer coexistence

N/A: in 0.1.0 each schema has one shape, read only by its own module; moving between configurations leaves data where it was ([ADR 0015](../adr/0015-identity-providers.md), [ADR 0012](../adr/0012-module-resources.md), [swapping an adapter](../architecture.md#swapping-an-adapter)).

## Domain meaning and persistence mapping

Each table holds one module's aggregates, rebuilt as domain types by its adapter in `infrastructure/src/postgres.rs`, which implements a port from `domain/src/ports.rs` and passes the checks in `infrastructure/tests/contract.rs`. Formats and changes of state hold in domain code, uniqueness, access's foreign keys and the checks in storage, and races in single statements. A transaction across statements keeps a change and its record together.

## Completion check

- [x] Field meanings and integrity rules are explicit.
- [ ] Migration, compatibility, and recovery limits are defined. Open: a rule for mixed versions, backups and recovery objectives.
- [ ] Data handling and verification link to accountable owners and evidence. CI covers migrations and the contract suites; migration refusal and restores are NOT RUN.
