# Application threat model and treatment record

| Field | Value |
|---|---|
| Document ID | DOC-13 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-05 |
| Review trigger | A new module, adapter, route, mutation, role or built-in policy; a change to authentication, authorization, an input-parsing dependency, or what a module stores or logs; a security report, or an incident that reaches the template. A project reviews its own copy before it faces the internet, and on the same triggers |
| Related work | [FR-04 to FR-08, FR-11](prd.md); [NFR-06 to NFR-08](nonfunctional-requirements.md); ADRs [0008](../adr/0008-identity-module.md), [0009](../adr/0009-access-module.md), [0015](../adr/0015-identity-providers.md), [0025](../adr/0025-service-accounts.md); [architecture: security](../architecture.md#security); [risks](risks.md); [known issues](known-issues.md); [SECURITY.md](../../SECURITY.md) |

## Scope and decision

**Scope.** The `bento` binary at `c615b15`, the 0.1.0 candidate, with its default adapters: built-in accounts; Postgres for every module and for jobs; local file storage; SMTP; no cache; logs to stdout only. Other adapters count where they add a flow or threat.

**Decision.** Are the template's controls fit to copy, and what must a project add before it faces the internet? Not whether a deployment is secure.

**Legitimate goals.** Users manage their own data; support reads users, orders and rollouts; admins manage roles, policies, rollouts and dead jobs; operators run commands. The examples model no real business rule: an order's total is whatever the client sends.

**Participants.** A coding agent drafted it from the code and tests ([AI-assisted delivery](ai-assisted-delivery.md)); the Maintainer reviews it. There has been no independent security review.

**Excluded, the project's:** client apps and the web app at `APP_WEB_URL`; the proxy and its TLS; hosting and networks; how stores are configured and reached; backups and restores; secret storage; deployment pipelines; providers' security and configuration; what a project adds.

## Assets actors and unwanted outcomes

| Asset or business guarantee | Owner and sensitivity | Legitimate actor/action | Adversary capability or misuse | Consequence |
|---|---|---|---|---|
| Credentials: passwords, `AUTH_JWT_SECRET`, tokens, client secrets, email links | Identity, notifications; secret | Users sign in and open links; programs trade client secrets for tokens; the server signs | Guesses passwords; steals the secret, a token, a client secret, or a link from outbox, log, CI variable or mailbox | Takeover; impersonation |
| Roles and policies | Access; integrity | Admins write, requests read | Takes over an admin; writes a broad policy | Privilege escalation |
| Personal data, file contents | Each module; personal | Owners, support, admins | Reads others' data; enumerates; uploads hostile content | Disclosure; script on the API's origin |
| Outbox and jobs | Notifications, jobs; personal, secret bodies | Workers; admins | Reads tables or broker; writes the queue; bulk email | Links exposed; content deleted; spam |
| Availability | The project | Every caller | Floods Argon2 sign-ins, GraphQL, uploads, email | Outage, cost |
| Telemetry, secrets, the build | The project; Maintainer for the build | Operators; CI | Reads backends or environment; taints a dependency | Disclosure; store access; code in every project |

**Actors:** anonymous callers; users and their victims; programs, as service accounts; support; admins; operators, as the system; readers of copies, backups or replicas; providers; the network; dependencies; a developer leaving a development setting on in production.

## Security decomposition and trust

| ID | Boundary | Assumption (unverified) |
|---|---|---|
| TB-01 | Internet, through the project's proxy, to the HTTP surface | The proxy terminates TLS for the plain-HTTP server. With `APP_CLIENT_IP_HEADER` set, only the proxy reaches the server, and it sets that header to the caller's IP address |
| TB-02 | Server to Postgres and replica | Only the server and operators reach them, privately or over verified TLS |
| TB-03 | Server to blob store | Only the server reads or writes it |
| TB-04 | Worker to SMTP relay or email API, then recipient | The relay or provider keeps mail to itself |
| TB-05 | Server to job queue | Only the server writes to it |
| TB-06 | Server to identity provider; its tokens in | It authenticates people and states truthfully whether addresses are confirmed |
| TB-07 | Server to stdout, OTLP, Sentry | Only the project's operators read them |
| TB-08 | Operator shell to `bento` commands | Only trusted operators hold the production environment |
| TB-09 | Server to cache | Only the server writes to it |
| TB-10 | Mailbox, through the web app, to the API | The web app posts link tokens, and keeps them out of logs, analytics and `Referer` |

Assumed everywhere: a correct clock, which every expiry relies on, and each environment's own secrets, in a secret store.

| Flow ID | Source and destination | Data and classification | Identity/authority crossing | Protocol and validation | Trust boundary and assumption |
|---|---|---|---|---|---|
| F-01 | Client to `/api/v1/auth/*` and their GraphQL mutations | Address, name, password, tokens; personal, secret | Anonymous to user | REST bodies up to 2 MB; domain types | TB-01 |
| F-02 | Client to other REST routes | Bearer token, ids, data; personal | Token to a `kernel::Actor` ([who is calling](../architecture.md#who-is-calling)) | `resolve_actor`; use cases authorize | TB-01 |
| F-03 | Client uploads and downloads files | Content, name, type; personal | Uploader becomes owner | `FILES_MAX_BYTES` (10 MiB default); checked before storing; downloads are attachments | TB-01, TB-03 |
| F-04 | Client to `POST /graphql`; `GET` is GraphiQL | Operations, batches; personal | As REST | A JSON body up to 2 MB; a batch up to 10; one costly field per request; depth 10, complexity 1,000 per operation | TB-01 |
| F-05 | Server and workers to Postgres | Rows, hashes, email bodies with links; personal, secret | Database user; a schema per module | TLS per `sslmode`; the default, `prefer`, falls back to plain | TB-02 |
| F-06 | Server and job worker to blob store | Contents by file id; personal | File permissions or AWS credentials | Files, or S3 over HTTPS (`http://` if the endpoint says so) | TB-03 |
| F-07 | Worker to relay or API, then recipient | Recipient, subject, body with name and link; personal, secret | SMTP login or API key | `smtps://` or `?tls=required`, else plain; APIs HTTPS, no redirects | TB-04 |
| F-08 | Server to queue to worker | Kind, payload (a file key), trace headers; internal | Queue credentials | Postgres; SQS, HTTPS by default; RabbitMQ `amqp://` or `amqps://` | TB-05 |
| F-09 | Server to provider discovery and keys; its tokens in | Keys; subject, address, `email_verified`, name; personal | Provider user to a user | HTTPS (http on loopback); bounded redirects, timeouts, sizes ([oidc.rs](../../modules/identity/infrastructure/src/oidc.rs)) | TB-06 |
| F-10 | Server to stdout, OTLP, Sentry | Logs, spans, metrics, errors; personal where an event holds it | Export keys | OTLP and Sentry only if configured | TB-07 |
| F-11 | Operator to `bento` commands | Addresses, roles, policies; personal | The system actor | Environment and database credentials | TB-08 |
| F-12 | Server to cache | `customer-exists:<user id>`, 10 minutes; revoked sessions and principals, by id, for an hour and a minute, a deleted user for the request timeout more, and the second the list began; internal | Cache credentials | Redis; TLS with `rediss://` | TB-09 |
| F-13 | Mailbox to web app to `verify-email` or `reset-password` | Link token in a query string; secret | Holding the link | Once, one purpose, before expiry | TB-10 |
| F-14 | Program to `POST /api/v1/auth/token`, then to other routes as F-02 | Client id and secret; access token; secret | Service account to a `kernel::Actor` ([ADR 0025](../adr/0025-service-accounts.md)) | Form body; HTTP Basic or the form, not both; the secret's hash looked up, unexpired and unrevoked ([oauth.rs](../../modules/identity/api/src/oauth.rs)) | TB-01 |

```mermaid
flowchart LR
  subgraph internet["TB-01: the internet"]
    client["Client: app, browser or server"]
    mailbox["Recipient's mailbox"]
    webapp["Web app at APP_WEB_URL (the project's)"]
  end
  proxy["Reverse proxy with TLS (the project's)"]
  subgraph bento["bento: serve and work"]
    edge["Request id, trace, timeout, resolve_actor"]
    usecases["Handlers, resolvers and use cases, with the authorizer"]
    workers["Notification worker and job worker"]
  end
  operator["Operator: bento commands, as the system (TB-08)"]
  db[("Postgres, one schema per module, and a read replica (TB-02)")]
  blobs[("Blob store: directory or S3 (TB-03)")]
  queue[("Job queue: Postgres, SQS or RabbitMQ (TB-05)")]
  cache[("Cache: Redis or Valkey (TB-09)")]
  mail["SMTP relay or email API (TB-04)"]
  idp["Identity provider (TB-06)"]
  telemetry["stdout, OTLP backend, Sentry (TB-07)"]

  client -- "F-01 to F-04, F-14" --> proxy --> edge --> usecases
  edge -- "F-09" --> idp
  usecases -- "F-05" --> db
  usecases -- "F-06" --> blobs
  usecases -- "F-08" --> queue --> workers
  usecases -- "F-12" --> cache
  workers -- "F-05" --> db
  workers -- "F-06" --> blobs
  workers -- "F-07" --> mail --> mailbox
  mailbox -- "F-13" --> webapp -- "F-13" --> proxy
  bento -- "F-10" --> telemetry
  operator -- "F-11" --> db
```

The elements map to the [C4 model](c4.md). Errors follow [architecture: errors](../architecture.md#errors); admin routes use the same policies; CI deploys and publishes nothing.

## Threat discovery and coverage

**Method.** STRIDE prompts on each flow and store; abuse cases for the account flows, roles, policies, uploads, deletion and dead jobs. Sources: the code, tests and docs, and the crates where a behaviour depends on them. Nothing was probed live; exclusions are under [Scope](#scope-and-decision). Rows give STRIDE categories and flows; flows give boundaries.

**Reviewed, low, no row:** CSRF (bearer tokens only; cookies would need protection); public health probes (process and database status only); caller-chosen request ids and trace context (misleading, granting nothing); a 403 naming the action and resource asked for; a written cache entry, faking a user's existence for 10 minutes (a failing cache is skipped); a silent provider, which stops startup; connection floods, left to the proxy (not verified); guessing client secrets at the token endpoint (256 random bits; one answer for every failure; a hash and an indexed read each, no Argon2).

## Threat and treatment ledger

Unmarked controls exist; "Proposed" ones lower no risk until built and tested. PASS: passed in CI run 47364609118 ([verification](#verification-and-security-review)).

| Threat ID and scenario | Flow/asset and precondition | Impact and likelihood basis | Proposed or existing control | Treatment owner and due boundary | Verification and residual decision |
|---|---|---|---|---|---|
| THR-01 (S). Password guessing at sign-in | F-01, F-04 | Takeover, admins included; likely once exposed: no rate limit, lockout or second factor | Argon2id ([passwords.rs](../../modules/identity/infrastructure/src/passwords.rs)); 12 to 128 characters; one error for all failures. Proposed: rate limits counting GraphQL operations | Maintainer decides ([RISK-03](risks.md), [KI-02](known-issues.md)), else the project | PASS: `signing_in_needs_the_right_password`. Open |
| THR-02 (I). Account enumeration | F-01 | Targets for THR-01 and phishing | Decoy verification at sign-in; resets always answer 202; sign-up answers `users.email_taken`. Unknown-address resets write nothing, so timing may differ ([password_reset.rs](../../modules/identity/application/src/password_reset.rs)) | Maintainer; the project | PASS: `unknown_emails_get_no_link_and_no_error`. Timing not measured; sign-up's disclosure accepted (ADR 0008) |
| THR-03 (D). One `POST /graphql` with a huge body, a long batch or many aliased `signIn` | F-04 | Memory and CPU exhausted; THR-01 past per-request limits, at a 19 MiB Argon2 hash each | Depth and complexity limits per operation ([graphql.rs](../../server/src/graphql.rs)); 30 s timeout. Since #20 ([KI-10](known-issues.md)): a 2 MB body, read as JSON, never multipart; a batch of up to 10; one field that hashes or checks a password, or sends an email, per request ([app.rs](../../server/src/app.rs), [costly.rs](../../shared/web/src/costly.rs)) | Maintainer, done in #20 | Local PASS reported in #20, not the CI run that the ledger's PASS means: `a_request_runs_one_costly_field_whatever_its_aliases`, `a_batch_tries_one_password`, `a_batch_holds_up_to_ten_operations`, `a_body_over_two_megabytes_is_refused_unread`, `a_body_that_is_not_graphql_gets_a_problem_response`. CI for #20 is pending. Open: THR-01 |
| THR-04 (D). Bulk email: sign-ups with others' addresses, repeated resets | F-01, F-07 | Unwanted mail with up to 100 characters of caller text (the name); sender reputation | New verification links go only to the caller's own address ([verify_email.rs](../../modules/identity/application/src/verify_email.rs)); resets only to accounts. Proposed: rate limits | The project ([KI-02](known-issues.md)) | PASS: `signed_in_users_can_ask_for_a_new_verification_link`. Open |
| THR-05 (S). Tokens forged with a known `AUTH_JWT_SECRET` | F-02: leaked, or the `.env.example` value deployed | Impersonation of anyone | HS256; issuer, expiry and subject checked; secrets under 32 bytes, and the published example, refused ([jwt.rs](../../modules/identity/infrastructure/src/jwt.rs)); `.env.example` holds no secret (#19, [KI-11](known-issues.md)) | The project keeps its secret secret | PASS in CI run 47364609118 (`c615b15`): `refuses_other_secrets_issuers_and_tampering`. Local PASS reported in #19: `the_published_example_secret_is_refused`; also passed on `2e03803` in [CI run 47419320308](https://github.com/nilesuan/bento-rs/actions/runs/47419320308/job/145343681076). CI for this revision of #19 is pending. Open: a leaked secret |
| THR-06 (I, S). Working links read from the outbox or a copy of it | F-05, F-13: resets under an hour old, verifications under 48 hours | Takeover by reset; addresses confirmed by strangers | Links expire and work once. Since #32 the outbox empties a body once its email is sent or given up on, so only pending emails hold links, in plain text | Maintainer ([KI-04](known-issues.md), fixed by #32); deleting old rows is [KI-05](known-issues.md) | PASS: `links_expire_and_only_work_for_their_purpose`. `a_body_is_kept_only_until_the_email_is_sent_or_given_up` passed in CI run [47567243359](https://github.com/nilesuan/bento-rs/actions/runs/47567243359) on `c57de0e` (#32), and locally on `0dd03e5`. Mitigated |
| THR-07 (I). `MAIL_TRANSPORT=log` outside development | F-07, F-10 | Before #32, every email, link included, at INFO in stdout: as THR-06. Since, the recipient and subject only, and no email reaches anyone | Since #32 the body is never logged, and the event's target keeps it out of exported telemetry. Documented as development only ([send email](../guides/send-email.md)); not refused ([main.rs](../../server/src/main.rs)) | Maintainer ([KI-12](known-issues.md), fixed by #32); the project | No test reads the log. Mitigated |
| THR-08 (S, E). A user made with someone else's address, via a provider that omits `email_verified` | F-09 | The owner gets `users.email_taken`; `grant-role <email>` may pick the wrong user | Users found by issuer and subject. Since #38 ([ADR 0043](../adr/0043-only-confirmed-provider-addresses.md)), a new user's token must say that the address is confirmed: `false`, a missing or `null` claim and one that cannot be read are refused, and `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true` lets through a missing or `null` claim only ([provider.rs](../../modules/identity/application/src/provider.rs), [oidc.rs](../../modules/identity/infrastructure/src/oidc.rs)). Proposed: roles by user id | Maintainer, done in #38 ([KI-13](known-issues.md)); the project, which sets `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED` only for a provider that confirms every address | PASS: `an_account_needs_a_confirmed_email_address`. Since #38: `an_address_the_provider_has_not_confirmed_is_not_used`, `a_provider_said_to_confirm_every_address_is_trusted_when_its_token_does_not_say` and `an_email_verified_claim_it_cannot_read_confirms_nothing`, passed in CI run [47585927402](https://github.com/nilesuan/bento-rs/actions/runs/47585927402) on `6b988c0`, 2026-12-06. KI-13 is fixed in #38. Residual risk remains for users created before the fix and where the override is enabled for a provider that does not confirm every address |
| THR-09 (S, T). Provider tokens forged, meant for another API or issuer, or signed with a withdrawn key | F-09 | Impersonation | Asymmetric algorithms, `kid`, issuer, audience, expiry, HTTPS ([oidc.rs](../../modules/identity/infrastructure/src/oidc.rs)); keys refetched after an hour, or for an unknown `kid` at most once a minute; in outages old keys, withdrawn ones too, keep working; no revocation | The project sets lifetimes ([guide](../guides/use-an-identity-provider.md#keys-and-outages)) | PASS: `refuses_forged_tokens`. Outage trade-off pending (Maintainer) |
| THR-10 (S). A stolen access or refresh token keeps working | F-01, F-02 | Until its session ends: access tokens last 15 minutes by default; each refresh renews 30 days, with no absolute limit | Rotation with atomic use; reuse revokes the session, as do sign-out and reset; hashes only ([refresh_session.rs](../../modules/identity/application/src/refresh_session.rs)). A session's end stops its access tokens at once, through the list of revoked tokens ([ADR 0026](../adr/0026-revoke-access-tokens.md)). Proposed: an absolute lifetime | The project sets lifetimes | PASS: `refresh_tokens_rotate_and_a_reused_one_ends_the_session`. Local pass, not the CI run that the ledger's PASS means: `signing_out_ends_the_session_and_its_access_tokens_at_once`, `a_reuse_while_the_list_cannot_answer_still_stops_the_session`. CI for #25 is pending |
| THR-11 (S). Sign-up with someone else's address, used unconfirmed | F-01 | The owner gets `users.email_taken`; the squatter acts until the owner resets the password | A reset confirms the address and ends every session. Sign-in needs no confirmed address; policies cannot test it | The project | PASS: `passwords_are_reset_through_the_emailed_link`. Open |
| THR-12 (E). Another user's data reached by editing an id | F-02 to F-04 | Disclosure or loss | Use cases authorize ([what they may do](../architecture.md#what-they-may-do)); global keys cannot be forged ([authorizer.rs](../../modules/access/application/src/authorizer.rs)); only review checks that new ones do | Maintainer; the project | PASS: `orders_are_private_to_their_customer`, `files_are_private_to_their_owner`. Residual: new code |
| THR-13 (E). Role, group or policy writers take `admin`, or a broad policy reaches everyone | F-02, F-04 | Full control | `access:AssignRole` checked per role for a user or a service account, and `access:AssignGroupRole` for a group, so a delegation for users does not reach groups ([assign_role.rs](../../modules/access/application/src/assign_role.rs), [assign_group_role.rs](../../modules/access/application/src/assign_group_role.rs)); implicit roles not assignable; attaching a policy to a user, a service account or a group checked with `access:PolicyName`; documents checked, 16 KiB at most; built-ins kept. Adding a member gives everything the group holds, so `access:AddGroupMember` is as strong as the group. Admins are trusted | The project | PASS: `policies_are_checked_when_they_are_written`, `a_policy_attached_to_a_user_applies_to_them_alone`, `giving_a_role_to_users_does_not_reach_groups`. Acceptance pending (Maintainer) |
| THR-14 (R). Access changes nobody can attribute | F-02, F-11 | Abuse unseen | Rollouts keep `updated_by`; role assignments, members and attachments only a time ([migration](../../modules/access/infrastructure/migrations/20261204000004_create_policies_and_roles.sql)); the access module logs nothing; request logs name no user. Proposed: an audit record | Maintainer ([KI-15](known-issues.md)); the project | No test. Open |
| THR-15 (S). A forged IP address passes a `request:SourceIp` policy | F-02: `APP_CLIENT_IP_HEADER` set; the proxy bypassed or passing the header on | Network-limited actions open to all | Only the rightmost address of the last such header is read ([auth.rs](../../server/src/auth.rs)); otherwise the TCP peer | The project | PASS: `reads_the_rightmost_address_of_the_proxy_header`. Depends on TB-01 |
| THR-16 (T, I, D). Hostile uploads: path names, content that runs when opened, a full store | F-03, F-06 | Writes outside the store; script on the API's origin; cost | Names without separators, control characters or direction marks; server-made keys ([file.rs](../../modules/files/domain/src/file.rs)); authorized before storing; downloads are attachments with `nosniff`, CSP `sandbox`, `private, no-store`. No malware scan, check of content against its type, or quota | The project, if files are shared | PASS: `uploads_are_checked`, `names_that_are_paths_or_could_mislead_are_refused`. Memory: [KI-06](known-issues.md) |
| THR-17 (I). Secrets or personal data in logs, traces or error reports | F-10 | Disclosure to backend readers | Secrets and email bodies kept out of `Debug` ([config.rs](../../shared/platform/src/config.rs)); spans without query, headers, user or IP; Sentry `send_default_pii` off. Gap: internal errors logged with `Debug` details, which for Postgres can quote row values ([error.rs](../../shared/web/src/error.rs)) | Maintainer ([KI-18](known-issues.md)) | PASS: `debug_output_redacts_secrets`. Error details untested. Open |
| THR-18 (T, I). Service traffic read or changed on the network | F-05, F-07, F-08, F-12 | Data, hashes, links exposed or altered | Email APIs ([api.rs](../../modules/notifications/infrastructure/src/api.rs)) and identity providers HTTPS only. Elsewhere the URL decides: plain defaults (`smtp://`, sqlx `prefer`); `redis://`, `amqp://`, `http://` S3 accepted | The project | PASS: `only_https_apis_are_trusted`. Others untested |
| THR-19 (I). Offline guessing from a database copy | F-05 | Weak or reused passwords found | Argon2id (19 MiB, 2 passes, 1 lane), salted; tokens as SHA-256 of 256 random bits; length the only password rule | The project | PASS: `hashes_verify_the_right_password_only`. Open |
| THR-20 (S, T, E). Jobs queued by whoever can write to the queue, such as deleting any file's content | F-08 | Content deleted | Only well-formed keys accepted ([delete_content.rs](../../modules/files/application/src/delete_content.rs)); jobs unsigned: the queue is trusted | The project | PASS: `a_payload_without_a_key_can_never_succeed`. Inside TB-05 |
| THR-21 (I). Dead jobs' payloads and errors read through the API | F-02, F-04 | What payloads hold: here, a file's key | Only `admin`; `JobsReadOnlyAccess` and `JobsFullAccess` unattached ([authorization.rs](../../modules/jobs/domain/src/authorization.rs)); payloads hold no secrets, by rule | Maintainer; the project | PASS: `only_admins_see_dead_jobs_until_a_policy_shares_them`. Reduced |
| THR-22 (I). Anyone reads the GraphQL schema | F-04 | A map of a project's API; the template's [schema](../../server/schema.graphql) is public | None: public GraphiQL; introspection and suggestions on by default. Proposed: a setting to turn them off | The project; Maintainer ([KI-17](known-issues.md)) | No test. Open |
| THR-23 (I). A shared cache keeps tokens or personal data | F-01, F-04 | Low: POST responses lack explicit freshness (RFC 9110); shared caches reuse responses to `Authorization` requests only if allowed (RFC 9111) | REST token responses ([rest.rs](../../modules/identity/api/src/rest.rs)) and downloads are `no-store`, and so, since #24, is every `/graphql` answer ([app.rs](../../server/src/app.rs)) | Maintainer | PASS: `signing_up_returns_a_session_that_is_never_cached` (REST), and the `no-store` checks of `service_accounts.rs` over GraphQL. Mitigated |
| THR-24 (T). A compromised crate, image or CI action copied into every project | The build | Code in every project | `--locked` builds; distroless, non-root image. No advisory, licence, secret or image scan; tags, not digests; image unpublished, unsigned ([ci.yml](../../.github/workflows/ci.yml)) | Maintainer ([RISK-05](risks.md), [RISK-10](risks.md), [KI-01](known-issues.md)); the project | No test. Open |
| THR-25 (S, T, I, E). A shell or the server's environment acts as the system | F-11 | Everything | The system actor never comes from a request ([actor.rs](../../shared/kernel/src/actor.rs)); commands need database credentials; `grant-role` finds users by address (THR-08) | The project | No test. Residual by design |
| THR-26 (S, I). A leaked client secret is used | F-14: a copy in a log, a CI variable, a repository or a backup | Everything the service account may do, until the secret expires (90 days by default, at most 365) or is revoked | 256 random bits, returned once, stored as a SHA-256 hash, never in `Debug` output ([service_account.rs](../../modules/identity/domain/src/service_account.rs)); sent only to the token endpoint; at most two work; `lastUsedAt` shows use. Revoking applies at the next exchange; tokens already issued work until the configured access-token lifetime ends (`AUTH_ACCESS_TOKEN_TTL_SECS`, 15 minutes by default), with only `service` once the account is deleted. Proposed: `private_key_jwt` or workload identity, with no shared secret | The project stores and rotates secrets ([guide](../guides/call-the-api-from-another-service.md)) | Local PASS reported in #24, not the CI run that the ledger's PASS means: `client_secrets_work_until_revoked_two_at_a_time`, `a_service_account_rotates_its_own_secrets_and_no_one_elses`, `a_deleted_service_account_loses_its_secrets_and_grants`. CI for #24 is pending. Open: a shared secret |
| THR-27 (S, E). A thief keeps a service account by rotating its secrets | F-14: a leaked secret, or an access token bought with one | The thief creates a secret and revokes the owner's: the owner is locked out, and the thief stays until an admin acts | `IdentitySelfService` reaches only the service account's own secrets ([IdentitySelfService.json](../../modules/identity/domain/policies/IdentitySelfService.json)); at most two work; admins deny `identity:CreateClientSecret` to the account before they revoke the thief's secret, since the thief's token outlives the revocation, or delete the account. A project can detach `IdentitySelfService` from `service`, or deny `identity:CreateClientSecret` to one service account. No alert, and no record of who rotated ([KI-15](known-issues.md)) | The project: alert a person when its rotation meets `invalid_client` | Local PASS reported in #24, not the ledger's CI run: `a_service_account_rotates_its_own_secrets_and_no_one_elses`. CI for #24 is pending. Open |
| THR-28 (D). The list of revoked tokens cannot be read | F-12: the identity module's cache server is down, unreachable or slow | Every request with an access token fails with 500; signing in works, but its tokens fail too | It fails closed, by design ([ADR 0026](../adr/0026-revoke-access-tokens.md)); 500 ms a command, then 5 s without asking; requests without a token go on; readiness ignores it, so instances stay in service | The project: a cache server with replication and failover; an alert on its outage ([RB-07](runbook.md#rb-07-a-dependency-is-down)) | Local pass, not the ledger's CI run: `revoked_tokens_are_refused_and_every_token_while_the_list_cannot_answer`. CI for #25 is pending. Pending: the Maintainer's decision for the template, and each project's for its deployment, as the review below says |
| THR-29 (S, E). A revoked access token works again before it expires | F-12: the cache server evicts the entry when out of memory, or is restored from a backup, or fails over to a replica that lagged; or each instance keeps its own list, without `CACHE_URL` | Whoever holds a signed-out, reset or revoked token, for up to its 15 minutes | Entries are on the writer and last an hour and a minute, the longest life a token may have, whatever the setting; a list refuses every token issued before it began, so a restart or a server that lost its data lets none back in; the server warns at startup when `maxmemory-policy` is not `noeviction`, and logs a list kept in memory; RB-07 restarts the list after a restore or a failover | The project: `CACHE_URL` or `IDENTITY_CACHE_URL` with more than one instance, set to `noeviction` | Local pass, not the ledger's CI run; CI for #25 is pending. Contract, in memory and Valkey: `entries_last_their_time_to_live_and_no_longer`, `a_token_issued_before_the_list_began_is_refused`; unit: `a_token_that_claims_a_longer_life_than_the_most_is_refused`. Open: depends on the deployment |

## Verification and security review

**Verified.** The tests labeled PASS for `c615b15` in the ledger passed in CI run 47364609118 with `cargo test --workspace --locked -- --include-ignored` (pull request #14, 2026-12-04; [test report](test-report.md)), which tests the merge with its base. THR-05 records the newer regression result separately, and THR-26 and THR-27 the tests of #24, which ran locally, with CI for #24 pending. Denials are tested for status and code.

**Not done.** No penetration test, fuzzing or load test; no dependency, secret or image scan; no security review record. This model reads the code; it is not evidence. THR-03, THR-07, THR-14, THR-22, THR-24 and THR-25 have no test.

**Detection.** No alerts are raised, and few security events are logged. Identity logs at INFO a refused exchange whose client id is a UUID (`client credentials refused`, with `client_id`), and each client secret created or revoked (`client secret created`, `client secret revoked`, with `service_account.id` and `client_secret.id`). These records help an investigation, but none names the principal that acted ([KI-15](known-issues.md)). A refused exchange at the token endpoint also shows as a 401 on its route. Failed REST sign-ins show as 401s in `http.server.request.duration`; GraphQL answers 200 even when an operation fails, so guessing through it shows in no metric ([observability plan](observability-plan.md)).

## Conditional specialist paths

AI: N/A, no AI input or model call at run time. Privacy: [DOC-14](privacy.md). Acquisition: N/A, nothing acquired. Supply chain: THR-24, with the [build and deployment](build-and-deployment.md) and [maintenance](maintenance-plan.md) plans. Recovery: the project's ([runbook](runbook.md)).

## Change and completion

**Review.** 2026-12-05, against `c615b15`. Nothing is accepted and no exception exists; decisions are pending with the Maintainer, and with each project for its deployment. A review trigger reopens the threats it touches.

**Open residual risks**, most serious first: THR-01 and THR-04 (no rate limits; [ASM-07](assumptions.md)); THR-03, THR-06, THR-05, THR-07, THR-08, THR-14, THR-27, THR-26; no CORS, so browsers refuse other origins until a project adds it with exact origins ([KI-03](known-issues.md)); THR-22 to THR-24; no scheduled deletion ([KI-05](known-issues.md)); no second factor or lockout without a provider, nor security headers such as HSTS, which belong at the proxy ([not included](../architecture.md#not-included-yet)).

**Each project adds**, before it faces the internet:
- rate limits on the auth routes and `/graphql`, which runs one costly field per request;
- CORS with exact origins; GraphiQL and introspection off if unwanted;
- its own `AUTH_JWT_SECRET` per environment ([new project](../guides/new-project.md));
- TLS at the proxy and in URLs (`sslmode=verify-full`, `rediss://`, `amqps://`, `smtps://`);
- a real `MAIL_TRANSPORT` and `APP_WEB_URL`; the provider's link tracking checked, as it routes tokens through redirects;
- `APP_CLIENT_IP_HEADER` only behind its proxy;
- its holders of `admin` and `support`, and what implicit roles get, `service` included;
- for each service account, only the roles it needs, its secrets in a secret store, and rotation on a schedule that alerts a person when it fails;
- stores and backups only the server can read; the outbox cleared on a schedule (THR-06);
- confirmed addresses and short token lifetimes at its identity provider;
- link pages that keep tokens out of analytics and `Referer`;
- access, retention and Sentry scrubbing at its telemetry backends;
- malware scanning and quotas if files are shared; its own pipeline checks and threat model.

## Completion check

- [x] Scope, assets, actors, flows, trust boundaries and assumptions are explicit.
- [x] Concrete threats cover the declared scope and legitimate business behaviour.
- [ ] Treatments have owners, implementation state and observable verification. Six threats have no test, and many proposed controls are not built.
- [ ] Residual decisions and omitted/unknown scope remain visible and time bounded. They are visible, but every decision is pending and none has an expiry.
