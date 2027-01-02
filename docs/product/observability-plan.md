# Observability plan

| Field | Value |
|---|---|
| Document ID | DOC-16 |
| Product or service | Bento, the Rust API framework: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-06 |
| Review trigger | When journeys, dependencies, failure modes, telemetry, or operating costs change, or a project takes this plan over |
| Related work | [Architecture: Telemetry](../architecture.md#telemetry), [observability guide][guide], [ADR 0017](../adr/0017-observability.md) |

This plan lists what Bento's code records, where it can send it, and what it leaves out; the [guide] covers configuration and [ADR 0017](../adr/0017-observability.md) the reasons. No backend, dashboard, alert or target ships: a project built on Bento chooses them and takes this plan over.

## Operational questions

1. **Are API requests answered in time?** The request span and `http.server.request.duration`, by route; `the request failed`; `internal error`. Over GraphQL, where a failed operation answers 200, the operation's span and `api.graphql.operation.duration`, by type and `error.type`.
2. **Can people sign in?** The same, for the sign-in and refresh routes; with an identity provider, its key warnings.
3. **Do emails leave?** `jobs.try.duration` with the `job.kind` `notifications:SendEmail`, since a job sends each email (#56), and the job events, whose error names the email that a try did not send; the reason is in its `last_error`, since a mail server's reply can repeat the address. While the provider refuses the sender, `the email provider refuses the sender: …` says so, and emails wait (#204). Two more events tell of emails without a job: `could not queue the job that sends an email; …` and `emails that no job had sent …`. How many wait, whatever for, and for how long the first of them has: `notifications.pending.count` and `notifications.pending.longest_wait`. Few of them are among the jobs of `jobs.due.count`, since the job of one that waits for its turn is put off.
4. **Do background jobs finish?** The `job <kind>` span, `jobs.try.duration` and the job events. When too few workers run, or none, `jobs.due.count` and `jobs.due.longest_wait`; and for the jobs that an admin has yet to deal with, `jobs.dead.count`. Whether the jobs that run [on a schedule](../guides/run-work-in-the-background.md#run-a-job-on-a-schedule) are still queued at their times: `jobs.schedule.since_last_run`, and `jobs.schedule.runs`, by whether a time got a job.
5. **Do uploads and downloads work?** The request signals for the files routes.
6. **Do the dependencies answer?** Only indirectly: readiness, cache, flag and broker warnings, slow SQL. How full each database pool is: `db.client.connection.count`, against `db.client.connection.limit`.
7. **How often is a feature asked for, and on, before its flag goes?** `features.checks`, by feature and answer, also of a caller who is then refused, and by the jobs that ask. Whether it is on for everyone, its rollout says (`GET /api/v1/features`).
8. **Is telemetry arriving?** Nothing in Bento checks.
9. **Does someone try what they may not?** `access.denials`, by action and kind of caller; `identity.attempts.refused`, by flow; and the events `a refresh token was used twice, …`, `an app's code was used twice, …`, `a sign-in was refused; …` and `a password change was refused; …`, each with its reason. None says who: the time, or the `request_id`, finds the request in the proxy's logs.
10. **Has somebody written to the database by hand?** `crypto.refused`, by table and reason, and the events `a row was left out: …`, `a row had the fingerprint of a value that it does not hold, …` and `rows keep an older version of the module's key: …`, which name the row. They tell of what somebody has needed since. `bento keys check` names every such row, [on a schedule](../guides/encrypt-sensitive-data.md#5-find-what-does-not-count).

Requirements: [PRD](prd.md), [non-functional requirements](nonfunctional-requirements.md). No objectives are set; see the [candidate indicators](#candidate-service-level-indicators).

## Signal coverage

The maintainer owns every signal below; in a project built on Bento, the project does. No business metric ships.

### Stable names

Dashboards, alerts and queries find a signal by its name, so the names in the four tables below are promised: a release changes or drops one only as [ADR 0110](../adr/0110-promise-the-names-of-spans-metrics-and-attributes.md) says, and the [changelog](../../CHANGELOG.md) names the old and the new. So are each span's kind, each metric's instrument and unit, the values that an attribute's row lists, and each attribute's type: text, unless its row says that it is a whole number. [telemetry_names.rs] has the server answer requests and run jobs, and fails when a span, a metric, an attribute or a value that comes out is not here, or one that is here does not come out. So it does where the resource's attributes are not those that [telemetry.rs] lists, to which a test there holds each export. Neither sees a new signal that nothing in the test causes: the review of the change that adds it does.

Nothing else is promised: not log messages and their fields, buckets or what Sentry gets, nor what a library adds by itself, such as `code.*`, `thread.*`, `target`, `busy_ns` and `exception.*` to spans, and `telemetry.sdk.*` to the resource.

**Follows** names the OpenTelemetry semantic convention that a name comes from, with its status there, as of version 1.46.0 on 2026-12-23. "None" is a name of Bento's own.

#### Spans

| Span | Kind | Attributes | Recorded | Follows | Source |
|---|---|---|---|---|---|
| `{http.request.method} {http.route}` | server | `http.request.method`, `http.route`, `http.response.status_code`, `url.path`, `url.scheme`, `error.type`, `request_id`, `trace_id` | each request, but for the probes that `bento work` answers, with status `ERROR` on a 5xx, or when the server failed a GraphQL operation of it. Its name is the method alone if no route matched, and `HTTP {http.route}` for a non-standard method | [HTTP server spans]: Stable | [observability.rs] |
| `{graphql.operation.type}` | internal | `graphql.operation.type`, `graphql.operation.name`, `error.type` | each GraphQL operation, inside its request's span, with status `ERROR` when the server failed it. Its name is `GraphQL Operation` when its query cannot be read, or does not say which of its operations to run | [GraphQL spans]: Development. The kind is Bento's own ([ADR 0111](../adr/0111-give-each-graphql-operation-a-span-and-a-duration.md)) | [graphql_telemetry.rs] |
| `job {job.kind}` | consumer | `job.id`, `job.kind`, `job.attempt`, `job.outcome`, `error.type`, `trace_id` | each try of a job, with status `ERROR` when it failed | None | [jobs.rs] |

On stdout the spans are `request`, `operation` and `job`; `trace_id` is set only while traces are exported. An event at `ERROR` marks the span that it is logged in as an error too, and no other, which `tracing-opentelemetry` does by itself. So one that fails nothing, such as that an email's job could not be queued, marks the request's span over REST, and the operation's over GraphQL. No module uses `#[instrument]`; with `JOBS_QUEUE=rabbitmq`, lapin adds an `INFO` root span, `io_loop`, per connection.

#### Metrics

| Metric | Instrument, unit | Attributes | Recorded | Follows | Source |
|---|---|---|---|---|---|
| `http.server.request.duration` | histogram, `s` | `http.request.method`, `url.scheme`, `http.response.status_code`, `http.route`, `error.type` | each request that returns, the timeout's 503s included; not one whose handler panics, nor the probes that `bento work` answers. Buckets from 0.005 to 10 | [HTTP server metrics]: Stable | [observability.rs] |
| `api.graphql.operation.duration` | histogram, `s` | `graphql.operation.type`, `error.type` | each GraphQL operation, whether or not it fails; not one cut short, by its request's timeout or by a caller that leaves, nor one whose resolver panics, nor those of a request that is refused before any of it runs. Buckets from 0.005 to 10 | None | [graphql_telemetry.rs] |
| `db.client.connection.count` | up-down counter, `{connection}` | `db.client.connection.pool.name`, `db.client.connection.state`, `db.system.name` | how many connections each database pool of the process has, as the metrics go out. No other process shares them, so the sum is what a deployment has | [database metrics]: Development | [pools.rs] |
| `db.client.connection.limit` | up-down counter, `{connection}` | `db.client.connection.pool.name`, `db.system.name` | the most connections that each pool may have: `DATABASE_MAX_CONNECTIONS`, or a size of its own, such as `DATABASE_READ_MAX_CONNECTIONS` | [database metrics]: Development | [pools.rs] |
| `jobs.try.duration` | histogram, `s` | `job.kind`, `outcome` | each try whose end is recorded, from when it has its turn; not a job that dies when claimed. Buckets from 0.005 to 300 | None | [jobs.rs] |
| `jobs.due.count` | gauge, `{job}` | | how many jobs are due and wait for a worker, as the metrics go out: not one that waits for its time, nor one that a worker runs. Each process that runs or queues jobs says it of the whole queue, so take the greatest, never the sum. The queue in Postgres stops counting at 100,000. SQS's number is approximate, may be a minute or more behind, and counts a job due in more than 15 minutes each time that those have passed, until a worker sends it on. RabbitMQ answers 0, too, when it cannot reach the queue's leader | None | [backlogs.rs] |
| `jobs.due.longest_wait` | gauge, `s` | | how long the job due the longest has waited, by each process, as `jobs.due.count`; 0 when none waits. Nothing with SQS or RabbitMQ, which do not say | None | [backlogs.rs] |
| `jobs.schedule.runs` | counter, `{run}` | `job.kind`, `outcome` | each time that came of a schedule that is on, by the process that dealt with it ([ADR 0225](../adr/0225-run-jobs-on-a-schedule.md)). However many were missed in a row count as one. A job that the queue took only after the server had stopped waiting for it, or that an instance queued just before it was killed, counts as `left_out` | None | [schedules.rs] |
| `jobs.schedule.since_last_run` | gauge, `s` | `job.kind` | how long ago each schedule last had a job queued, by each process, as `jobs.due.count`. Nothing for a schedule that is off, or that has had none yet, and no such metric where no module that is on has a schedule | None | [backlogs.rs] |
| `jobs.dead.count` | gauge, `{job}` | | how many dead jobs are kept, by each process, as `jobs.due.count`, and up to 100,000 | None | [backlogs.rs] |
| `notifications.pending.count` | gauge, `{email}` | | how many emails in the outbox are neither sent nor given up on, whatever each waits for, by each process, as `jobs.due.count`, and up to 100,000 | None | [backlogs.rs] |
| `notifications.pending.longest_wait` | gauge, `s` | | for how long the one of them that was queued first has waited, by each process; 0 when none waits. With more than 100,000, among those due the longest | None | [backlogs.rs] |
| `jobs.webhook.requests` | counter, `{request}` | `webhook.name`, `webhook.outcome` | each request to a webhook that a module declares, once it is answered, whether or not the webhook is on ([ADR 0227](../adr/0227-take-webhooks-from-other-systems.md)). Not one for a name that no module declares, one past a limit on requests, nor one cut short, by its timeout or by a sender that leaves | None | [webhooks.rs] |
| `features.checks` | counter, `{check}` | `feature_flag.key`, `feature_flag.result.variant` | each time a use case or a job asks whether a feature is on, for its caller or, before anyone has signed in, for anyone at all, and gets an answer; not one of work that waits in a queue while the rollout cannot be read, which has none; nor a check cut short, by its request's or its job's timeout or by a caller that leaves, nor a client that lists what is on for it | None | [features.rs] |
| `identity.attempts.refused` | counter, `{attempt}` | `flow` | each attempt refused past a limit; not one that failed because the counts could not be had, which is a 500 | None | [attempts.rs] |
| `access.denials` | counter, `{denial}` | `access.action`, `access.caller` | each time a use case asks for an action that no policy allows, or that one denies, once, whatever the caller is told: a 401, a 403, or the 404 of what someone else owns, or of what does not exist, about which it asks the same. Not while the policies cannot be read, which is a 500, nor what is refused without asking them, such as to a service account or an anonymous caller where a person is needed | None | [authorizer.rs] |
| `crypto.refused` | counter, `{item}` | `db.collection.name`, `reason` | each value or row that was read from the database and did not count, since nothing shows that Bento wrote it: a value that does not open, or a row that is not as it was signed ([ADR 0180](../adr/0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md), [ADR 0182](../adr/0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)). One that is read again counts again. Not what the workers and `bento keys` find as they go over the rows after a change of a key, which they name in the log | None | [crypto keys] |

#### Attributes

| Attribute | Holds | Values | Follows |
|---|---|---|---|
| `http.request.method` | the method, or `_OTHER` for a non-standard one | | [HTTP attributes]: Stable |
| `http.route` | the route, such as `/api/v1/orders/{id}`; left out if none matched | | [HTTP attributes]: Stable |
| `http.response.status_code` | the status, a whole number | | [HTTP attributes]: Stable |
| `url.path` | the path, without the query | | [URL attributes]: Stable |
| `url.scheme` | the scheme that the server speaks: TLS ends before it | `http` | [URL attributes]: Stable |
| `error.type` | why it failed, and only then: a request's 5xx status, such as `503`, or the code of the error of a GraphQL operation or of a job's try, such as `internal`. It is `_OTHER` for an operation that GraphQL itself refuses, such as one whose query does not parse | | [error attributes]: Stable |
| `graphql.operation.type` | the operation's type; left out where the span is a `GraphQL Operation` | `query`, `mutation`, `subscription` | [GraphQL attributes]: Development |
| `graphql.operation.name` | the name that the client gave the operation, if any | | [GraphQL attributes]: Development |
| `feature_flag.key` | the feature, such as `orders:Reorder` | | [feature flag attributes]: Release Candidate |
| `feature_flag.result.variant` | whether the feature was on for the caller: `off` too for a feature that no module declares, or, in a request, whose rollout cannot be read, each of which a `WARN` says | `on`, `off` | [feature flag attributes]: Release Candidate |
| `db.client.connection.pool.name` | the pool, by the variable that names its URL, such as `DATABASE_URL`: the central one where several do, or else the first of them by the alphabet. Never anything of the URL | | [database attributes]: Development |
| `db.client.connection.state` | whether something holds the connection, such as a transaction: `used`, too, for one that is being opened, which Postgres may not have taken yet, or closed | `used`, `idle` | [database attributes]: Development |
| `db.system.name` | the kind of database that the pool connects to | `postgresql` | [database attributes]: Stable |
| `request_id` | the request's `x-request-id` | | None |
| `trace_id` | the span's trace, for the lines on stdout | | None |
| `job.id` | the job, the same in each of its tries | | None |
| `job.kind` | the kind, such as `files:DeleteContent` | | None |
| `job.attempt` | which try this is, a whole number from 1 | | None |
| `job.outcome` | how the try ended; `put_off` when the job could not run yet, which is no failure and counts no try | `done`, `retried`, `dead`, `put_off` | None |
| `outcome` | the same, on `jobs.try.duration`. On `jobs.schedule.runs`, whether the time got a job, `queued`, or none, `left_out`, since the job of an earlier one waited, ran or was to be tried again | `done`, `retried`, `dead`, `put_off`, `queued`, `left_out` | None |
| `webhook.name` | the webhook, such as `orders:ParcelNews` | | None |
| `webhook.outcome` | what became of the request. `accepted`: its job is queued. `repeated`: the same delivery came before. `ignored`: the module needs nothing of it. `unavailable`: the webhook is off, or has no secret. `refused`: nothing shows that the sender sent it. `denied`: no policy lets its caller send. `too_large`: it is over the webhook's limit. `unreadable`: the sender signed it, and the module cannot read it. `failed`: the server could not take it, as while the queue does not answer, so that the sender sends it again | `accepted`, `repeated`, `ignored`, `unavailable`, `refused`, `denied`, `too_large`, `unreadable`, `failed` | None |
| `flow` | the flow whose limit refused the attempt | `sign_in`, `sign_up`, `password_reset`, `reset_link`, `password_change`, `email_verification`, `client_credentials`, `connect_app` | None |
| `access.action` | the action denied, such as `orders:CancelOrder` | | None |
| `access.caller` | the kind of caller that it was denied to, never which one. An access token that has expired makes its caller `anonymous`, so each client is denied now and then, until it refreshes | `anonymous`, `user`, `service_account` | None |
| `db.collection.name` | the table that the value or the row is in, such as `notifications.notifications` | | [database attributes]: Stable |
| `reason` | why it does not count, on `crypto.refused`: `readable` for a value that is not encrypted and `unsigned` for a row that is not signed, as after a change of `APP_ENCRYPTION` without its [steps](../guides/encrypt-sensitive-data.md#2-bring-a-database-that-was-used-without-encryption); `changed` for one that is not as it was written; `missing_row` where something is on a list, and the row is gone that would sign it; `retired_key` for one put back from an older copy; `unknown_key` where the module's `data_keys` lacks the version of the key; and `locked_key` where this process lacks the root key that locked it | | None |

#### Resource attributes

| Attribute | Holds | Follows |
|---|---|---|
| `service.name` | `bento`, or what `OTEL_SERVICE_NAME` or `OTEL_RESOURCE_ATTRIBUTES` says | [service attributes]: Stable |
| `service.version` | the binary's version, or what `OTEL_RESOURCE_ATTRIBUTES` says | [service attributes]: Stable |
| `service.instance.id` | the process: a random UUID made as it starts, or what `OTEL_RESOURCE_ATTRIBUTES` says | [service attributes]: Stable |
| `vcs.ref.head.revision` | the commit that the binary was built from, when the build named it (`GIT_COMMIT`) | [VCS attributes]: Release Candidate |

### Log events

| Level | Message | Fields | Source |
|---|---|---|---|
| ERROR | `internal error` | `error` (the cause), `details` (the error's `Debug`: its kind, code and message, and each cause's message, never a cause's `Debug`) | [error.rs] |
| WARN | `the request failed` (a 5xx, but for the requests that `a request could not be counted …`, `a transfer was refused with 503, …`, `an answer was refused, …` and `the server was too busy for a request, …`, below, leave out) | `status`, `latency_ms` | [observability.rs] |
| WARN | `readiness check failed` | `error`: a database, or a worker that has not reached its queue yet or could not the last time it tried | [health.rs] |
| WARN | `liveness check failed` (`bento work`) | `problem`: what has stopped or is stuck: the job worker, the search for overdue emails, or a schedule, by its kind of job | [health.rs] |
| DEBUG | `access token refused; caller is anonymous` | `reason` | [auth.rs] |
| INFO | `no account for a good access token; …`, but for a token without the claim that `AUTH_OIDC_REQUIRED_CLAIM` asks for, which has a `WARN` of its own, below | `reason` | [auth.rs] |
| WARN | `the client address header holds no address; request:SourceIp is unset`, for each such request: `APP_CLIENT_IP_HEADER` names a header whose last value is no address | `header` (its name, never its value) | [auth.rs] |
| INFO | `an account was made for a new user of …` | `user_id`, `issuer` | [provider.rs] |
| WARN | `refused a new user of the identity provider, whose token does not say whether their address is confirmed: …` | `issuer` | [provider.rs] |
| WARN | `refused a user of the identity provider, whose token does not have what AUTH_OIDC_REQUIRED_CLAIM asks for; refusals for this reason in the next 5s are not logged`: once every 5 s at most for each `reason`, as a refused sign-in is, below ([ADR 0230](../adr/0230-let-in-only-tokens-with-a-given-claim.md)). `http.server.request.duration` counts each as a 403 of its route | `claim`, its name; `reason`: the token has no such claim, or the claim has another value. Never which, nor whose token it was | [provider.rs] |
| WARN | `a sign-in was refused; refusals for this reason in the next 5s are not logged`: once every 5 s at most for each `reason` in each `flow`, so it says that there were some, never how many ([ADR 0133](../adr/0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md)) | `flow`: `sign_in`, or `connect_app` where a person lets an app into their account; `reason`: no account signs in with the email, the password is wrong, or it was replaced, or its account erased, while it was checked. Never whose it was | [credentials.rs] |
| WARN | `a password change was refused; refusals for this reason in the next 5s are not logged`, when a signed-in user who may change their password did not give the current one: once every 5 s at most for each `reason`, as a refused sign-in is ([ADR 0155](../adr/0155-let-users-change-their-own-password-by-a-default-policy.md)). Whoever holds a copy of someone's access token can guess here | `flow` (`password_change`); `reason`: the password is wrong, the user has none or was deleted, or it was replaced, or its account erased, while it was checked. Never whose it was | [change_password.rs] |
| WARN | `a refresh token was used twice, so its session must end: someone may have a copy of it`, once for each session, or at each try while the database fails to end it, with an `internal error`. A client that refreshes twice at once, that signs out while it refreshes, or that lost the answer to a refresh, causes it too ([ADR 0133](../adr/0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md)) | `flow`: `refresh`, `sign_out`, `sign_out_others` for a token that asked to sign out of every other session, or `app_refresh` for a connected app's; `reason`: it had been used before, or another request used it at the same moment. Never whose it was | [refresh_tokens.rs] |
| WARN | `an app's code was used twice, so its session must end: someone may have a copy of it`, as for a refresh token. An app that lost the answer to its exchange, and asks again, causes it too ([ADR 0165](../adr/0165-let-people-connect-apps-on-a-page-of-this-server.md)) | `flow` (`app_code`); `reason`, as above. Never whose it was, nor which app's | [refresh_tokens.rs] |
| INFO | `client credentials refused`, when a client id that is a UUID, whether or not a service account has it, comes with a secret that does not work for it: each time, within the limits on attempts | `client_id` | [issue_service_token.rs] |
| INFO | `too many attempts: refused; refusals in this flow in the next 5s are not logged`, past a limit on attempts: once every 5 s at most for each flow, so it says that there were some, never how many; `identity.attempts.refused` counts each. Before #380, one for each, however many came ([KI-45](known-issues.md#known-issues), [ADR 0137](../adr/0137-log-refused-attempts-once-every-5-seconds-for-each-flow.md)) | `flow`: `sign_in`, `sign_up`, `password_reset`, `reset_link`, `password_change`, `email_verification`, `client_credentials` or `connect_app`. Never whose it was | [attempts.rs][identity attempts] |
| DEBUG | `an app's document could not be fetched`, when someone asks to connect an app that the settings let ask, and this server cannot read what it says of itself ([ADR 0165](../adr/0165-let-people-connect-apps-on-a-page-of-this-server.md)). `INFO`, the default, does not show it, since whoever opens the page causes it: the page says that it happened, and `RUST_LOG=info,identity_infrastructure=debug` why | `error`, with its causes, such as that the name has no public address; it holds the document's address | [app_documents.rs] |
| DEBUG | `refused: APP_ALLOWED_HOSTS does not list this host`, for each request that gets a 421 for the host that it names, which whoever sends it chooses. `INFO`, the default, leaves it out, and `http.server.request.duration` counts each ([ADR 0242](../adr/0242-answer-only-for-the-hosts-that-a-deployment-lists.md)) | `host`: a name or an address, without its port | [hosts.rs] |
| INFO | `too many requests: refused; …`, past a limit on requests, once `APP_RATE_LIMIT_*` set one: once every 5 s at most for each bucket ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)) | `bucket`: `default`, or the route that counts apart, such as `POST /api/v1/files`; never the caller | [rate_limits.rs] |
| ERROR | `a request could not be counted against its limit, so it failed; …`, once a limit on requests is on, while the cache server does not answer or refuses the script: once every 5 s at most for each kind of caller, in place of an `internal error` for each such request ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)) | `callers` (`signed-in` or `anonymous`), `error` (the cause), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [rate_limits.rs] |
| WARN | `an anonymous request came without its caller's address, so no limit on requests holds it: …`, while a limit per address is on: once every 5 s at most. `APP_CLIENT_IP_HEADER` names a header that the proxy does not set, or that held no address ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)) | none | [rate_limits.rs] |
| WARN | `a transfer was refused with 503, since this process carries as many as it may, …`, which names `FILES_MAX_UPLOADS` or `FILES_MAX_DOWNLOADS`: once every 5 s at most for each, so it says that there were some, never how many; `http.server.request.duration` counts each ([ADR 0150](../adr/0150-store-uploads-as-they-arrive-a-limited-number-at-once.md), [ADR 0151](../adr/0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md)) | none; never the caller | [places.rs] |
| WARN | `a large request to a webhook was refused with 503, since this process carries as many as it may, …`: once every 5 s at most, so it says that there were some, never how many; `jobs.webhook.requests` counts each as `failed` ([ADR 0227](../adr/0227-take-webhooks-from-other-systems.md)) | none; never the caller | [places.rs] |
| WARN | `an answer was refused, since it found no room: …`, which says how many bytes its caller's large answers, or all, would have taken with it, and of how many, and whether these are those that GraphQL puts together or those that wait for their clients: once every 5 s at most for each of the four, so it says that there were some, never how many. `http.server.request.duration` counts each as a 429 of its route if its caller had too many, and otherwise, or where the request may have written something, as a 503. `api.graphql.operation.duration` counts each that was refused while GraphQL put it together, with `error.type` `request.too_many_large_answers` or `request.at_capacity`, a mutation that ran among them. A request with mutations that is refused before it runs is in the first only, and an operation that is left out of a batch only once that is to be sent, beside a mutation that ran, in neither ([ADR 0154](../adr/0154-limit-what-large-answers-take.md)) | none; never the caller | [large_answers.rs] |
| WARN | `the server was too busy for a request, which got request.server_busy: …`: it waited too long for a connection to a database, for an answer from one, or for the job queue ([ADR 0248](../adr/0248-answer-503-while-the-database-is-busy.md)). Once every 5 s at most, in place of an `internal error` for each such request: `http.server.request.duration` counts each as a 503 of its route, and `api.graphql.operation.duration` each operation that ended so, with `error.type` `request.server_busy` | `requests`: how many, since the last such line; `full_pools`: the variables of the databases whose pools were full at that moment, left out if none was, as where the database is gone; `error` (the cause of this request's), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [busy.rs] |
| WARN | `the counts kept in memory are full, so each starts again: …`, once a limit on requests is on, where they are counted in memory: an instance had over 100,000 signed-in callers, or as many anonymous ones' addresses, in one window ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)) | `open`, `most` | [identity counts] |
| INFO | `change recorded`: a copy of each record of a change to who may do what, once it is saved | `change.id`, `actor.kind`, `actor.id`, `action`, `resource`, `related`, `principal.id` | [audit.rs] |
| ERROR | `internal error`, whose `error` says `the row … of access.… is not what was signed …`, or `the role …, which nobody has to be given, is gone, …`, for each request that such a row concerns ([ADR 0182](../adr/0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)): something other than the server changed it, or one of its lists, or `APP_ENCRYPTION` became `on` before its rows were signed. The runbook says [how to put it right](runbook.md#cybersecurity-procedure-selection) | as `internal error` | [error.rs] |
| ERROR | `a built-in role or policy is not in step with the code, since a row does not count: …`, and `a built-in policy did not count, and was written again as it ships: …`, for the same reason, as a server or a command starts | `built_in` or `policy` (the URN), `error` (which row, and why) | [install_built_ins.rs] |
| ERROR | `a built-in role that Bento had made is gone: …`, at each start of a server or a command until it is back, and `a built-in policy that Bento had made was gone: …`, once, since that start wrote it again, attached to nothing: somebody deleted it from the database, or, for a policy, a later release retired it and this one runs again ([ADR 0182](../adr/0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)). The runbook says [how to put it right](runbook.md#cybersecurity-procedure-selection) | `role` or `policy` (the URN) | [install_built_ins.rs] |
| ERROR | `a new built-in policy was not attached to a role that it ships for: …`, as a start makes the policy and does not find the role | `policy`, `role` (URNs) | [install_built_ins.rs] |
| ERROR | `a row that does not count was left as it is, though what it holds is deleted: …`, for each such holder of a role, a group or a policy that an admin deletes or a start retires | `table`, `error` (which row, and why) | [access postgres.rs] |
| WARN | `could not fetch the identity provider's keys; …` | `url`, `reason` | [oidc.rs] |
| WARN | `the identity provider published no keys that can be used; …` | `url` | [oidc.rs] |
| WARN | `the identity provider publishes an RSA key shorter than 2048 bits; …`, for each such key, each time the keys are fetched | `url` | [oidc.rs] |
| WARN | `the identity provider publishes an Ed25519 key that is not 32 bytes long; …`, for each such key, each time the keys are fetched | `url` | [oidc.rs] |
| WARN | `the identity provider publishes an Ed25519 key that is not a point on the curve; …`, for each such key, each time the keys are fetched | `url` | [oidc.rs] |
| WARN | `the identity provider publishes an Ed25519 key of small order, for which anyone can make a signature; …`, for each such key, each time the keys are fetched | `url` | [oidc.rs] |
| WARN | `none of the identity provider's keys could be read; …` | `url` | [oidc.rs] |
| ERROR | `a password was left out: nothing shows that Bento wrote its hash there`, each time that the hash of a password is read which does not open on its account | `error` (where it is, and why) | [identity postgres.rs] |
| ERROR | `an outbox row cannot be read; it is marked failed` | `notification`, `error` (the field) | [outbox][outbox.rs] |
| ERROR | `could not queue the job that sends an email; the email waits in the outbox, and gets its job within 11 minutes, or once the queue answers again` | `notification`, `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [queue_email.rs] |
| ERROR | `the email provider refuses the sender: emails wait in the outbox until its key, its password or what it may do is put right`, once a minute at most while the provider refuses the sender, and at once if it refuses the login itself after another refusal | `provider`, `status`, `notification` (the email that was tried), `error` (the provider and the status again) | [send_email.rs] |
| WARN | `the outbox failed before an email could be sent; its job is put off` | `notification`, `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [send_email.rs] |
| WARN | `could not take back an email's try that ended before its send; it may count` | `notification`, `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [send_email.rs] |
| WARN | `an email was sent, but the outbox did not save that; unless it was erased meanwhile, it may be sent again` | `notification` | [send_email.rs] |
| WARN | `emails that no job had sent long after they were due got a new job`, when a run found any | `emails` (how many), `overdue_secs` | [retention.rs] |
| ERROR | `queuing jobs for overdue emails failed` | `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [retention.rs] |
| WARN | `could not give back the overdue emails that no job could be queued for; they are looked for again after twice as long` | `emails` (how many), `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [requeue_overdue.rs] |
| INFO | `email (not sent: MAIL_TRANSPORT=log)` | `to`, `subject`; never exported | [senders.rs] |
| WARN | `no email is sent (MAIL_TRANSPORT=log): …`, once at each start of `work`, and of `serve` while it runs the workers | none | [commands.rs] |
| WARN | `the job failed; it will be tried again` | `error`, `retry_at` | [finish_job.rs] |
| DEBUG | `the job cannot run yet; it is put off` | `reason`, `retry_at` | [finish_job.rs] |
| INFO | `this worker cannot run the job, and leaves it for one that can. …`, the first time that a worker leaves a job which waits for a feature of a module that is off in its process, and may be on in another | `reason`, `due_at` | [finish_job.rs] |
| ERROR | `the job died; an admin can retry it` | after a try, `error` (an internal error's cause, else the error) and `details` (the text admins read, with its code and causes); at claim time, `error` (the reason), `job.id` and `job.kind` | [finish_job.rs], [claim_jobs.rs] |
| WARN | `the job's lease ran out before it died; another worker holds it` | none | [finish_job.rs] |
| ERROR | `could not keep a dead job; …` | `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message), `job.id` | [claim_jobs.rs] |
| WARN | `this release does not know the job's kind, and leaves it for one that does. …`, the first time a worker passes the job over | `job.id`, `job.kind`, `due_at` | [claim_jobs.rs] |
| WARN | `could not pass over a job of a kind this release does not know; …` | `error`, `job.id`, `job.kind` | [claim_jobs.rs] |
| WARN | `a webhook is on, and has no secret, so every request to it is answered with 404: …`, for each such webhook, at each start of `serve` ([ADR 0227](../adr/0227-take-webhooks-from-other-systems.md)) | `webhook`, `variable` (the setting that is to hold the secret) | [webhooks.rs] |
| WARN | `a webhook's request was refused; those that this webhook refuses for this reason in the next 5s are not logged`: once every 5 s at most for each webhook and `reason`, so it says that there were some, never how many; `jobs.webhook.requests` counts each. The sender is told only that the server's log says why | `webhook`, `reason`: a header is missing or cannot be read, the signature is not what any of the webhook's secrets gives, or it was signed more than 5 minutes ago or ahead. Never what was sent | [receive_webhook.rs] |
| WARN | `a webhook's sender signed a request that its module cannot read; those of this webhook in the next 5s are not logged`: likewise | `webhook`, `code` (of the module's error, whose message may quote the request) | [receive_webhook.rs] |
| DEBUG | `the delivery was taken before; nothing queued`, when a webhook's sender sends one again | `job.id` (of the job that it queued then), `delivery` (the webhook, never the id) | [enqueue_once.rs] |
| WARN | `could not free a delivery whose job was not queued; …`, while the database of the jobs module does not answer: the sender's next tries get a 5xx for up to a minute | `error`, `delivery` (as above) | [enqueue_once.rs] |
| WARN | `could not remember a delivery whose job is queued; …`: the same one, a minute later, may queue its job again | `error`, `job.id`, `delivery` (as above) | [enqueue_once.rs] |
| DEBUG | `a job with the same key waits or runs; nothing queued`, when a module dispatches a [unique job](../guides/run-work-in-the-background.md#a-job-unique-by-a-key) again | `job.id` (of the job that holds the key), `job.kind` | [enqueue_job.rs] |
| WARN | `could not keep a job's unique key; …`, for each job whose key was to be kept | `error`, `job.id`, `job.kind` | [enqueue_job.rs] |
| WARN | `could not release a job's unique key; …` | `error`, `job.id`, `job.kind` | [enqueue_job.rs] |
| INFO | `jobs that run on a schedule: …`, once as `serve`, while it runs the workers, and `work` start, where a module that is on has any | the kinds that are `on`, those that are `off` until an admin turns on the feature that they are by, and those whose flag was `unknown`, since it could not be read | [schedules.rs] |
| INFO | `left out a time of a schedule: …`, each time that comes while the job of an earlier one waits, runs or is to be tried again | `job.id` (of that job), `job.kind`, `time` | [queue_scheduled_job.rs] |
| ERROR | `looking whether a time of a schedule has come failed; …`, every 5 seconds until the flags, the queue and the jobs database answer | `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message), `job.kind` | [schedules.rs] |
| WARN | `could not note that a time of a schedule is dealt with; …`, and `could not give back a time of a schedule: …` | `error`, `job.kind`, and `time` of the first | [queue_scheduled_job.rs] |
| INFO | `dropped a job of a schedule at its turn: another has begun since, …`, as after the queue took a job but its answer was lost, or after a long backlog | `other.id` | [take_turn.rs] |
| WARN | `could not tell whether another run of the schedule goes; …`, and `could not tell whether the feature of a schedule is on; …`, each time that a job's turn comes, every 10 seconds, until the jobs database, or the flags, answer | `error`; of the second also `details` (the error's `Debug`: its kind, code and message, and each cause's message) and `feature` | [take_turn.rs], [jobs.rs] |
| WARN | `could not note that a run of a schedule has ended; …` | `error` | [take_turn.rs] |
| WARN | `could not forget the dead jobs of a schedule from before this one; …` | `error`, `job.kind` | [finish_job.rs] |
| ERROR | `claiming jobs failed` | `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [jobs.rs] |
| ERROR | `ending the try failed; …` | `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [jobs.rs] |
| WARN | `counting the jobs that wait failed`, at each export of the metrics until the queue answers within 6 seconds, or 2 where it is in Postgres | `error` (the cause), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [backlogs.rs] |
| WARN | `counting the dead jobs failed`, likewise, for the database that keeps them, which has 2 seconds | `error` (the cause), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [backlogs.rs] |
| WARN | `counting the emails that wait failed`, likewise, for the outbox's, which has 2 seconds too | `error` (the cause), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [backlogs.rs] |
| WARN | `asking when each schedule last had a job failed`, likewise, for the jobs database, which has 2 seconds | `error` (the cause), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [backlogs.rs] |
| WARN | `counting what waits failed: this process is too busy to do it`, at an export for which its runtime read nothing within 7 seconds; to stdout alone | | [backlogs.rs] |
| WARN | `could not put the job off; …`, of each job put off while the queue takes none back | `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [jobs.rs] |
| WARN | `stopping before the job queue has taken every job; …`, once, as a process ends while the queue does not answer | `jobs`, how many it leaves | [jobs.rs] |
| ERROR | `a message on the job queue holds no job; …` | `message.id` | [sqs.rs], [rabbitmq.rs] |
| ERROR | `a job does not open, and was set aside: …`, each time that a worker meets it: again after an hour, a quarter of one on SQS, or a minute, where its key may still come back or another instance may have it; in the first case, that doubles each time in a broker, up to a quarter of an hour ([RB-05](runbook.md#rb-05-handle-dead-jobs)) | `job.id`, `job.kind`, `error` (why, and nothing of what it holds) | [jobs keys.rs] |
| WARN | `a job that does not open could not be sent again; …`, as while RabbitMQ is short of memory or its queue is full; on SQS also `a job that arrived early could not be sent again; …` | `job.id` (`message.id` of one that arrived early), `error` | [sqs.rs], [rabbitmq.rs] |
| ERROR | `a dead job was left out of the list, since its row does not open`, each time that the list is read ([RB-05](runbook.md#rb-05-handle-dead-jobs)) | `job.id`, `job.kind`, `error` (as above) | [jobs postgres.rs] |
| ERROR | `a file was left out of its owner's list, since its row is broken`, each time that the list is read: its name does not open, or is not one | `file.id`, `error` (as above) | [files postgres.rs] |
| WARN | `the channel to RabbitMQ closed; opening another` | `queue` | [rabbitmq.rs] |
| WARN | `RabbitMQ handed out a job before its time: …` | `early_ms` | [rabbitmq.rs] |
| WARN | `could not remove the content of a file whose record …` | `key`, `error` | [upload_file.rs] |
| WARN | `could not queue the removal of the content of a file whose record was not saved; …` | `key`, `error` | [upload_file.rs] |
| WARN | `kept file content because saving the record had an unknown outcome` | `key` | [upload_file.rs] |
| WARN | `could not queue the removal of a deleted file's content; …` | `key`, `error` | [delete_file.rs] |
| WARN | `a deleted file's content is not where this server looks, and no other file is left to tell whether it looks in the right place, while the files module is off: …`, when a `files:DeleteContent` job takes it for removed already ([RB-05](runbook.md#rb-05-handle-dead-jobs)) | `key` | [delete_content.rs] |
| WARN | `could not remove the parts of an upload that ended halfway; …`, of a file of more than 10 MiB on its way to S3 | `key`, `error` | [s3.rs] |
| INFO | `user deleted; their data is being erased` | `user.id`, `by` | [delete_user.rs] |
| ERROR | `the address of a user cannot be read, since their row is broken`, as an admin deletes them, which goes on all the same ([RB-12](runbook.md#rb-12-find-someone-or-correct-their-address-or-name)) | `user.id`, `error` (why, and nothing of what it holds) | [users postgres.rs] |
| WARN | `nobody can read the address of a user who is deleted: …`: what a module keeps under it alone, such as an email about no account, is not erased with the rest | `user.id` | [delete_user.rs] |
| INFO | `user corrected`, by `bento users correct`: which of the two was changed, and neither value. It comes once the new one is saved: that another address has ended the user's sessions too is what the command prints | `user.id`, `field` (`email` or `name`), `by` | [correct_user.rs] |
| ERROR | `a user was left out of a list, since their row is broken: …`, each time that the list of users is read: their address or their name does not open, or is not one ([RB-12](runbook.md#rb-12-find-someone-or-correct-their-address-or-name)) | `user.id`, `error` (why, and nothing of what it holds) | [users postgres.rs] |
| ERROR | `a user was not found by their address, since their row is broken: …`, each time that somebody signs in, signs up, asks for a link or is looked for with it, and is told that nobody has it: their address, their name or another column does not open, or is not one ([RB-12](runbook.md#rb-12-find-someone-or-correct-their-address-or-name)) | `user.id`, `error` (why, and nothing of what it holds) | [users postgres.rs] |
| WARN | `could not end the sessions of a user being erased before their account goes; …`: the pass goes on, and identity's step, which ends them again, fails the try where it cannot either | `user.id`, `error` | [erase_user_data.rs] |
| WARN | `could not delete the account of a user being erased; …` | `user.id`, `error` | [erase_user_data.rs] |
| WARN | `could not erase a deleted user's data in a module; …` | `user.id`, `module`, `error` | [erase_user_data.rs] |
| WARN | `could not erase part of what identity kept about a deleted user; …`, for each step of identity's that failed, such as `listing their tokens as revoked` while the list refuses its script | `user.id`, `step`, `error` | [identity erase_user.rs] |
| WARN | `could not replace a password hash made with other settings; …`, when a sign-in found one after the hashing settings changed, and could not make another, or not store it within a second; the sign-in succeeded ([who is calling](../architecture.md#who-is-calling)) | `user.id`, `error` | [credentials.rs] |
| DEBUG | `did not replace a password hash made with other settings`, for a later sign-in to do, since as many hashes ran as may, or a reset or a change of the password, another sign-in or the user's erasure had changed it, or was about to | `user.id`, `reason` | [credentials.rs] |
| WARN | `a revocation could not be listed; its access tokens work until a job lists it`, when a sign-out, of one session or of every other, the disconnecting of an app, a password reset, a change of password, a reuse of a refresh token, a revocation of a client secret or a corrected address could not write the list of revoked access tokens, as while its server does not answer, refuses the list's script or, having just taken over, refuses to write, or a password reset, a change of password, a sign-out of every other session or a corrected address could not write it all within the 5 seconds that a request lists for, 10 sessions at a time, as on a slow server, and queued an `identity:ListRevokedTokens` job to write the rest ([ADR 0093](../adr/0093-list-revoked-tokens-later-when-the-list-cannot.md)); the request answers 500, or the command that corrects an address fails. A sign-out, a reused refresh token or a revocation of a secret that finds the session ended, or the secret revoked, already, as a client that tries again does, answers 500 too, but queues no job, and logs neither this nor the `ERROR` below; signing out of every other session again logs it each time, with the `job.id` of the one job that waits for the same sessions, however often it is done again; a password reset with a new link, another change of the password, or the same correction again, logs it again, with a job of its own. A request dropped before it queues its job, as when its client disconnects, it times out or its instance stops, logs neither this nor the `ERROR` below, and no job lists its tokens, which work until they expire unless it is done again | `flow` (`sign_out`, `sign_out_others`, `password_reset`, `password_change`, `refresh_token_reuse`, `disconnect_app`, `client_secret_revocation` or `address_correction`), `principal` (the user's or service account's id), `sessions` (a count), `job.id`, `until` (when the entries would have ended: an hour and a minute from the failed write, or from when the time ran out) | [revocations.rs] |
| ERROR | `a revocation could not be listed, nor a job queued to list it: …`: its access tokens work until they expire, unless it is done again once the list answers: [RB-07](runbook.md#rb-07-a-dependency-is-down) says how, for each `flow` | `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message), `flow`, `principal`, `sessions` | [revocations.rs] |
| INFO | `a revocation that could not be listed is listed: its access tokens are refused`, when an `identity:ListRevokedTokens` job wrote it | `job.id`, `flow`, `principal`, `sessions` | [list_revoked_tokens.rs] |
| WARN | `a revocation could not be listed before its access tokens expired; nothing is left to list`, when an `identity:ListRevokedTokens` job ran past `until` and ended without writing | `job.id`, `flow`, `principal` | [list_revoked_tokens.rs] |
| INFO | `a deleted user's data is erased in every module`: after the first pass, `…; a last pass erases what is still being written`; after a last pass, `…; the erasure has finished`; or, when no erasure of the user is noted, as for a last pass that a release before #279 queued once it had run the first pass, or one run again once the sweep has deleted the record of its erasure, `…; no erasure of the user is noted, so none goes on`; or, while its first pass has not succeeded, when a later last pass is queued, when another run of the same pass has ended it, or, for a last pass that a release before #279 queued, when the erasure has a latest last pass, as when a try of its first pass here queued one, or began after it was due, `…; the erasure goes on until …, unless another run of this pass has ended it` | `user.id`; after the first pass, `last_pass_at` | [erase_user_data.rs] |
| WARN | `a deleted user's data is erased in every module, but whether its erasure goes on could not be read`, after a last pass that ended no erasure, when reading the erasure's record then failed: the pass has erased all it would, and succeeds | `user.id`, `error` | [erase_user_data.rs] |
| INFO | `a last pass of a deleted user's erasure that a later one superseded, or that has ended, erases nothing`, for a last pass that the erasure's record does not name, or names once the erasure has ended ([ADR 0094](../adr/0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md)) | `user.id` | [erase_user_data.rs] |
| INFO | `a first pass of a deleted user's erasure that has finished, or that another has replaced, erases nothing`, for a first pass whose erasure the record does not name, or names once it has ended | `user.id`, `erasure.id` | [erase_user_data.rs] |
| INFO | `a deleted user's erasure finished while a first pass of it ran, which queues no last pass` | `user.id`, `erasure.id` | [erase_user_data.rs] |
| WARN | `could not note the erasure of a deleted user, so the account stays until a try notes it; …`, for a first pass that the earlier release queued | `user.id`, `error` | [erase_user_data.rs] |
| INFO | `a last pass of a deleted user's erasure is queued, though a step failed; …`, once the account is gone, on the first pass's first try, or on a later one while the erasure's record names no last pass | `user.id`, `last_pass_at` | [erase_user_data.rs] |
| WARN | `could not queue the last pass of a deleted user's erasure; …`, on a try of the first pass that queues one though a step failed, when queuing it failed too | `user.id`, `error` | [erase_user_data.rs] |
| INFO | `deleted rows kept past their retention period`, when a sweep deleted any | how many, for each table: `identity.refresh_tokens`, `identity.one_time_tokens`, `identity.client_secrets`, `identity.connected_apps`, `identity.revoked_tokens` and `identity.attempt_counts`, which hold rows only without a cache server, `notifications.notifications`, `jobs.dead_jobs`, `jobs.unique_keys`, `users.erasures`; for a project's module, an event for each kind of row, with `module`, `rows` and `deleted` | [retention.rs] |
| ERROR | `deleting rows past their retention period failed` | `module`, for a project's and for `jobs` also `rows`, `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [retention.rs] |
| ERROR | `a row was left out: nothing shows that Bento wrote what it holds`, each time that a signed row is read which does not check out while `APP_ENCRYPTION` is `on`, and is taken for missing ([ADR 0182](../adr/0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)): something other than the server changed or added it. The runbook says [what to do](runbook.md#cybersecurity-procedure-selection) | `table`, `row` (its id), `error` (why, and nothing of what it holds) | [crypto signed] |
| INFO | `made a new version of the module's key`, at the first start of a module that encrypts or signs, and at each `bento keys rotate` ([ADR 0181](../adr/0181-change-the-keys-while-the-server-runs.md)) | `module`, `version` | [crypto keys] |
| WARN | `could not read the versions of the module's key again; going on with those at hand`, while the database does not answer: for 10 minutes at most, and then what needs a key fails | `module`, `error` | [crypto keys] |
| INFO | `encrypted or signed rows anew with the newest version of the module's key`, when a worker found some | `module`, `version`, `rows` (how many) | [crypto renew] |
| ERROR | `rows keep an older version of the module's key, each for a reason of its own: this is the first. …`, when a worker found some that nothing shows Bento wrote, or that Postgres does not write, and again every 10 minutes while they are there | `module`, `rows` (how many), and of the first one `table`, `row` and `error` (why, and nothing of what it holds) | [crypto renew] |
| INFO | `retired a version of the module's key, which no row has needed for an hour` | `module`, `version` | [crypto renew] |
| WARN | `going over a module's rows failed, and is tried again`, in `bento keys rotate` | `error` (of what Postgres has against a row only its code and the constraint) | [crypto renew] |
| ERROR | `going over the rows after a change of the module's key failed`; the workers try again a minute later, or 10 minutes later where they had to leave every row that they found. Where only some tables could not be gone over, `error` names them, and the others are done ([ADR 0185](../adr/0185-tell-a-rows-fault-from-its-tables-by-what-else-postgres-writes.md)) | `module`, `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [retention.rs] |
| INFO | `locked a version with the current root key`, for each that `bento keys relock` locks anew | `module`, `version` | [crypto renew] |
| ERROR | `changing the module's key failed`, in `bento keys rotate --all`, which goes on with the next module | `module`, `error` | [framework keys] |
| ERROR | `rows do not count, each for a reason of its own: …`, in `bento keys check`, once for each module that has any, and ``rows do not count, or will not once APP_ENCRYPTION is `on`, …`` while it is `both` or `off`: something other than the server changed or added them. The runbook says [what to do](runbook.md#cybersecurity-procedure-selection) | `module`, `rows` (how many), and of the first one `table`, `row` (its id) and `error` (why, and nothing of what it holds) | [framework keys] |
| ERROR | `checking the module's rows failed`, in `bento keys check`, which goes on with the next module | `module`, `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [framework keys] |
| WARN | ``APP_ENCRYPTION is `both`: …``, or `off`, once at each start of a command that builds the modules, all but `migrate`, `migrations`, `routes` and `keys`: sensitive values are stored readable then, and with `off`, whoever can change the database can make themselves an admin | none | [commands.rs] |
| INFO | `ACCESS_ADMINS lists who may be an admin: …`, once at each of the same starts while it is set ([ADR 0183](../adr/0183-list-who-may-be-an-admin-in-the-settings.md)) | `admins` (how many ids it holds, never which) | [commands.rs] |
| ERROR | `someone who has an admin's power, or is listed as one who may, cannot be looked up`, in `bento admins`, which prints them as `cannot be read`, and goes on | `principal` (their id), `error` (an internal error's cause, else the error), `details` (the error's `Debug`: its kind, code and message, and each cause's message) | [list_admins.rs] |
| WARN | `this root key of APP_ENCRYPTION_PREVIOUS_KEYS still locks these modules' keys: …`, at each start of `serve` and `work` and of the commands that build the modules | `number` (its place in the list, never the key), `modules` | [framework keys] |
| INFO | `this root key of APP_ENCRYPTION_PREVIOUS_KEYS locks nothing here. …`, at the same starts, for one that can be taken out | `number` | [framework keys] |
| ERROR | `queuing the next day's sweep of the contents that no file record names failed`, at an hourly sweep: the next one tries again | `error` (an internal error's cause, else the error), `details` (the error's `Debug`) | [retention.rs] |
| INFO | `the sweep of the contents that no file record names counted the store`, once a day's count has listed the whole store, a page of 1,000 contents for each `files:SweepUnusedContent` job ([ADR 0164](../adr/0164-sweep-the-contents-that-no-file-record-names.md), [ADR 0190](../adr/0190-count-the-whole-store-before-the-sweep-removes-anything.md)). Counts only, never a key | `day`; of the contents that it listed, how many: `listed`, `not_files` (whose key is not a file's id, which it leaves alone), `used` (that a record names), `young` (that no record names, stored less than a day and `APP_REQUEST_TIMEOUT_SECS` ago), `unused` (the others) and `removed`; `removing` (whether `files:SweepUnusedContent` is on, so that a second pass removes the unused ones) | [sweep_unused_content.rs] |
| INFO | `the sweep of the contents that no file record names went through the store again, and removed those that it may`, once the second pass has, where the count found unused contents and the feature was on | the same, of this pass; `removing` as at its last page | [sweep_unused_content.rs] |
| WARN | `the sweep of the contents that no file record names removes nothing: …`, in place of the count's line, when it found more unused contents than used ones: the files database may not be the store's ([RB-11](runbook.md#rb-11-sweep-the-contents-that-no-file-names)) | the same as the count's | [sweep_unused_content.rs] |
| WARN | `the cache failed; …`, when a command gets no answer, until INFO `the cache answers again` | `cache` (its variable), `error` | [cache.rs] |
| WARN | `the cache refused a command; …`, when the server answers a command with an error, such as an ACL's `NOPERM`, or `OOM` or `MISCONF` for a write, once every 5 s at most for each module's cache, for the identity module's cache server, and for the callers' windows of read-your-writes; the cache is not skipped | `cache` (its variable), `error` (what the server answered) | [cache.rs] |
| WARN | `a command waited … behind others for the cache, and was not sent; …`, when 256 were under way on its connection for all of 50 ms, for a cached value, or 2 s, for any other command: the server is slow, or is asked for more than it keeps up with; once every 5 s at most for each cache; the cache is not skipped | `cache` (its variable) | [cache.rs] |
| WARN | `callers' windows of read-your-writes cannot be read: …`, as the cache that keeps them starts to fail, until INFO `callers' windows of read-your-writes can be read again: …`, once none has failed for 5 s; meanwhile every signed-in caller's lists read from the writers | `error` (its `Debug`, with the cause) | [database.rs] |
| WARN | `callers' windows of read-your-writes cannot be opened: …`, as that cache starts to fail, or to refuse them alone, as when it is out of memory, until INFO `callers' windows of read-your-writes are opened again, …`, once none has failed for 5 s; meanwhile a signed-in caller's lists may miss what they just wrote | `error` (its `Debug`, with the cause) | [database.rs] |
| WARN | `AUTH_JWT_PREVIOUS_SECRETS is set: …`, once at each start but those of `migrate`, `migrations` and `routes` while it lists a secret, since whoever knows one can sign a token for any user | `listed` (how many, never which) | [modules.rs] |
| WARN | `the identity module's cache server may evict keys when it runs out of memory, …`, once as `serve` and `work` start, when the server names a `maxmemory-policy` other than `noeviction` | `policy` | [modules.rs] |
| WARN | `the eviction policy of the identity module's cache server could not be read: …`, once as `serve` and `work` start, when the server refuses `CONFIG`, as ElastiCache and MemoryDB do, or does not answer | none | [modules.rs] |
| WARN | `the identity module's cache server did not answer as this process started, so whether it runs the script that lists revoked access tokens was not checked: …`, once as `serve` and `work` start | `cache` (its variable), `error` | [modules.rs] |
| WARN | `the identity module's cache server did not answer as this process started, so whether the list of revoked access tokens can be read there was not checked: …`, once as `serve` and `work` start, where this server keeps the accounts | `cache` (its variable), `error` | [modules.rs] |
| WARN | `the list of revoked access tokens begins again: …`, once for each restart, failover, restore or loss of data of the identity module's cache server, or, without one, of its Postgres, and on a new one; in Postgres, also where nobody was given a token for a day. Every client then refreshes once, after one 401 | none | [revoked_tokens.rs] |
| WARN | `the list of revoked access tokens begins again for this instance alone: …`, once for each instance, when that server refuses to write as well, as one that has just taken over may; every client then refreshes once for each instance it reaches, until the server writes again | none | [revoked_tokens.rs] |
| ERROR | `the list of revoked access tokens began later than this instance's clock has it: …`, when that is too far ahead to wait for, more than 4 seconds, as an instance issues a token, once for each time the list begins so: every token it issues is refused until its clock gets there ([RB-07](runbook.md#rb-07-a-dependency-is-down)) | `ahead_secs` | [revoked_tokens.rs] |
| WARN | `the identity module's cache server did not answer as this process started, so whether it runs the script that counts attempts was not checked: …`, once as `serve` and `work` start, where this server keeps the accounts and a limit on attempts is on | `cache` (its variable), `error` | [attempts.rs] |
| WARN | `the identity module's cache server did not answer as this process started, so whether it runs the script that counts requests was not checked: …`, once as `serve` starts, once a limit on requests is on, unless an identity provider keeps the accounts | `cache` (its variable), `error` | [rate_limits.rs] |
| WARN | `the feature's rollout cannot be read, …` | `feature`, `error` | [flags.rs] |
| WARN | `nothing can tell whether the feature is on, so work for it is queued, …`, as a use case queues work for a feature whose rollout cannot be read | `feature`, `error` | [kernel's features.rs] |
| INFO | `the feature is off by the turn of this work, which is dropped`, as a job finds that the feature it was queued for is off | `feature` | [kernel's features.rs] |
| WARN | `a feature that no module declares is off; …`, each time a use case or a job asks for it | `feature` | [flags.rs] |
| INFO | `feature rollout set` | `feature`, `everyone`, `percent`, `users` (a count), `by` | [update_feature.rs] |
| WARN | `… cannot be read: another transaction holds a lock on a table that it is in. …`, of `what callers may do`, `what callers may do in a tenant`, `the list of revoked access tokens`, `which features are on` or `which users an identity provider's users are`: once for each, in each process, as the first read of it has waited 2 seconds for a lock for nothing, until the INFO `… can be read again: no lock is in the way`, as the next gets an answer. Meanwhile the requests that need it fail, or find the feature off, most of them at once ([ADR 0247](../adr/0247-let-a-lock-on-one-table-fail-only-the-requests-that-need-it.md), [RB-07](runbook.md#rb-07-a-dependency-is-down)) | none | [common_read.rs] |
| WARN | `behind this connection pooler, a statement waits for a lock for as long as another transaction holds it: …`, once for each database that a command reaches through a pooler that lends its connections for a transaction, as the command starts, while the role there has no `lock_timeout` ([guide](../guides/run-the-image.md#5-put-a-connection-pooler-in-front-of-postgres)) | `variable` | [resources.rs] |
| WARN | `slow statement: …` (sqlx, 1 second or more) | `summary`, `db.statement`, `elapsed_secs`, `slow_threshold` and others | sqlx defaults |
| INFO | `idle connections of the pool gave no answer within 5 seconds, …`, from `serve`, at a pass, every 5 s, of those that it asks while nobody uses the pool, or takes while it opens others, as after Postgres restarts or fails over, or while the network to it carries nothing: within 10 s of it. They are closed, and the same pass opens others in their place, or logs that it cannot: the `WARN` below, or a line at `DEBUG` where the last `WARN` of that shortfall is less than a minute old ([ADR 0136](../adr/0136-keep-each-pools-connections-open.md)). sqlx logs nothing of them | `pool` (its variable), `closed` | [resources.rs] |
| WARN | `the pool holds fewer connections than it keeps open, and cannot open more: …`, from `serve`, at the first pass that finds a pool short of the connections that it keeps open (`*_MIN_CONNECTIONS`), whether the pool is in use or not, and again at most once a minute while passes still find it short, since a pool in use may have no pass that ends the failure until its load drops; the passes between log at DEBUG. A pass in which requests use the pool, and it counts them, cannot tell whether Postgres answers, since sqlx counts a place from before its connection opens: it logs at DEBUG, and changes nothing that was said, so that while requests that Postgres refuses take as many places, this waits for them to leave one free | `pool`, `held`, `minimum`, `error` | [resources.rs] |
| INFO | `the pool holds the connections that it keeps open again`, from `serve`, after the `WARN` above, once no pass has found the pool short for 5 s, at the first pass that ends with them idle, each having answered in that pass, and whose own attempt to open one, if it made one, did not fail: never while Postgres refuses them, but it may come late, within about 5 s of Postgres taking connections again, or, while requests keep the pool in use, not until its load drops | `pool`, `minimum` | [resources.rs] |
| ERROR | `the task that keeps the pool's connections open has ended: …`, from `serve`, if that task panics: the pool keeps none open until the process restarts | `pool`, `error` | [resources.rs] |
| WARN | `acquired connection, but time to acquire exceeded slow threshold` (sqlx, `sqlx::pool::acquire`, over 2 s): a request, or the keeper, waited that long for a connection and got one, as when a flood holds every connection, or Postgres takes connections again 2 s or more into the keeper's pass | `acquired_after_secs`, `slow_acquire_threshold_secs` | sqlx defaults |
| INFO | `ping on idle connection returned error` (sqlx): a request took an idle connection that Postgres had ended, before the keeper found it; sqlx opens another in its place | `error` | sqlx defaults |
| WARN | `error occurred while testing the connection on-release` (sqlx): a connection given back was broken, as when Postgres ended it while a request held it | `error` | sqlx defaults |
| WARN | `accepting a connection failed; pausing briefly`, as when the process has run out of file descriptors | `error` | [serve.rs] |
| INFO | `stopping with connections still open`, when some are, `APP_REQUEST_TIMEOUT_SECS` and 10 seconds after `bento serve` stopped accepting connections, or 5 seconds after its last request ended, if that is later: their clients still take their answers, or leave them ([ADR 0147](../adr/0147-close-a-connection-whose-client-takes-nothing.md)) | `connections` (a count) | [serve.rs] |
| WARN | `could not send the last traces` (or `metrics`, `logs`) | `error` | [telemetry.rs] |

Startup and shutdown events are in [commands.rs], [health.rs] and [modules.rs]: among them `starting`, with `version` and `commit`; `the APIs and modules that are on, beside those that always are`, with `on`, which names each and what turned it on (`APP_GRAPHQL`, or the file, such as `/app.toml`); `this module is off, and ran before: …`, with `module` and, for files, the `storage` that a deleted user's files are deleted from; `this module is off, and has no tables on the database that this variable names: …`, with `module` and `variable`, such as `DATABASE_URL`: if its tables are on another, a setting was lost, and nothing erases a deleted user from them; all since #439 ([switches](../architecture.md#switches)); `the identity provider keeps the accounts, and …`, which says who may come in, everyone with a good token, or only those with a claim, with `issuer`, and `claim` and `value` as `AUTH_OIDC_REQUIRED_CLAIM` has them ([ADR 0230](../adr/0230-let-in-only-tokens-with-a-given-claim.md)); `readiness answers 503; serving until the delay ends`, with `delay_secs`; and `answering the health probes`, with `addr`. The table does not hold every event: for the others, such as some of what the RabbitMQ and SQS adapters log, read the code.

### What is not measured

- **Successful requests** leave no log line at the default `RUST_LOG`: tower-http logs them at `DEBUG`.
- **GraphQL:** no span or duration for a field. A request refused before its operations run, such as one past a limit (413), has the request's signals alone.
- **Dependencies:** no span or metric for calls to databases, caches, the blob store, brokers, mail or the identity provider; no cache hits. Of a full database pool, not how many requests wait for a connection, nor for how long: only the log tells, of a wait of 2 seconds or more, and of those that waited in vain, `requests`.
- **The outbox:** no delivery time, nor what each pending email waits for. A failed email shows as its dead job.
- **The job queue:** nothing by kind of what waits or is dead, nor how many jobs run, or wait for their time, such as those that a handler put off. With SQS and RabbitMQ, not for how long the jobs that are due have waited ([ADR 0112](../adr/0112-measure-the-backlogs-of-jobs-and-of-email.md)). A job that dies when claimed has no `jobs.try.duration` point; one that runs twice counts twice.
- **Downloads that break off:** `http.server.request.duration` ends as a download's first piece is ready, so it says nothing of how long the rest took, and counts one that breaks off as the 200 that it began as. Where the store failed, the log has an `internal error`, with the request's id; Sentry has it without the route and the id ([ADR 0151](../adr/0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md)).
- **Panics:** no data point for the request; Sentry, when on, gets the panic.
- **Resources and instances:** no process, runtime, in-flight or size metrics, and no profiling ([not included yet](../architecture.md#not-included-yet)).
- **Data correctness:** a record without content, or content without a record, shows only as a failed download or a warning.
- **Refusals:** who was refused, or from where. Of refused sign-ins, how many for each reason: their events are kept rare, and the request's and the GraphQL operation's metrics count them without it. What a use case refuses by itself, without asking the policies, is in no metric but those ([security signals](#security-signal-completeness)).

## Instrumentation contract

- **Naming, units, labels, and schema ownership:** HTTP signals, the metrics of the database pools and the attributes of GraphQL operations and feature checks follow OpenTelemetry's conventions; durations are in seconds; metric attributes take few values, never ids or paths ([conventions](../conventions.md)). The maintainer owns the names, which are [promised](#stable-names).
- **Request, job, and trace correlation:** `request_id` on the span, its stdout lines and the Sentry tag; trace and span IDs on OTLP log records; callers' traces continued; job tries linked to the trace that queued them. Emails and outgoing calls carry no trace.
- **Environment, release, and deployment identifiers:** the [resource's attributes](#resource-attributes), where the image's build names its commit, and `OTEL_RESOURCE_ATTRIBUTES`; `SENTRY_ENVIRONMENT`, `SENTRY_RELEASE` (`bento@<version>+<commit>` by default from such a build) and the host's name; the log's `starting` line, with `version` and `commit`. The project adds the environment.
- **Sampling and high-cardinality limits:** all traces kept by default (`parentbased_always_on`), job tries sampled apart from their requests; logs filtered, not sampled ([limits](../guides/observability.md#limits)).
- **Sensitive fields and redaction:** the [data policy](#telemetry-data-policy), under rule 14 of [AGENTS.md](../../AGENTS.md#rules).
- **Collection, transport, storage, access, and retention:** the [export paths](#export-paths). Storage, access and retention are the project's; telemetry with user ids is personal data ([privacy](privacy.md)).
- **Volume and cost budget:** Unknown: not measured, and no budget is set.

### Export paths

| Path | On when | What it gets |
|---|---|---|
| stdout, or stderr for the commands that run once | always | each event `RUST_LOG` lets through, but what [telemetry.rs] keeps out of every path, the AWS SDK's past `DEBUG` and a `baggage` header that cannot be read, as `pretty` text or `json` (`LOG_FORMAT`; the [Docker image](../../Dockerfile) sets `json`), with its span's fields |
| OTLP over HTTP with protobuf | an OTLP endpoint is set, or `OTEL_<SIGNAL>_EXPORTER=otlp`; `OTEL_SDK_DISABLED=true` turns it off | traces, log records and metrics, in batches from background threads |
| Sentry | `SENTRY_DSN` is set | `ERROR` events and panics as issues, earlier `INFO` and `WARN` events as breadcrumbs |

The [settings](../guides/observability.md#settings) are checked at startup by [config.rs]; the exporters' own crates log to stdout only ([telemetry.rs]).

### Telemetry data policy

| Data | In telemetry? | Where, or how it is kept out |
|---|---|---|
| Passwords and tokens, the codes of connected apps among them | No | Hashed, and redacted in `Debug`. A request's `Authorization` header is not recorded, and `url.path` has no query. A GraphQL operation's query and variables are never recorded, only its type and the name that the client gave it |
| Email bodies, with their links | No | Email types leave the body out of `Debug`, and since #32 the `log` transport logs `to` and `subject` only. The AWS SDK, which would log each email sent through SES at `TRACE`, records nothing past `DEBUG` (#78) |
| Connection strings and keys | No | `Endpoint`, `BuiltinAuthConfig`, `MailTransport`, `MailApiConfig`, `EmailApiSettings` and `SentryConfig` redact them in `Debug`. A bad OTLP header, `SENTRY_DSN` or `JOBS_RABBITMQ_URL` is reported by name only |
| User ids | Yes | `url.path` (`/api/v1/users/{id}`); `user_id` and `by` in two `INFO` events, `actor.id`, `principal.id` and, for a change to a user, `resource` in `change recorded`, `principal` where a revocation could not be listed, `user.id` where a password hash was not replaced, where a user was corrected, left out of a list or not found by their address, and `user.id` and `by` in the erasure's events; not the query filters (`ownerId`, `customerId`). Sentry gets event fields, not span fields |
| Email addresses | Rarely | `to` with `MAIL_TRANSPORT=log`; in error `details`, a cause's message that quotes an input, and before #206, a database error's detail. To stdout, `bento grant-role` prints the user's address, and `bento dead-jobs show` a dead job's payload, which holds one for a deleted user's erasure |
| The caller's address and headers | Some headers | The server records `x-request-id`; and, while traces are exported, `traceparent`, whose ids the spans take, and `tracestate`, in which the caller may write up to 32 entries of 512 characters. A job keeps the last two. Not the address; Sentry's `send_default_pii` is off |
| File names and contents; job payloads | No | Names travel in the query string. Payloads stay in the queue and `jobs.dead_jobs`, encrypted; a `job.invalid_payload` error can quote a value. The AWS SDK, which would log the jobs on SQS at `TRACE`, records nothing past `DEBUG` (#78) |
| Error details | Yes | `details` is the error's `Debug`: its kind, code and message, and each cause's message, never a cause's `Debug`, so not Postgres's detail, which quotes the row in a constraint error (#206). A message that quotes an input stays, such as Postgres's `invalid input syntax for type uuid: "…"` ([KI-18](known-issues.md)) |
| SQL | Slow statements | `db.statement`, with placeholders, without bound values |
| A caller's `baggage` | No | The server reads it by default, and records it nowhere: a job keeps `traceparent` and `tracestate` alone ([ADR 0124](../adr/0124-keep-a-jobs-trace-without-its-callers-baggage.md)), and the log leaves out what the SDK says of a header that it cannot read, which holds it whole |
| The host's name | In Sentry | `server_name` |

## Dashboards and alerting

None ships, there is no catalogue, and Bento provisions nothing in the local Grafana. Worth an alert, with conditions, thresholds and [runbook](runbook.md) procedures set by the project: dead jobs (`jobs.dead.count`, which includes those that died when claimed, or `outcome` `dead`); jobs that no worker takes (`jobs.due.longest_wait`, or, with SQS and RabbitMQ, a `jobs.due.count` that does not come down again); a schedule that has had no job for longer than its times are apart (`jobs.schedule.since_last_run`), and one of which each time is left out (`jobs.schedule.runs`, by `outcome`); retries; `claiming jobs failed`; emails, by the outcomes of `notifications:SendEmail`, by `notifications.pending.longest_wait`, by `the email provider refuses the sender: …`, which someone must act on within a day, and by `queuing jobs for overdue emails failed`; 5xx and timeouts by route; GraphQL operations that the server failed (`error.type` `internal`, `request.at_capacity` or `request.server_busy`); readiness failures; a cache that stays out; a database pool whose `used` connections stay at its limit; a revocation that could not be listed, nor a job queued to list it; unreadable rollouts; key fetch failures; slow SQL; bad queue messages; a refresh token used twice; a rise in refused sign-ins, or in `access.denials` for users or service accounts; anything in `crypto.refused`; a scheduled `bento keys check` that exits with another code than 0, or that did not run; and no data from an instance that answers probes. Traces, logs, breadcrumbs, a dead job's details and an email's `last_error` support investigation. A series exists only after its first measurement, so alerting on absence needs a source that always reports, as the gauges of what waits do while the queue and the database answer, and the metrics of the database pools whether they do or not.

## Monitoring the telemetry system

- The first log lines say what is exported; settings that cannot work stop the server ([when nothing arrives](../guides/observability.md#when-nothing-arrives)).
- Retries, the warning and `ERROR` when they run out, and the shutdown flush are as the [guide] says. A full batch queue drops what overflows, with a warning at the first drop and the total at shutdown. All of this goes to stdout only, and nothing counts the loss.
- Metrics leave every 60 seconds by default. Neither clocks nor arrival are checked.

## Verification

| Scenario | Expected signal and action | Safe exercise method | Environment | Actual result | Evidence |
|---|---|---|---|---|---|
| Request span and metric | named after the route, continuing the caller's trace, without the query; a 5xx is an error; series by route | unit tests ([observability.rs], [telemetry.rs]) | CI | PASS | CI run |
| GraphQL operations' spans and metric | each operation a span inside its request's, a batch's too; why it failed, by code; an error, as its request's is, when the server failed it; what its resolvers log inside it; no password or address of a sign-in | unit tests ([graphql_telemetry.rs]) | local | Local PASS | Local: 2026-12-23, for #61 |
| Feature checks | each counted, by feature and answer, and never by caller, with a caller who is then refused; the flags that the modules are given count | unit tests ([features.rs]) and [telemetry_names.rs] | local | Local PASS | Local: 2026-12-23, for #85 |
| Denials | each counted once, by action and kind of caller, and by nothing that says who or about what, whatever the caller is told, a 404 included; not a question that only chooses the error, nor a failure to decide; those of every module, access included | unit tests ([authorizer.rs], [authorization.rs]) and [telemetry_names.rs] | local | Local PASS | Local: 2026-12-24, for #61 |
| Refresh tokens used twice, and refused sign-ins | one `WARN` for each session, or for each reason in each flow in 5 s, with the flow and the reason alone: no token, password, address, session or user; none for a token used once, a sign-in that succeeds, or a token whose session a sign-out ended first | unit tests ([refresh_tokens.rs], [sign_out.rs], [sign_in.rs]), and the [contract](../../modules/identity/infrastructure/tests/contract.rs) of what says that a session ended | local | Local PASS | Local: 2026-12-24, for #61, with Postgres 16.16 |
| Someone connects an app, with a wrong password, a code and a refresh token that come back on the way | none of the passwords, codes and tokens, the app's PKCE secret or its `state` in any span or metric, nor in the log, at `TRACE` for every crate | [telemetry_names.rs] | local | Local PASS | Local: 2026-12-26, for #429 |
| Jobs, those that send emails included | each try a trace linked to the one that queued it; tries counted by outcome | unit tests ([jobs.rs], [enqueue_job.rs]) | CI | PASS | CI run |
| The gauges of what waits | how many jobs wait, for how long, and how many are dead, on each queue; how many emails wait, and for how long; one reading an export; nothing for a store that fails or hangs, a `WARN`, and every other metric all the same; from `serve` and from `work` | unit tests ([backlogs.rs]), the contracts of the ports, of [jobs](../../modules/jobs/infrastructure/tests/contract.rs) and of the [outbox](../../modules/notifications/infrastructure/tests/contract.rs), and [server/tests/telemetry.rs](../../server/tests/telemetry.rs) | local | Local PASS | Local: 2026-12-23, for #61, with Postgres 16.16, RabbitMQ 4.4.1 and ElasticMQ 1.7.1 |
| The database pools | how many connections each has, used and idle, and the most it may have, by the variable that names it and nothing of its URL; from `serve` and from `work` | unit tests ([pools.rs], [resources.rs], [config.rs]) and [server/tests/telemetry.rs](../../server/tests/telemetry.rs) | local | Local PASS | Local: 2026-12-24, for #86, with Postgres 18.7. In Prometheus 3.17.0, the sum over two `serve` and a `work` was that of `pg_stat_activity` |
| Logs and Sentry | log records in their trace; the exporters' crates on stdout only; `ERROR` events as issues | unit tests ([telemetry.rs]) | CI | PASS | CI run |
| The AWS SDK's logs | nothing of its crates' past `DEBUG`, whatever `RUST_LOG` says | `the_aws_sdk_records_nothing_past_debug_whatever_rust_log_says` ([telemetry.rs]) | local; CI | Local PASS reported in #78; CI PASS | Local: `1740422`, 2026-12-07. CI run [47944756415](https://github.com/nilesuan/bento-rs/actions/runs/47944756415/job/147067800600) on `0c1c029` (#78), 2026-12-07 |
| A `baggage` header that cannot be read | nothing of it in the log, whatever `RUST_LOG` says, but its length when it is over 8 KB | `a_baggage_that_cannot_be_read_does_not_reach_the_log` ([telemetry.rs]) | local; CI | Local PASS; CI PASS | Local: 2026-12-23, for #354. CI run [51441595307](https://github.com/nilesuan/bento-rs/actions/runs/51441595307) on `25813d8` (#354), 2026-12-23 |
| Settings and redaction | bad OTLP settings stop the server; secrets stay out of `Debug` | unit tests ([config.rs], redaction tests) | CI | PASS | CI run |
| The binary exports | the three signals over OTLP | [server/tests/telemetry.rs](../../server/tests/telemetry.rs) | CI | PASS | CI run |
| Real backends: otel-lgtm at this revision, the named backends, Sentry | the signals arrive, jobs included | the guide's [steps](../guides/observability.md#try-it-on-your-machine) and settings | local; each service | NOT RUN | pull request 10 reports a manual otel-lgtm run before jobs existed; no output kept |
| A backend that does not answer | requests unaffected; a warning and an `ERROR` on stdout | a refusing endpoint | local | NOT RUN | none |
| Trace sampling | a ratio sampler keeps its share | count the traces | local | NOT RUN | only the setting is checked |
| Missing data | silence is noticed | stop the collector | local | NOT RUN | no check ships |
| Alert delivery | N/A: no alert ships | N/A | N/A | N/A | N/A |

The CI run is GitHub Actions run 47364609118 (2026-12-04, commit `c615b15`, this branch's code, [ci.yml](../../.github/workflows/ci.yml)); its log lists each test as `ok`. A row that names a run of its own passed in that run instead. A PASS holds for the commit its run tested, not a deployment ([test report](test-report.md)).

## Ownership and improvement

The maintainer owns the instrumentation, the guide and this plan ([definition of done](../../AGENTS.md#definition-of-done)). The project owns collectors, backends, dashboards, alerts, routing, retention, access and cost, and sets the endpoint and key, names, sampler, `RUST_LOG`, `LOG_FORMAT`, `SENTRY_*` values, cost budget, SLO targets and a check that telemetry arrives. Reviews follow the trigger above, the [changelog](../../CHANGELOG.md) and the [maintenance plan](maintenance-plan.md).

Findings, each checked against the code:

- Three statements had fallen behind the code, and #16 corrects them. [conventions.md](../conventions.md) named `DatabaseConfig` among the types that write a redacting `Debug`; it derives `Debug`, and `Endpoint` redacts ([config.rs]). The [guide] said stdout lines carry `trace_id`, which they do only while traces are exported, and that a dropped batch logs a warning, where the SDK also logs an `ERROR`.
- A job that dies when claimed ([claim_jobs.rs] line 74) gets no `jobs.try.duration` point ([what is not measured](#what-is-not-measured)).

The [PRD](prd.md#open-questions-and-decision)'s question on telemetry has its answers, each in a decision record, since #61.

## Observing delivery agents

N/A: agents help write the code ([AI-assisted delivery](ai-assisted-delivery.md)), but none runs in CI or in a running service.

## AI quality and evaluation health

N/A: Bento has no AI capability.

## Detailed measurement and implementation records

No separate catalogue exists: the linked code, the [guide] and [testing](../testing.md) are the records.

### Candidate service level indicators

Proposals only: the window, the SLO and the owner of each are the project's.

| SLI ID and journey | Good event definition | Eligible events or denominator | Source or query |
|---|---|---|---|
| SLI-01 API requests | status below 500 | `/api/v1/` routes and `POST /graphql` | `http.server.request.duration` without `error.type`, over all |
| SLI-02 API latency | below 500 within a threshold at a bucket boundary | as SLI-01 | the histogram's buckets |
| SLI-03 Sign-in | below 500 within a threshold; a refused password counts as good | the sign-in and refresh routes (404 with an identity provider) | the same histogram |
| SLI-04 Email delivery | sent within a threshold of being queued | emails past the threshold; `pending` or `failed` is bad | `notifications.notifications`: `status`, `created_at`, `sent_at` |
| SLI-05 Background jobs | a try that ends done | tries that ended in the window | `jobs.try.duration` by `outcome`. Not from `jobs.dead_jobs`: retrying or deleting a dead job removes its row, which would take its death out of past windows. A job that dies when it is claimed, its tries spent, records no try, so it is not counted until such deaths are recorded as events |
| SLI-06 File transfer | below 500 | `POST /api/v1/files`, `GET /api/v1/files/{id}/content` | the same histogram, which a download that breaks off passes as good |

Probes and `GET /graphql` are left out; a failed GraphQL operation answers 200 and counts as good in SLI-01, so a project that serves GraphQL gives its operations an indicator of their own, from `api.graphql.operation.duration`: good without `error.type` `internal`, `request.at_capacity` or `request.server_busy`. An operation whose answer is left out of a batch only once that is to be sent counts as good there: a warning in the log tells of it. Those of a request that is refused before any of it runs do not count there: with a 503, the request is a bad one in SLI-01. An empty window is Unknown. Allowed bad events = eligible × (1 − target); burn rate = observed bad fraction ÷ allowed bad fraction.

## Security signal completeness

- **Recorded:** status codes, 401 and 403 included; token refusals (`DEBUG`); refused client credentials, with the client id that was sent; good tokens without an account, and of those that lack the claim which `AUTH_OIDC_REQUIRED_CLAIM` asks for, one every 5 seconds at most for each reason; new identity provider users; rollout changes with `by`; built-in roles and policies brought in step at startup; users deleted or corrected, with `by`, and the erasure of a deleted user's data; each change to who may do what, with who made it, saved in `access.changes` and `identity.changes` and logged as `change recorded` ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)); each new version of a module's key ([ADR 0181](../adr/0181-change-the-keys-while-the-server-runs.md)); what was read and did not count, since nothing shows that Bento wrote it, by table and reason; apps that people let into their accounts and disconnected among them ([ADR 0165](../adr/0165-let-people-connect-apps-on-a-page-of-this-server.md)); and, without saying whose, each refresh token, and each code of an app's, used twice, refused sign-ins, once every 5 seconds at most for each reason in each flow, and how many requests the policies deny, by action and kind of caller ([ADR 0133](../adr/0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md)).
- **Not recorded:** sign-ups, sign-ins, and resets and changes of a password, that succeed; a sign-up or a link that is refused for another reason than a limit; a refresh token that is refused because it is unknown or has expired, or because its session has ended; and denials as events. What a command changes, such as the CLI repairs, the dead jobs that `bento dead-jobs` retries or deletes, the rollouts that `bento set-rollout` sets, the versions that `bento keys rotate` makes and what `bento clear-grants` takes away, is recorded as the system's change, without who ran it. Only the host's logs can name the operator, where a project keeps them; no document asks it to. No caller address is kept, so an incident's scope needs the proxy's logs. An attempt refused past its limit is a point of `identity.attempts.refused`, and an `INFO` event, `too many attempts: refused; …`, each with its flow alone, the event once every 5 seconds at most for each flow ([ADR 0038](../adr/0038-limit-attempts.md), [ADR 0137](../adr/0137-log-refused-attempts-once-every-5-seconds-for-each-flow.md)): neither says who, or from where. A request refused past the limits on requests, which are off until a project sets them, is a 429 of its route, and an `INFO` event, `too many requests: refused; …`, with its bucket alone, once every 5 seconds at most for each ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)): nor does it say who.
- Sampled traces and filtered logs do not suffice for audit, and are not the record: the records of changes to who may do what are kept apart from them, in each module's tables, for good, and `change recorded` is a copy for a backend that the database's owner cannot edit ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). No detection or evidence plan exists ([threat model](threat-model.md), [SECURITY.md](../../SECURITY.md)).

## Completion check

- [ ] Critical journeys and failure modes have meaningful signal coverage.
- [ ] Telemetry handling covers correlation, privacy, retention, volume, and cost.
- [ ] Signal generation, missing data, and alert delivery have verification plans and results.

None is met: the gaps above remain, retention, volume and cost are Unknown, and missing data and alert delivery are NOT RUN.

[HTTP server spans]: https://opentelemetry.io/docs/specs/semconv/http/http-spans/
[HTTP server metrics]: https://opentelemetry.io/docs/specs/semconv/http/http-metrics/
[HTTP attributes]: https://opentelemetry.io/docs/specs/semconv/registry/attributes/http/
[URL attributes]: https://opentelemetry.io/docs/specs/semconv/registry/attributes/url/
[error attributes]: https://opentelemetry.io/docs/specs/semconv/registry/attributes/error/
[GraphQL spans]: https://opentelemetry.io/docs/specs/semconv/graphql/graphql-spans/
[GraphQL attributes]: https://opentelemetry.io/docs/specs/semconv/registry/attributes/graphql/
[feature flag attributes]: https://opentelemetry.io/docs/specs/semconv/registry/attributes/feature-flag/
[database metrics]: https://opentelemetry.io/docs/specs/semconv/db/database-metrics/
[database attributes]: https://opentelemetry.io/docs/specs/semconv/registry/attributes/db/
[service attributes]: https://opentelemetry.io/docs/specs/semconv/resource/service/
[VCS attributes]: https://opentelemetry.io/docs/specs/semconv/registry/attributes/vcs/
[guide]: ../guides/observability.md
[observability.rs]: ../../framework/src/observability.rs
[graphql_telemetry.rs]: ../../framework/src/graphql_telemetry.rs
[jobs.rs]: ../../framework/src/jobs.rs
[schedules.rs]: ../../framework/src/schedules.rs
[backlogs.rs]: ../../framework/src/backlogs.rs
[pools.rs]: ../../framework/src/pools.rs
[webhooks.rs]: ../../framework/src/webhooks.rs
[health.rs]: ../../framework/src/health.rs
[attempts.rs]: ../../framework/src/attempts.rs
[busy.rs]: ../../framework/src/busy.rs
[authorizer.rs]: ../../framework/src/authorizer.rs
[hosts.rs]: ../../framework/src/hosts.rs
[rate_limits.rs]: ../../framework/src/rate_limits.rs
[app.rs]: ../../framework/src/app.rs
[serve.rs]: ../../framework/src/serve.rs
[auth.rs]: ../../framework/src/auth.rs
[commands.rs]: ../../framework/src/commands.rs
[modules.rs]: ../../framework/src/modules.rs
[telemetry.rs]: ../../shared/platform/src/telemetry.rs
[telemetry_names.rs]: ../../server/tests/telemetry_names.rs
[config.rs]: ../../shared/platform/src/config.rs
[resources.rs]: ../../shared/platform/src/resources.rs
[cache.rs]: ../../shared/platform/src/cache.rs
[database.rs]: ../../shared/platform/src/database.rs
[common_read.rs]: ../../shared/platform/src/database/common_read.rs
[error.rs]: ../../shared/web/src/error.rs
[provider.rs]: ../../modules/identity/application/src/provider.rs
[oidc.rs]: ../../modules/identity/infrastructure/src/oidc.rs
[revoked_tokens.rs]: ../../modules/identity/infrastructure/src/revoked_tokens.rs
[senders.rs]: ../../modules/notifications/infrastructure/src/senders.rs
[queue_email.rs]: ../../modules/notifications/application/src/queue_email.rs
[outbox.rs]: ../../modules/notifications/infrastructure/src/postgres.rs
[enqueue_job.rs]: ../../modules/jobs/application/src/enqueue_job.rs
[enqueue_once.rs]: ../../modules/jobs/application/src/enqueue_once.rs
[receive_webhook.rs]: ../../modules/jobs/application/src/receive_webhook.rs
[finish_job.rs]: ../../modules/jobs/application/src/finish_job.rs
[claim_jobs.rs]: ../../modules/jobs/application/src/claim_jobs.rs
[queue_scheduled_job.rs]: ../../modules/jobs/application/src/queue_scheduled_job.rs
[take_turn.rs]: ../../modules/jobs/application/src/take_turn.rs
[enqueue_job.rs]: ../../modules/jobs/application/src/enqueue_job.rs
[sqs.rs]: ../../modules/jobs/infrastructure/src/sqs.rs
[rabbitmq.rs]: ../../modules/jobs/infrastructure/src/rabbitmq.rs
[jobs keys.rs]: ../../modules/jobs/infrastructure/src/keys.rs
[jobs postgres.rs]: ../../modules/jobs/infrastructure/src/postgres.rs
[files postgres.rs]: ../../modules/files/infrastructure/src/postgres.rs
[places.rs]: ../../shared/web/src/places.rs
[large_answers.rs]: ../../framework/src/large_answers.rs
[upload_file.rs]: ../../modules/files/application/src/upload_file.rs
[s3.rs]: ../../modules/files/infrastructure/src/s3.rs
[delete_file.rs]: ../../modules/files/application/src/delete_file.rs
[delete_content.rs]: ../../modules/files/application/src/delete_content.rs
[sweep_unused_content.rs]: ../../modules/files/application/src/sweep_unused_content.rs
[features.rs]: ../../framework/src/features.rs
[flags.rs]: ../../modules/features/application/src/flags.rs
[kernel's features.rs]: ../../shared/kernel/src/features.rs
[update_feature.rs]: ../../modules/features/application/src/update_feature.rs
[audit.rs]: ../../shared/kernel/src/audit.rs
[install_built_ins.rs]: ../../modules/access/application/src/install_built_ins.rs
[list_admins.rs]: ../../modules/access/application/src/list_admins.rs
[access postgres.rs]: ../../modules/access/infrastructure/src/postgres.rs
[authorization.rs]: ../../shared/kernel/src/authorization.rs
[identity attempts]: ../../modules/identity/application/src/attempts.rs
[identity counts]: ../../modules/identity/infrastructure/src/attempts.rs
[requeue_overdue.rs]: ../../modules/notifications/application/src/requeue_overdue.rs
[send_email.rs]: ../../modules/notifications/application/src/send_email.rs
[retention.rs]: ../../framework/src/retention.rs
[crypto keys]: ../../shared/platform/src/crypto/keys.rs
[crypto signed]: ../../shared/platform/src/crypto/signed.rs
[crypto renew]: ../../shared/platform/src/crypto/renew.rs
[framework keys]: ../../framework/src/keys.rs
[correct_user.rs]: ../../modules/users/application/src/correct_user.rs
[delete_user.rs]: ../../modules/users/application/src/delete_user.rs
[users postgres.rs]: ../../modules/users/infrastructure/src/postgres.rs
[erase_user_data.rs]: ../../modules/users/application/src/erase_user_data.rs
[identity erase_user.rs]: ../../modules/identity/application/src/erase_user.rs
[identity postgres.rs]: ../../modules/identity/infrastructure/src/postgres.rs
[sign_in.rs]: ../../modules/identity/application/src/sign_in.rs
[credentials.rs]: ../../modules/identity/application/src/credentials.rs
[app_documents.rs]: ../../modules/identity/infrastructure/src/app_documents.rs
[change_password.rs]: ../../modules/identity/application/src/change_password.rs
[refresh_tokens.rs]: ../../modules/identity/application/src/refresh_tokens.rs
[sign_out.rs]: ../../modules/identity/application/src/sign_out.rs
[issue_service_token.rs]: ../../modules/identity/application/src/issue_service_token.rs
[revocations.rs]: ../../modules/identity/application/src/revocations.rs
[list_revoked_tokens.rs]: ../../modules/identity/application/src/list_revoked_tokens.rs
