# Known issues and risk acceptance

| Field | Value |
|---|---|
| Document ID | DOC-19 |
| Product or service | bento-rs, the Rust API template: the candidate for its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-06 |
| Review trigger | At the release decision, when an issue is fixed or found, and when a decision below expires |
| Related work | [Test report](test-report.md), [risks](risks.md), [threat model](threat-model.md), [privacy](privacy.md), [not included](../architecture.md#not-included-yet) |

## Scope and classification

The issues below were found in the candidate for 0.1.0, `c615b15` with #16 and #17. A fixed issue keeps its row, marked fixed, and its evidence is under [closure evidence](#closure-evidence). A project made from the template inherits each one until it acts.

- **Severity:**
  - High: an exposure, or a loss of data, in a project deployed as the template stands;
  - Medium: something a project must add or change before production;
  - Low: a limit or an inconvenience.
- **Priority:** before the release, before the first project faces the internet, or later.
- **Who may accept:** the maintainer accepts residual risk for the template. A project accepts the exposure of its own deployment.

## Known issues

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:a19166e5589456c5e981c1b7e54bc97c4d0f93cde95c654de13aef4bd18b1faf -->

The maintainer decided on 2026-12-06 to fix KI-02, KI-03, KI-05 and KI-13 to KI-16 before 0.1.0 ([PRD](prd.md#open-questions-and-decision)). Those fixes must merge and have [closure evidence](#closure-evidence) before tagging 0.1.0. Record a maintainer decision for KI-06 to KI-09 and KI-17 to KI-20 under [Risk decision](#risk-decision) before 0.1.0; each row keeps its proposed target until the decision is recorded. If a decision calls for a fix before 0.1.0, that fix also needs closure evidence.

<!-- /coderabbit-ai-generated:v1 -->

| ID | Symptom and affected users | Reproduction or evidence | Severity | Priority | Workaround | Owner | Target resolution |
|---|---|---|---|---|---|---|---|
| KI-01 | **Fixed by #18**: both stages are Debian 13. The image's runtime base, `gcr.io/distroless/cc-debian12:nonroot`, got no more updates. The build stage, `rust:1-slim-bookworm`, is Debian 12, which left Debian's regular security support on 12 July 2026; its LTS runs to 30 June 2028. Every image built from the template is affected | The [Dockerfile](../../Dockerfile). Distroless lists only Debian 13 images, and says that "any other tags are considered deprecated and are no longer updated" ([README](https://github.com/GoogleContainerTools/distroless/blob/main/README.md)). [Debian's announcement](https://www.debian.org/News/2026/20260712) | High | Before the release | Build on Debian 13: `rust:1-slim-trixie` and `gcr.io/distroless/cc-debian13:nonroot`. That is a fix of its own, as #9 was | Maintainer | Before 0.1.0 |
| KI-02 | **Fixed by #42**: the identity use cases limit how often each flow is tried, per address and, where there is one, per email or user, in a fixed window of 15 minutes by default. Past a limit, REST answers HTTP 429 `identity.too_many_attempts` with `Retry-After`, and the token endpoint HTTP 429 `temporarily_unavailable`, in OAuth's format; GraphQL answers HTTP 200, with an error whose `extensions.code` is `TOO_MANY_REQUESTS` and whose `extensions.retryAfter` is the seconds to wait. The counts are kept on the identity module's cache server, or in memory without one, and the flows fail closed when they cannot be counted ([ADR 0038](../adr/0038-limit-attempts.md)). Before: nothing limited how often a caller could sign in, sign up, ask for a password reset or ask for a new verification link. Someone could guess passwords or have the service email any address in bulk. Token requests were unlimited too: a client secret could not be guessed, but each attempt read the database | `/api/v1/auth/sign-in`, `/api/v1/auth/sign-up`, `/api/v1/auth/request-password-reset`, `/api/v1/auth/resend-verification`, and their GraphQL mutations ([KI-10](#known-issues)); `/api/v1/auth/token`; [not included](../architecture.md#not-included-yet) | High, once the API faces the internet | Before the first project faces the internet | Limit requests per address in front of the service: a gateway, load balancer or proxy | Maintainer for the decision; the project for its deployment | Before 0.1.0 |
| KI-03 | **Fixed by #41**: `APP_CORS_ALLOWED_ORIGINS` lists the origins, each named, never `*`, whose web apps may call the API from a browser; unset, CORS stays off. Before: no CORS: browsers refuse calls from a web app on another origin | [Closure evidence](#closure-evidence) | Medium | Before a browser app on another origin uses the API | Serve the app and the API from one origin through a proxy, or add `tower-http`'s CORS layer in `server/src/app.rs` | The project | Before 0.1.0 |
| KI-04 | **Fixed by #32**: the outbox empties an email's body once it is sent or given up on, so only an email still waiting to go holds a link. A worker of an earlier build still keeps the body of what it sends: run the CHANGELOG's cleanup once no earlier build runs, and again after a rollback to one. Until then, sent rows may hold working links. Sent emails kept their bodies in `notifications.notifications`, with nothing to delete them. A body holds a working link: a password reset works for 1 hour, an email verification for 48 hours. Anyone who can read that table can use the link until it expires or is used | The [migration](../../modules/notifications/infrastructure/migrations/) and `TokenPurpose::lifetime` in [one_time.rs](../../modules/identity/domain/src/one_time.rs) | Medium | Before a project holds real users' data | Give only the service read access to that table, and delete sent rows on a schedule | Maintainer | Next release ([roadmap](roadmap.md)) |
| KI-05 | **Fixed by #37**: each module deletes what it keeps once its retention period has passed, a batch at a time, from a sweeper that every instance runs every hour ([ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)): refresh and email-link tokens 30 days after they expired, used or not; client secrets 30 days after they expired or were revoked; sent and failed emails, with their addresses, 30 days after their last try; and dead jobs 90 days after they died, unless an admin acted first. Projects set the periods (`AUTH_TOKEN_RETENTION_DAYS`, `MAIL_RETENTION_DAYS`, `JOBS_DEAD_RETENTION_DAYS`). A pending email stays until it is sent or given up on. A reused refresh token ends its session only until its row is deleted. Old rows were kept: expired and used tokens, sent and failed notifications, and dead jobs until an admin deleted them. They held email addresses, and tables grew without a limit | [Privacy](privacy.md); `Sweeper` in [retention.rs](../../server/src/retention.rs); [closure evidence](#closure-evidence) | Medium | Before a project holds real users' data | Delete old rows with SQL on a schedule that the project sets | Maintainer | Before 0.1.0 |
| KI-06 | Uploads and downloads are held in memory, up to `FILES_MAX_BYTES` each. Many large transfers at once can exhaust the memory | Not included | Medium | Later | Keep `FILES_MAX_BYTES` small, and limit body sizes and connections at the proxy | Maintainer | Decision before 0.1.0 (proposed: later) |
| KI-07 | A deleted file's content stays in the store if its removal job cannot be queued, and nothing removes it later | `DeleteFile` in [delete_file.rs](../../modules/files/application/src/delete_file.rs) logs "could not queue the removal of a deleted file's content; it is left behind", with the key | Low | Later | Delete the logged key from the store by hand | Maintainer | Decision before 0.1.0 (proposed: later) |
| KI-08 | The REST API has no OpenAPI document, so REST clients cannot be generated | Not included | Low | Later | Generate clients from GraphQL's [schema](../../server/schema.graphql), or follow the [API contract](api-contract.md) | Maintainer | Decision before 0.1.0 (proposed: next release) |
| KI-09 | The RabbitMQ adapter needs RabbitMQ 4.4 or later | [ADR 0021](../adr/0021-jobs-on-rabbitmq.md) | Low | When a project chooses RabbitMQ | Let jobs wait in Postgres or SQS | The project | Decision before 0.1.0 (proposed: none planned) |
| KI-10 | **Fixed by #20**: `/graphql` reads a JSON body of up to 2 MB and a batch of up to 10 operations, and one request runs one field that checks a password or sends an email. Failed GraphQL operations still answer HTTP 200, so the request metrics do not count them: the PRD's open question on telemetry covers that. `POST /graphql` read a body of any size, and ran batches of any length. The depth and complexity limits apply to each operation, and the 30-second timeout is the only other bound. A large body or batch costs memory and time. A batch of `signIn` mutations tries many passwords in one request, past a limit per request, and GraphQL failures answer HTTP 200, so the request metrics do not show them | `graphql` in [app.rs](../../server/src/app.rs) takes a `GraphQLBatchRequest`; `async-graphql-axum` 7.2.1 reads the body with no limit | High, once the API faces the internet | Before the first project faces the internet | Limit the body size of `/graphql` at the proxy, and rate-limit `/graphql` with the auth routes | Maintainer | Decision before 0.1.0 |
| KI-11 | **Fixed by #19**: the server refuses the published example at startup, and `.env.example` holds no secret. The example `AUTH_JWT_SECRET` in `.env.example` passed the server's only check, its length. A deployment that keeps it signs tokens with a published secret, so anyone can make an access token for any user, admins included | `JwtAccessTokens::new` in [jwt.rs](../../modules/identity/infrastructure/src/jwt.rs) checks 32 bytes or more; [.env.example](../../.env.example) | High, if deployed with it | Before the first project deploys | Give each environment its own secret, as the [new project guide](../guides/new-project.md) says | Maintainer | Decision before 0.1.0 |
| KI-12 | **Fixed by #32**: the `log` transport logs an email's recipient and subject, never its body. Nothing stops it outside development still, where it sends no email at all. `MAIL_TRANSPORT=log` wrote each email's whole body, working links included, to the log, and to the telemetry backend when logs are exported. Nothing stops it outside development. NFR-07 holds only without it | `LogEmailSender` in [senders.rs](../../modules/notifications/infrastructure/src/senders.rs); `smtp` is the default | Medium | Before the first project deploys | Use `log` only in development | Maintainer | Next release |
| KI-13 | With `AUTH_PROVIDER=oidc`, a token without an `email_verified` claim counts as confirmed; only `false` is refused. With a provider that leaves the claim out for addresses it has not confirmed, someone can take an address that is not theirs. Their account gets it, and `grant-role` finds users by address | `first_call` in [provider.rs](../../modules/identity/application/src/provider.rs) | Medium, with an identity provider | Before a project uses one | Have the provider send `email_verified`, or use one that confirms addresses | Maintainer | Before 0.1.0 |
| KI-14 | Rolling back is not safe. **Since #32**, an older binary leaves the built-in roles and policies it does not know as they are ([ADR 0032](../adr/0032-retire-built-ins-by-name.md)); what remains is that older workers send job kinds they do not know straight to dead jobs, and that an older binary puts back its own versions of the built-in documents until the newer one starts again. Before #32, an older binary that started after a newer one turned the newer built-in roles into ordinary roles, and deleted the newer built-in policies, taking them from the roles that held them. The newer binary then refused to start, since the role name was taken | `InstallBuiltIns` in [install_built_ins.rs](../../modules/access/application/src/install_built_ins.rs); `ClaimJobs` in [claim_jobs.rs](../../modules/jobs/application/src/claim_jobs.rs) | Medium | Before the first project deploys | Roll forward instead of back, and never start an older instance once a newer one has started: nothing in the code stops it, so the workaround depends on the operator, and on a platform that does not restart old instances by itself during a rollout ([mixed versions](build-and-deployment.md#configuration-and-data-changes)). After a mixed rollout, retry the dead jobs whose kind was unknown. After an older binary ran against #24's data, the `service` role it kept as an ordinary role stops the newer one: delete it (`DELETE /api/v1/roles/service`, once nobody holds it) before starting the newer binary again | Maintainer | Before 0.1.0 |
| KI-15 | **Fixed by #43**: the access and identity modules record who made each change to policies, roles, groups and what principals hold, and to service accounts and their client secrets, and when, in the change's own transaction, and admins read the records at `GET /api/v1/access/changes` and `GET /api/v1/identity/changes` ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). Deleting a group or a role is one record that names only the group or role, though the group's members lose its roles and policies, and whoever held the role loses it: a principal's own records do not show that loss, and the group's or role's records do. Nothing records who gave a role, changed a policy, or created or revoked a client secret, or when. A thief who rotated a service account's secrets leaves no trace of it ([THR-27](threat-model.md)) | The access module's tables keep no author, and it logs nothing. A client secret records when it was created and revoked, not by whom | Medium, where changes must be accountable | Before a project needs an audit trail | None. The request logs name the route and the time, but not the caller | Maintainer | Before 0.1.0 |
| KI-16 | Nothing deletes a user and their data, so a request to erase someone's data needs SQL in each module's schema | No such use case in any module | Medium, where data protection law applies | Before a project holds real users' data | Delete by hand, module by module ([privacy](privacy.md)) | Maintainer | Before 0.1.0 |
| KI-17 | GraphQL's defaults: GraphiQL, introspection and field suggestions are on in every environment. Since #24, every `/graphql` answer carries `Cache-Control: no-store`, as REST's tokens and secrets do | `graphiql` in [app.rs](../../server/src/app.rs) | Low | Later | Block `GET /graphql` at the proxy where GraphiQL is not wanted | Maintainer | Decision before 0.1.0 (proposed: next release) |
| KI-18 | Internal errors are logged in full, with their `Debug` details, and so is a database error, whose detail can quote row values such as an email address | `log_if_internal` in [error.rs](../../shared/web/src/error.rs) | Low | Later | Treat logs as personal data ([privacy](privacy.md)) | Maintainer | Decision before 0.1.0 (proposed: later) |
| KI-19 | Verifying an email address writes back the whole credential that it read. A password reset finished at the same moment can be lost, and the old password works again | `VerifyEmail` in [verify_email.rs](../../modules/identity/application/src/verify_email.rs) | Low | Later | Reset the password again | Maintainer | Decision before 0.1.0 (proposed: next release) |
| KI-20 | With more than one instance and no `CACHE_URL` or `IDENTITY_CACHE_URL`, each instance keeps its own list of revoked tokens: a signed-out token works on the other instances until it expires, 15 minutes by default. A cache server that evicts keys can drop an entry with the same effect. A restart does not, nor a server that loses its data: the list refuses every token issued before it began | `revoked_tokens` in [modules.rs](../../server/src/modules.rs) logs where the list is kept, and warns about eviction ([ADR 0026](../adr/0026-revoke-access-tokens.md)) | Medium, with more than one instance | Before running more than one instance | Set `CACHE_URL`, or `IDENTITY_CACHE_URL`, to a server with `maxmemory-policy noeviction` | The project | Decision before 0.1.0 (proposed: configuration, not code) |
| KI-21 | **Fixed by #30**: `serve` and `work` stop when they start if they cannot write in `FILES_LOCAL_DIR`, and say how to fix it. A read-only `FILES_LOCAL_DIR` passed the check at start, which only created the directory when it was missing. With `--read-only` and no volume on `/data/files`, the server started and served, and each upload failed | `LocalBlobStore::new` in [local.rs](../../modules/files/infrastructure/src/local.rs), whose comment promised more; seen on 2026-12-05 by running the image read-only ([run the image](../guides/run-the-image.md)) | Low: the guide says to mount a volume, and S3 needs none | Before a project runs the image read-only with local files | Mount a volume on `/data/files`, or set `FILES_STORAGE=s3` | Maintainer | `serve` and `work` check at start that they can write there. `migrate` never opens the directory, and `grant-role` and the policy commands, which open it and write nothing, must not check |

## Risk decision

### KI-01, the image's base

- **Consequence and affected scope:** every image built from the template runs on a base that receives no security updates. Each project made from it inherits that until it changes its Dockerfile.
- **Evidence and uncertainty:** the distroless README and Debian's announcement, both read on 2026-12-05. It is not known when the last `cc-debian12` image was published.
- **Options considered:**
  - fix: build on Debian 13;
  - defer: release on Debian 12 and fix it later;
  - accept: keep Debian 12 until its LTS ends.
- **Mitigation and monitoring:** the [maintenance plan](maintenance-plan.md#supportability-and-end-of-life) checks the base images' support before each release.
- **Proposed decision:** fix it before 0.1.0, in a pull request of its own.
- **Actual authorized decision and date:** fix, as the maintainer asked on 2026-12-05. Done in #18.
- **Review or expiry:** none: fixed.
- **Resolution owner and due date:** Maintainer, done.

### KI-02, no rate limiting

- **Consequence and affected scope:** password guessing, and email sent in bulk, for any project that exposes the API without a limit in front of it.
- **Evidence and uncertainty:** the "not included" list. Whether projects will put a gateway in front is unknown ([ASM-07](assumptions.md)).
- **Options considered:**
  - build rate limiting into the template;
  - document it as each project's job;
  - accept it for internal services only.
- **Mitigation and monitoring:**
  - The gap is documented in [architecture.md](../architecture.md#not-included-yet) and here.
  - Failed sign-ins show as 401 answers on the sign-in route, in the request metrics and traces; they are not logged as events of their own.
  - Sessions end when a refresh token is reused.
- **Proposed decision:** decide in an ADR whether the template ships a limit on the auth endpoints, before the first project faces the internet.
- **Actual authorized decision and date:** the template ships a limit, before 0.1.0, as the maintainer asked on 2026-12-06 ([PRD](prd.md#open-questions-and-decision)). In progress, in a pull request of its own with its ADR.
- **Review or expiry:** when that pull request merges.
- **Resolution owner and due date:** Maintainer, 0.1.0.

### KI-04 and KI-05, kept rows

KI-04 is fixed by #32: sent and failed emails keep no body. What follows is about KI-05.

- **Consequence and affected scope:** email addresses stay in the database for longer than they are needed, and so do the rows of pending emails, links included, until they are sent or given up on.
- **Evidence and uncertainty:** the schema and the "not included" list. How long a project must keep them is its own decision ([privacy](privacy.md)).
- **Options considered:**
  - delete sent bodies once delivered;
  - delete rows after a set period, as a job;
  - leave both to each project.
- **Mitigation and monitoring:** database access control. Reset links last an hour, and verification links 48 hours.
- **Proposed decision:** a retention job in the next release. Until then, each project deletes rows on a schedule.
- **Actual authorized decision and date:** the template deletes old rows on a schedule, before 0.1.0 rather than in the next release, as the maintainer asked on 2026-12-06 ([PRD](prd.md#open-questions-and-decision)). Done in #37: each module deletes what it keeps once its retention period has passed, by default 30 days for tokens and emails and 90 for dead jobs, periods that each project sets ([ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)).
- **Review or expiry:** none: fixed.
- **Resolution owner and due date:** Maintainer, done.

### KI-10 and KI-11, abuse of the API and a published secret

- **Consequence and affected scope:**
  - KI-10: memory and password guessing, for any project whose `/graphql` faces the internet.
  - KI-11: anyone can act as any user, for a project deployed with the example secret.
- **Evidence and uncertainty:** both were found by reading the code while writing #16, and neither was reproduced. How large a body the server survives is not measured.
- **Options considered:**
  - limits on the body and the batch in the template;
  - a refusal at startup of the example secret, outside development;
  - documenting both as each project's work.
- **Mitigation and monitoring:** the [new project guide](../guides/new-project.md) says to set a secret of one's own. A proxy can limit bodies.
- **Proposed decision:** limit `/graphql`'s body and batch, and refuse the example secret at startup, in pull requests of their own before 0.1.0.
- **Actual authorized decision and date:** fix both, as the maintainer asked on 2026-12-05.
  - KI-11 is done in #19: the example secret is refused everywhere, not only outside development, and `.env.example` holds none, so development needs no exception.
  - KI-10 is done in #20: a 2 MB body, read as JSON only; a batch of up to 10; and one costly field per request, across aliases and a batch, so a rate limit per request holds for GraphQL as it does for REST.
- **Review or expiry:** none: both fixed.
- **Resolution owner and due date:** Maintainer, done.

## Customer and operational implications

There are no customers. A project made from the template inherits each issue above and should:
- configure [gateway limits for the rest of the API](../guides/new-project.md#4-configure-sign-in-and-email) before it faces the internet;
- handle KI-16 before it holds real users' data;
- roll forward rather than back (KI-14).

Three behaviours to plan for in operations ([runbook](runbook.md)):
- with `AUTH_PROVIDER=oidc`, the service does not start while the provider's keys cannot be fetched, so a provider outage also blocks new instances;
- with RabbitMQ, a job held longer than the broker's consumer timeout returns to the queue ([guide](../guides/run-work-in-the-background.md#rabbitmq));
- with `FILES_STORAGE=local`, `serve` and `work` do not start while they cannot write in `FILES_LOCAL_DIR`, such as in a read-only container without a volume ([guide](../guides/run-the-image.md#2-run-it-with-docker)).

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:c730129d589dc8186c77d14654c7b4fe809b6026f2c38dd24b84c65b27bc2568 -->

## Closure evidence

| Issue | Fixed by | Evidence |
|---|---|---|
| KI-01 | #18: `rust:1-slim-trixie` and `gcr.io/distroless/cc-debian13:nonroot` | Built and run locally on 2026-12-05: `bento migrate` applied the migrations, and `bento serve` answered both probes with 200, signed a user up, and stopped on SIGTERM. CI's Docker image job passed on #18, on `6ca786f`, in run [47418463010](https://github.com/nilesuan/bento-rs/actions/runs/47418463010), 2026-12-04 |
| KI-02 | #42: the identity use cases ask an `AttemptLimiter` before they look up an account or a secret, check or hash a password, or send an email: per address, and for signing in and asking for a link, per email or user too (`AUTH_LIMIT_*`). The counts live on the identity module's cache server, or in memory without one, and a flow fails closed while they cannot be counted ([ADR 0038](../adr/0038-limit-attempts.md)) | The limiter's contract, in memory and on Redis: `allows_the_most_attempts_then_refuses_until_the_window_ends`, `attempts_made_together_are_never_allowed_past_a_limit`, `a_refused_attempt_counts_against_no_key`, `a_window_ends_and_its_count_starts_again`, `keys_count_apart`, `the_wait_is_the_longest_of_the_full_keys` and `an_attempt_with_no_limit_is_allowed`. The use cases': `past_its_limit_an_address_is_refused_whatever_account_it_tries`, `past_its_limit_an_account_is_refused_before_any_password_is_checked`, `past_its_limit_an_address_signs_up_nobody`, `past_its_limit_an_inbox_gets_no_more_links`, `past_its_limit_a_user_gets_no_more_links` and `past_its_limit_an_address_gets_no_token_and_no_secret_is_looked_up`, and, per flow, that it fails while attempts cannot be counted. End to end: `an_address_that_tries_too_often_is_refused_whatever_it_tries`, `an_account_tried_too_often_is_refused_over_rest_and_graphql`, `an_inbox_gets_only_so_many_links`, `an_address_that_asks_for_too_many_tokens_is_told_to_wait_in_oauth_form` and `a_listed_origin_can_read_retry_after_on_a_rate_limit_refusal`. All passed in CI run [47589409686](https://github.com/nilesuan/bento-rs/actions/runs/47589409686) on `ea6e184` (#42), 2026-12-06, the contract on Redis too. The review's fixes, with `an_internal_failure_is_a_server_error_in_oauths_form_without_its_cause` and `refused_credentials_are_an_invalid_client_that_asks_for_basic`, passed locally on 2026-12-06 on the code of `ebcde45`, the merge with main: the workspace without Postgres or Redis, 744 passed, 0 failed, and clippy; and in CI run [47597810534](https://github.com/nilesuan/bento-rs/actions/runs/47597810534) on `67907ad` (#42), 2026-12-06, with the fix for a window's last millisecond on Redis, `a_full_key_with_zero_ttl_refuses_without_changing_the_window`. With `a_caller_held_up_at_the_lock_waits_no_longer_than_a_window` and main's retention periods (#37), all passed locally on 2026-12-06 on the code of `fc3cd71`, the merge with main: the workspace with Postgres, S3, SQS, RabbitMQ and Redis, 895 passed, 0 failed; without them, 771 passed, 0 failed; and clippy. CI on `fc3cd71`: NOT RUN when this row was written. A run against a running server: NOT RUN |
| KI-03 | #41: `APP_CORS_ALLOWED_ORIGINS` enables CORS for the listed origins | The config test verified exact origins and rejected wildcards and invalid entries. Four API tests verified REST and GraphQL preflights without a token, exposed response headers on success and on 401 responses, no CORS permission for unlisted origins, and no CORS headers when the setting is unset. All five passed in CI run [47585960539](https://github.com/nilesuan/bento-rs/actions/runs/47585960539/job/145880991627) on `e1a553f` (#41), 2026-12-06. Live browser smoke test: NOT RUN in CI or for this repair |
| KI-10 | #20: `web::Bytes` limits the body, `read_operations` the batch, and the `web::Costly` guard the fields that check a password or send an email | `a_request_runs_one_costly_field_whatever_its_aliases`, `a_batch_tries_one_password`, `a_batch_holds_up_to_ten_operations`, `a_body_over_two_megabytes_is_refused_unread`, `a_body_that_is_not_graphql_gets_a_problem_response`: passed in CI run [47420804788](https://github.com/nilesuan/bento-rs/actions/runs/47420804788) on `4a415fa` (#20), 2026-12-04 |
| KI-11 | #19: `JwtAccessTokens::new` refuses the published example, and `.env.example` holds no secret | `the_published_example_secret_is_refused`, passed in CI run [47419320308](https://github.com/nilesuan/bento-rs/actions/runs/47419320308) on `2e03803` (#19), 2026-12-04. Run locally on 2026-12-05: with the old example, `bento` stops before serving and says how to make a secret; with none, it names `AUTH_JWT_SECRET`; the quick start's generated secret serves |
| KI-04 | #32: `Notification::record_delivery`, and `record_failure` when it gives up, empty the body, and the Postgres outbox writes it back with the outcome | `the_body_is_kept_only_while_it_may_be_sent`, and against Postgres `a_body_is_kept_only_until_the_email_is_sent_or_given_up`, which reads the column. Passed in CI run [47567243359](https://github.com/nilesuan/bento-rs/actions/runs/47567243359) on `c57de0e` (#32), 2026-12-05, and locally on `0dd03e5` |
| KI-12 | #32: `LogEmailSender` logs `to` and `subject` | Read in the code at `76228cd` on 2026-12-06. No test reads the log, so no CI run covers it: NOT RUN in CI, and NOT RUN against a running server |
| KI-21 | #30: `LocalBlobStore::check_writable` creates the directory if it is missing, writes a new file in it and removes it, and syncs the directory, as an upload does; `serve` and `work` call it before they connect to anything. `LocalBlobStore::new` touches nothing, so the other commands neither create nor write it | `serve_and_work_stop_at_once_when_files_cannot_be_written`, `one_off_commands_run_where_files_cannot_be_written`, `a_directory_that_cannot_be_written_fails`, `a_directory_that_cannot_be_read_fails` and `a_new_store_touches_nothing_and_the_check_creates_its_directory`. The image built from #30, run read-only on 2026-12-05: without a volume, `serve` and `work` stopped at once, naming `FILES_LOCAL_DIR` and "Read-only file system", while `migrate` applied the migrations and `grant-role` got through startup to its own error; with a volume, `serve` answered both probes with 200 and left the volume empty. The tests passed in CI run [47553592143](https://github.com/nilesuan/bento-rs/actions/runs/47553592143) on `d9f56a3` (#30), 2026-12-05, whose image scan failed on the base's libssl, fixed by #33 |
| KI-05 | #37: each module deletes its own rows once their retention period has passed, a batch of up to 1000 at a time, through a use case that only the system runs (`DeleteExpiredTokens`, `DeleteOldNotifications`, `DeleteOldDeadJobs`); the `Sweeper` in `server/src/retention.rs` runs them as each instance starts and every hour ([ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)) | `the_sweep_deletes_each_kind_of_row_once_its_retention_period_has_passed`; the contract checks `expired_refresh_tokens_are_deleted_a_batch_at_a_time`, `expired_one_time_tokens_are_deleted_a_batch_at_a_time`, `client_secrets_that_stopped_working_are_deleted_a_batch_at_a_time`, `deletes_what_was_settled_first_and_nothing_pending` and `forgets_those_that_died_before_a_time_the_first_first`, in memory and against Postgres 18; and `retention_periods_are_whole_days_from_one_to_ten_years`. Passed in CI run [47585654609](https://github.com/nilesuan/bento-rs/actions/runs/47585654609) on `6653bf5` (#37, tested as merge commit `c157a47`), 2026-12-06. The review's fixes: a sweep starts no batch once shutdown is asked, nor any when it was asked before the sweeper started, and a batch that fails part way still counts what it deleted (`a_sweep_asked_to_stop_starts_no_batch`, `a_sweep_asked_to_stop_counts_the_batch_in_hand_and_starts_no_other`, `a_worker_started_with_shutdown_set_returns_without_a_batch`, `a_later_store_failure_reports_the_refresh_tokens_already_deleted` and `stops_after_counting_full_and_partial_batches_when_a_batch_fails`). With every check above, they passed in CI run [47592181859](https://github.com/nilesuan/bento-rs/actions/runs/47592181859) on `5d0d406` (#37), 2026-12-06, the contracts against Postgres too. `0b8d8f4`, which has `DeleteExpiredTokens` return `AppError` again, passed locally on 2026-12-06: the workspace, and identity's application and the server against Postgres; in CI, NOT RUN when this was written. Run locally on 2026-12-06, built from `879f822`: `bento migrate` on a scratch database, seeded with a row past its period and one within it in each table, then `bento work`, which at start deleted the old row of each and logged only their counts, kept a pending email 200 days old, and stopped on SIGTERM. NOT RUN: the hourly sweeps after the first, two instances sweeping at once, and a table that grew for months |
| KI-15 | #43: access and identity save a record of each change to who may do what, with who made it and when, in the change's own transaction (`access.changes`, `identity.changes`), and log it as `change recorded`; admins read them at `GET /api/v1/access/changes` and `GET /api/v1/identity/changes` | `a_write_and_its_record_are_saved_together`, in access's contract and identity's, `lists_changes_newest_first_narrowed_and_paged`, `records_who_changed_what_newest_first_and_only_real_changes`, `records_groups_and_a_principals_own_policies_and_nothing_refused`, `the_system_installs_the_built_ins_and_records_it`, `records_who_managed_a_service_account_and_its_secrets` and `only_who_may_list_changes_sees_them`, and end to end `admins_read_who_changed_access_and_when_over_rest`, `admins_read_who_managed_service_accounts_over_rest` and `admins_read_changes_over_graphql_too`: passed in CI run [47586278833](https://github.com/nilesuan/bento-rs/actions/runs/47586278833) on `90f7323` (#43), 2026-12-06, the contracts on Postgres too. The review's fixes, which record what deleting a service account takes away (`forgetting_a_principal_takes_away_what_it_was_given`, on Postgres too, `a_forgotten_principal_holds_only_its_implicit_role_and_it_is_recorded_once`, `the_system_forgets_a_deleted_user_and_it_is_recorded`, `a_forgotten_service_account_loses_its_roles_and_access_records_it`, and `admins_read_who_managed_service_accounts_over_rest`, which reads that record) and log a revocation once it is saved (`a_revocation_is_logged_once_it_is_saved_even_if_its_tokens_stop_on_a_retry`), passed locally on `18cd761`, 2026-12-06, with the whole workspace against Postgres, S3, SQS, RabbitMQ and Redis: 824 passed. NOT RUN in CI on `18cd761`, which is not pushed, and NOT RUN against a running server |

<!-- /coderabbit-ai-generated:v1 -->

The defects fixed within the stack are in the [test report](test-report.md#defects-and-gaps).

### KI-03 and KI-13 to KI-16

- **Consequence and affected scope:**
  - KI-03: a web app on another origin cannot call the API from a browser.
  - KI-13: with an identity provider that leaves `email_verified` out, someone can take an address that is not theirs.
  - KI-14: a rollback, or two versions running at once, kills newer jobs and puts back older built-in permissions for a while.
  - KI-15: changes to who may do what leave no record of who made them.
  - KI-16: erasing a person's data takes SQL in every module's schema.
- **Evidence and uncertainty:** the rows above. None was reproduced against a deployment. KI-13 depends on what each provider sends.
- **Options considered:**
  - fix each in the template before 0.1.0;
  - leave each to the projects, with its workaround;
  - fix KI-13 before 0.1.0, and the rest in later releases, as previously proposed.
- **Mitigation and monitoring:** the workarounds in the table, until each fix merges.
- **Proposed decision:** the earlier targets: KI-13 in the next release, KI-14 before the first project deploys, KI-15 and KI-16 later, KI-03 when a browser app on another origin needs it.
- **Actual authorized decision and date:** fix all five before 0.1.0, as the maintainer asked on 2026-12-06 ([PRD](prd.md#open-questions-and-decision)). Each is in progress, in a pull request of its own; CORS stays off until a setting lists the allowed origins.
- **Review or expiry:** when each pull request merges.
- **Resolution owner and due date:** Maintainer, 0.1.0.

## Security exceptions and remaining exposure

No security exception has been granted. KI-13 stays open and visible until its fix merges; it is decided above, to be fixed before 0.1.0. No vulnerability has been reported, so there is no vulnerability register yet ([maintenance plan](maintenance-plan.md#vulnerability-and-security-operations-loop)).

## Completion check

- [x] Known issues have reproducible evidence, impact, owners, and workarounds where available.
- [ ] Risk acceptance is explicit, scoped, authorized, and time-bounded. No decision has been made yet.
- [x] Fixes and closure have verification evidence: KI-01, KI-02, KI-03, KI-04, KI-05, KI-10, KI-11, KI-12, KI-15 and KI-21, the issues fixed so far, have theirs in [Closure evidence](#closure-evidence).
