# Send telemetry to a backend

The server records what it does in one way, and sends it where its settings say ([ADR 0017](../adr/0017-observability.md)):
- **stdout** always gets the log, pretty or JSON (`LOG_FORMAT`). The commands that run once, such as `bento migrate`, log on **stderr** instead: their stdout holds their answer alone.
- **OpenTelemetry** sends traces, metrics and logs over OTLP, the protocol that every observability backend takes: a collector, Grafana, Honeycomb, New Relic, Dynatrace, Datadog and others. It is the default way out, and it is off until an endpoint is set.
- **Sentry** turns errors and panics into issues, once `SENTRY_DSN` is set.

Each can be on without the others, and switching between backends is a matter of settings, not code. Modules know none of this: they log and trace with `tracing`.

## What is recorded

Build dashboards and alerts on the names under [Stable names](../product/observability-plan.md#stable-names): a release changes one only with notice in the [changelog](../../CHANGELOG.md) and, from 1.0.0 on, exports both names first where it can ([ADR 0110](../adr/0110-promise-the-names-of-spans-metrics-and-attributes.md)). Log messages may change in any release.

- **Every request is a span** named after its route, such as `GET /api/v1/orders/{id}`, with the attributes of the [OpenTelemetry HTTP conventions](https://opentelemetry.io/docs/specs/semconv/http/http-spans/): the method, the route, the status code, the path (never the query string) and the request ID. A 5xx marks the span as an error, and so does a GraphQL operation that the server failed, although it answers 200. A request whose caller sends a `traceparent` header continues the caller's trace. A request may be answered while a job that it queued is still on its way to the queue, as one that sends an email is: the span that queued it, the request's or a GraphQL operation's, lasts until the job is queued, which may take a minute while the queue is slow, but its measure, below, does not.
- **Every request is measured**: `http.server.request.duration`, a histogram in seconds, by method, route and status code (`http_server_request_duration_seconds` in Prometheus). Never by path, so that ids in URLs do not make a series each.
- **Every GraphQL operation is a span** inside its request's, named after its type, `query` or `mutation`, with the name that the client gave it in `graphql.operation.name`. A batch of three has three. Its duration goes into `api.graphql.operation.duration`, a histogram in seconds, by type. A failed operation answers 200, so the request's metric counts it as a success: here, `error.type` says why it failed, on both. It is the error's `reason`, such as `users.email_taken`, or `_OTHER` where GraphQL itself refused the operation; for a mutation that ran, and whose answer is left out, it is the `cause` of that. Of several errors, the server's own counts, or else the first. With `internal`, the server failed it, with `request.at_capacity`, had no room for its answer, or with `request.server_busy`, gave up on a database that was too busy, and the span is an error. What is left out of a batch only once its answers are to be sent is on neither: a warning in the log tells of it ([ADR 0154](../adr/0154-limit-what-large-answers-take.md)). A request that is refused before any of it runs, as one with mutations is that finds no room for their answers, has only the span and the measure of a request, with its status. Neither holds the query or its variables, in which callers send passwords ([ADR 0111](../adr/0111-give-each-graphql-operation-a-span-and-a-duration.md)).
- **Each log event** goes to stdout, and to OpenTelemetry as a log record. Inside a request, it carries the ID of the request's trace and that of the span it is in, the request's or a GraphQL operation's, so a backend can show the logs of a trace. On stdout, they carry `request_id`, and `trace_id` while traces are exported.
- **Errors**: an internal error is logged once, at `ERROR`, but for the requests that a limit on requests could not count, which are logged once every 5 seconds at most for each kind of caller, signed in or anonymous ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)), and for those that a database was too busy for, which get a 503 and one `WARN` every 5 seconds at most ([ADR 0248](../adr/0248-answer-503-while-the-database-is-busy.md)). It is logged with its cause as the error value, so that trackers get the cause's type and the errors that caused it, and with the error's `Debug` in `details`, for the logs: its kind, its code and each cause's message, never a cause's own `Debug`, which for a database error quotes the row's values.
- **An email** is sent by a job, `notifications:SendEmail`, so it is measured as every job is, below: `outcome` is `done` for one sent, or found sent already, `retried` for one to try again, `put_off` for one that waits, such as for its turn or while the provider refuses the sender, and `dead` for one given up on, whose reason is in the outbox ([send email](send-email.md#when-sending-fails)). Those that wait are counted in the outbox, below.
- **The limits on attempts** count what they refuse: `identity.attempts.refused`, by `flow` (`sign_in`, `sign_up`, `password_reset`, `reset_link`, `password_change`, `email_verification`, `client_credentials`, `connect_app`), never by address or account. `password_reset` is asking for a link, and `reset_link` trying a new password with one. `connect_app` is looking up which app asks to be [let into an account](let-people-connect-apps.md): letting it in counts as `sign_in`. A rise in one flow is someone guessing passwords or sending emails in bulk, or a limit too low for your users ([ADR 0038](../adr/0038-limit-attempts.md)). They log an `INFO` event too, `too many attempts: refused; …`, with the flow, once every 5 seconds at most for each, so that a flood does not fill the log: it says that there were refusals, never how many, so alert on the counter ([ADR 0137](../adr/0137-log-refused-attempts-once-every-5-seconds-for-each-flow.md)).
- **Denials are counted**: `access.denials`, each request that the policies deny, by `access.action`, such as `orders:CancelOrder`, and `access.caller`, the kind of caller: `anonymous`, `user` or `service_account`. Never by who it was, or about what. It counts those that are answered with a 404 too: of what someone else owns, and of what does not exist, which a caller who may not see it cannot tell apart. So a stale link counts now and then, and so does each client whose access token expired, which makes it anonymous until it refreshes. A rise for users or service accounts is someone who tries what they may not, or a role that lacks a permission ([ADR 0133](../adr/0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md)).
- **What somebody else wrote in the database is counted**, where Bento would notice: `crypto.refused`, each encrypted value and each signed row that was read and did not count, by `db.collection.name`, the table, and by `reason`. The log names the row, and says nothing of what it holds. It stays at nothing while all is well. `readable` and `unsigned`, right after a deployment, say that `APP_ENCRYPTION` was changed without [its steps](encrypt-sensitive-data.md#2-bring-a-database-that-was-used-without-encryption). Otherwise, and for `changed`, `missing_row` and `retired_key`, something other than the server put a value there, or changed or deleted one. `unknown_key` says that the module's table `data_keys` was lost, or restored from another backup than the rows, and `locked_key` that this process lacks the root key that locked the version.
- **A refresh token used twice, and a refused sign-in, are logged** at `WARN`, where this server keeps the accounts, with the `flow` and the `reason`, and never whose they are. So are an app's code that is used twice, and a wrong password as someone lets an app in, which has the flow `connect_app`. The first ends its session, and is logged once for each, or at each try while the database fails: someone may have copied the token, though a client that refreshes twice at once, that signs out while it refreshes, or that lost the answer to a refresh, causes it too. The second is logged once every 5 seconds at most for each reason in each flow, so that guessing does not fill the log with it: the requests' and the GraphQL operations' metrics say how many there were, by status and by `identity.invalid_credentials`. A signed-in user who gives a wrong current password as they change it is logged as a refused sign-in is, and counted by `identity.wrong_password`. Where an identity provider keeps the accounts, so is a token without the claim that [lets people in](use-an-identity-provider.md#let-in-only-some-of-the-providers-people), if a setting names one: with the claim's name and the `reason`, and never what it holds.
- **Feature checks are counted**: `features.checks`, each time a use case or a job asks whether a feature is on, by `feature_flag.key`, the feature's name, and `feature_flag.result.variant`, `on` or `off`, and never by caller. It shows how often a feature is asked for, and how often it is on, before you remove its flag ([feature flags](../architecture.md#feature-flags)). `off` also counts the checks of a feature that no module declares, and of one whose rollout could not be read, each of which a `WARN` says. Whether a feature is on for everyone, its rollout says, not the count, which leaves out a client that lists what is on for it (`GET /api/v1/features/enabled`), and a check cut short, by its request's or its job's timeout or by a caller that leaves.
- **Every try of a background job is a span**, `job <kind>` (`job files:DeleteContent`), of kind consumer, with `job.id`, `job.kind`, `job.attempt` and `job.outcome`. It starts a trace of its own, linked to the trace of the request that queued the job, so that hours of retries do not stretch that request's trace. Its duration goes into `jobs.try.duration`, a histogram in seconds, by `job.kind` and `outcome` (`done`, `retried`, `dead`, or `put_off` for a job that could not run yet, which is no failure and counts no try). A job that dies is logged at `ERROR`, and reaches Sentry: as `job <kind>` when a try killed it.
- **Requests to webhooks are counted**: `jobs.webhook.requests`, each one to a [webhook](take-webhooks-from-other-systems.md) that a module declares, by `webhook.name`, such as `orders:ParcelNews`, and `webhook.outcome`: `accepted`, `repeated` or `ignored` for one that got in, `unavailable` while the webhook is off or has no secret, `refused` where nothing shows that the sender sent it, and [four more](../product/observability-plan.md#stable-names). A rise of `refused` is a secret that was changed on one side alone, or somebody guessing. Why each is refused, the log says, at `WARN`, once every 5 seconds at most for each webhook and reason, and never what was sent ([ADR 0227](../adr/0227-take-webhooks-from-other-systems.md)).
- **What waits is counted** each time the metrics go out, by five gauges without attributes: `jobs.due.count`, how many jobs are due and wait for a worker; `jobs.due.longest_wait`, for how long, in seconds, the one due the longest has waited; `jobs.dead.count`, how many dead jobs are kept; `notifications.pending.count`, how many emails are neither sent nor given up on; and `notifications.pending.longest_wait`, for how long, in seconds, the one of them that was queued first has waited. Every process that runs or queues jobs, `serve` and `work` alike, says the number of the whole queue or outbox, so a backlog shows while no worker runs: take the greatest, never the sum, such as `max(jobs_due_longest_wait_seconds)` in Prometheus. A job that waits for its time, such as one to be tried again, is not due, nor is that of an email that waits for its turn: watch the outbox's gauges for email. Postgres stops counting at 100,000. A gauge is left out of an export while what it counts does not answer, and a `WARN` says why. Neither SQS nor RabbitMQ says for how long a job has waited, so with them `jobs.due.longest_wait` is missing, and `jobs.due.count` means a little less: [SQS](run-work-in-the-background.md#sqs), [RabbitMQ](run-work-in-the-background.md#rabbitmq) ([ADR 0112](../adr/0112-measure-the-backlogs-of-jobs-and-of-email.md)).
- **What runs [on a schedule](run-work-in-the-background.md#run-a-job-on-a-schedule) is counted**, where a module that is on has any. `jobs.schedule.runs` counts the times that came, by `job.kind` and by `outcome`: `queued`, or `left_out` while the job of an earlier time still waited or ran. `jobs.schedule.since_last_run` is how long ago, in seconds, each kind last had a job queued, as every process that runs or queues jobs reads it: for a kind that runs once a day, a greatest value over some 90,000, 25 hours, says that a day went by without one. There is none of a schedule that is off, nor of one that has had no job since it was turned on.
- **The database pools are counted** as the metrics go out, too: `db.client.connection.count`, how many connections each pool of the process has, by `db.client.connection.state`, `used` or `idle`, and `db.client.connection.limit`, the most that it may have. `db.client.connection.pool.name` is the variable that names the pool's URL, such as `DATABASE_URL`, and never the URL: the central variable where several name one URL, or else the first of them by the alphabet. Here the sum over the processes is what counts: it is what the deployment has open, to compare with [what Postgres takes](run-the-image.md#4-count-the-databases-connections). Where a pool's `used` stays at its limit, requests wait for a connection, and fail after 5 seconds ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)). In Prometheus, `db_client_connection_count{db_client_connection_state="used"} / ignoring(db_client_connection_state) db_client_connection_limit` is the share of each pool in use. A pool that is full only between two exports, a minute apart by default, does not show ([ADR 0113](../adr/0113-size-each-database-pool-and-run-behind-a-pooler.md)).
- **The service** is named in every export: `service.name` (`bento`, or `OTEL_SERVICE_NAME`) and `service.version` (the binary's version), with anything in `OTEL_RESOURCE_ATTRIBUTES`, which wins over the binary's own.
- **The process** is `service.instance.id`: a random UUID that each one makes as it starts, so that the metrics of two instances stay apart. In Prometheus it is the label `instance`, and each start begins new series: for the whole service, sum over it, or, of the gauges of what waits, take the greatest. Loki makes it a label too, so each start also begins new streams, unless you [leave it out of the labels](https://grafana.com/docs/loki/latest/get-started/labels/modify-default-labels/), as Loki now recommends. For names that you recognise, set `service.instance.id` in `OTEL_RESOURCE_ATTRIBUTES`, a different one for each process, such as the pod's name where each release makes new pods. In Kubernetes, `$(POD_NAME)` is filled in only if `POD_NAME` comes [before it](https://kubernetes.io/docs/tasks/inject-data-application/define-interdependent-environment-variables/) in the container's `env`: otherwise every pod exports that text.
- **The commit** the binary was built from is `vcs.ref.head.revision`, OpenTelemetry's [convention](https://opentelemetry.io/docs/specs/semconv/registry/attributes/vcs/) for it, when the build named it, as the image's does: [below](#name-the-commit). At start, the log's `starting` line names the version and the commit.

Exporting adds no work to requests: batches leave from background threads. A backend that does not answer gets the export again, up to 3 times. Then the batch is dropped, and a warning and an error go to stdout. On shutdown, the server sends what is still pending, giving each signal up to 5 seconds.

## Settings

OpenTelemetry's settings are [its standard variables](https://opentelemetry.io/docs/languages/sdk-configuration/otlp-exporter/), which the SDK reads. The server checks at startup the ones that the SDK would ignore or misread without a word. When one cannot work, the server does not start, and says which variable is wrong and why. Header values may hold a key, so the message never shows them.

| Variable | Default | |
| --- | --- | --- |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | unset: nothing is exported | Where to send: the base URL, to which the SDK adds `/v1/traces`, `/v1/metrics` and `/v1/logs`. Setting it turns on every signal |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT`, `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT` | unset | One signal's full URL, used as it is, path included. Setting one turns that signal on |
| `OTEL_EXPORTER_OTLP_HEADERS` | none | Headers for every export, usually the backend's key: `name=value` pairs separated by commas. Write a space in a value as `%20` |
| `OTEL_EXPORTER_OTLP_TRACES_HEADERS`, `OTEL_EXPORTER_OTLP_METRICS_HEADERS`, `OTEL_EXPORTER_OTLP_LOGS_HEADERS` | unset | One signal's headers. They **replace** the shared ones for that signal, so repeat the key |
| `OTEL_TRACES_EXPORTER`, `OTEL_METRICS_EXPORTER`, `OTEL_LOGS_EXPORTER` | `otlp` once an endpoint is set | `none` turns a signal off; `otlp` turns it on, to `http://localhost:4318` if no endpoint is set |
| `OTEL_SDK_DISABLED` | `false` | `true` turns off every signal |
| `OTEL_SERVICE_NAME` | `bento` | The service, as backends show it |
| `OTEL_RESOURCE_ATTRIBUTES` | none | More about the service, such as `deployment.environment.name=production,service.namespace=shop`, or a `service.instance.id` of your own for [the process](#what-is-recorded) |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/protobuf` | The only protocol built in: [below](#limits) |
| `OTEL_EXPORTER_OTLP_COMPRESSION` | none | `gzip`, or `none` |
| `OTEL_EXPORTER_OTLP_TIMEOUT` | `10000` | How long an export may take, in milliseconds |
| `OTEL_EXPORTER_OTLP_TRACES_PROTOCOL`, `OTEL_EXPORTER_OTLP_METRICS_PROTOCOL`, `OTEL_EXPORTER_OTLP_LOGS_PROTOCOL` | unset | One signal's protocol, checked as the shared one is |
| `OTEL_EXPORTER_OTLP_TRACES_COMPRESSION`, `OTEL_EXPORTER_OTLP_METRICS_COMPRESSION`, `OTEL_EXPORTER_OTLP_LOGS_COMPRESSION` | unset | One signal's compression, in place of the shared one |
| `OTEL_EXPORTER_OTLP_TRACES_TIMEOUT`, `OTEL_EXPORTER_OTLP_METRICS_TIMEOUT`, `OTEL_EXPORTER_OTLP_LOGS_TIMEOUT` | unset | One signal's timeout, in place of the shared one |
| `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE` | `cumulative` | `delta` for the backends that want it: New Relic, Dynatrace, Datadog. Or `lowmemory` |
| `OTEL_TRACES_SAMPLER`, `OTEL_TRACES_SAMPLER_ARG` | `parentbased_always_on` | Which traces to keep: `parentbased_traceidratio` with `0.1` keeps a tenth of new traces, and follows callers' decisions |
| `OTEL_PROPAGATORS` | `tracecontext,baggage` | The headers that carry a caller's trace into a request; `none` to ignore them. A part of a `baggage` header that cannot be read is left out, and the log does not say so. A job keeps the trace of the request that queued it whatever this says, and never its `baggage` ([ADR 0124](../adr/0124-keep-a-jobs-trace-without-its-callers-baggage.md)) |
| `OTEL_METRIC_EXPORT_INTERVAL` | `60000` | How often metrics are sent, in milliseconds |
| `OTEL_BSP_SCHEDULE_DELAY`, `OTEL_BLRP_SCHEDULE_DELAY` | `5000`, `1000` | How long spans and log records wait to be sent in a batch, in milliseconds |
| `SENTRY_DSN` | unset: Sentry is off | The Sentry project to report to. Keep it in your secret store, as it lets anyone send events to the project; it never reaches the logs. It must be `https://`, unless Sentry runs on this machine |
| `SENTRY_ENVIRONMENT` | `production` (`development` in debug builds) | Such as `production` or `staging` |
| `SENTRY_RELEASE` | `bento@<version>`, and `bento@<version>+<commit>` when the build named its commit | The release that issues are attributed to |
| `RUST_LOG` | `info,sqlx::postgres::notice=warn` | What is logged, and so what stdout, OpenTelemetry and Sentry get. The AWS SDK's crates log nothing past `DEBUG`, whatever it says: at `TRACE` they would log each request whole, and through SES a request holds an email and its link ([ADR 0050](../adr/0050-hold-the-aws-sdk-at-debug.md)). Nor is a caller's `baggage` header that cannot be read logged: OpenTelemetry's SDK would log it whole, up to 64 times |

## Name the commit

Two builds of one version are told apart by their commit. The binary reads it from `GIT_COMMIT` when it is compiled, not when it runs:

```sh
docker build --build-arg GIT_COMMIT=$(git rev-parse HEAD) -t bento .   # as CI and the release workflow do
GIT_COMMIT=$(git rev-parse HEAD) cargo build --release -p server         # without Docker
```

Then every export carries `vcs.ref.head.revision` with the commit, Sentry's release is `bento@<version>+<commit>`, and the log's `starting` line has `version` and `commit`. Without it, as with `cargo run`, the binary names no commit (`commit` is `unknown` in that line), and the release stays `bento@<version>`. `service.version` stays the version either way, so that backends keep a release's builds together. Datadog reads the commit from `vcs.ref.head.revision`; add `vcs.repository.url.full=<repository URL>` to `OTEL_RESOURCE_ATTRIBUTES` if your backend links commits to code.

## Try it on your machine

Grafana's [otel-lgtm](https://github.com/grafana/docker-otel-lgtm) image runs a collector, a store for each signal and Grafana, in one container. It is about 1 GB to download, so `docker-compose.yml` starts it only when asked:

```sh
docker compose --profile observability up -d     # OTLP on localhost:4318, Grafana on http://localhost:3001
echo 'OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318' >> .env
cargo run -p server
```

Then send a few requests, and open Grafana's **Explore** at <http://localhost:3001/explore>:
- **Tempo** has the traces: search for the service `bento`.
- **Prometheus** has the metrics: `http_server_request_duration_seconds_count`.
- **Loki** has the logs: `{service_name="bento"}`. A log line's trace ID leads to its trace.

Metrics arrive once a minute: set `OTEL_METRIC_EXPORT_INTERVAL=5000` to see them sooner. The container keeps nothing once it stops.

## Backends

Each block below is complete: set it, restart, and look for the server's first log line, `exporting telemetry over OTLP`. The keys are secrets: keep them in your secret store, not in `.env.example`.

### Through a collector

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=http://otel-collector:4318
```

The [OpenTelemetry Collector](https://opentelemetry.io/docs/collector/) receives OTLP and sends it on, to one backend or to several at once. Its exporters reach backends that do not take OTLP, and protocols the server does not speak: gRPC, Prometheus remote write, Kafka. It is also where to do what the server leaves out: sampling whole traces after the fact, removing attributes, client certificates and private certificate authorities.

With a collector next to the server, as a sidecar or one per node, changing backends is a change to the collector's configuration, and the server's settings never change. Grafana Alloy, the Datadog Agent and Dynatrace's ActiveGate receive OTLP the same way.

### Grafana Cloud

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=https://otlp-gateway-prod-eu-west-2.grafana.net/otlp
OTEL_EXPORTER_OTLP_HEADERS=Authorization=Basic%20<base64 of instanceID:token>
OTEL_SERVICE_NAME=shop-api
OTEL_RESOURCE_ATTRIBUTES=deployment.environment.name=production
```

Copy the endpoint and the instance ID from the **OpenTelemetry** card of your stack: the host differs between regions. The token is an access policy token with the `metrics:write`, `logs:write` and `traces:write` scopes. Encode both on one line, with `printf '%s' '<instance ID>:<token>' | openssl base64 -A`: a line break in the header stops the server. Metrics stay cumulative. See [Send data using OpenTelemetry Protocol](https://grafana.com/docs/grafana-cloud/send-data/otlp/send-data-otlp/).

### Honeycomb

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=https://api.honeycomb.io       # EU: https://api.eu1.honeycomb.io
OTEL_EXPORTER_OTLP_HEADERS=x-honeycomb-team=<ingest API key>
OTEL_SERVICE_NAME=shop-api
```

The service name is the dataset that traces and logs go to, and metrics need nothing more. A Honeycomb Classic environment is different: the service name does not choose a dataset, and traces need the `x-honeycomb-dataset` header. Put it in the shared headers, `OTEL_EXPORTER_OTLP_HEADERS=x-honeycomb-team=<key>,x-honeycomb-dataset=shop-api`, and give metrics a dataset of their own with `OTEL_EXPORTER_OTLP_METRICS_HEADERS=x-honeycomb-team=<key>,x-honeycomb-dataset=shop-api-metrics`. See [Send data with OpenTelemetry](https://docs.honeycomb.io/send-data/opentelemetry/).

### New Relic

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=https://otlp.nr-data.net       # EU: https://otlp.eu01.nr-data.net
OTEL_EXPORTER_OTLP_HEADERS=api-key=<ingest license key>
OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE=delta
OTEL_EXPORTER_OTLP_COMPRESSION=gzip
OTEL_SERVICE_NAME=shop-api
```

New Relic recommends delta metrics, and refuses requests over 1 MB, so compress them. See [New Relic's OTLP endpoint](https://docs.newrelic.com/docs/opentelemetry/best-practices/opentelemetry-otlp/), which also lists the endpoints for FedRAMP.

### Dynatrace

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=https://<environment ID>.live.dynatrace.com/api/v2/otlp
OTEL_EXPORTER_OTLP_HEADERS=Authorization=Api-Token%20<access token>
OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE=delta
OTEL_SERVICE_NAME=shop-api
```

- **The token** needs the scopes `openTelemetryTrace.ingest`, `metrics.ingest` and `logs.ingest`. A platform token works too, as `Authorization=Bearer%20<token>`.
- **Metrics must be delta**: Dynatrace drops cumulative counters and histograms.
- **The request-duration histogram** keeps its buckets only once **Advanced OTLP metric dimensions** is turned on. Without it, Dynatrace keeps a counter.
- **Through an ActiveGate**, the endpoint is `https://<ActiveGate host>:9999/e/<environment ID>/api/v2/otlp`. Its certificate is self-signed unless you replace it: see [Limits](#limits).

See [Ingest OpenTelemetry data with the OTLP API](https://docs.dynatrace.com/docs/ingest-from/opentelemetry/otlp-api) and [how metrics are ingested](https://docs.dynatrace.com/docs/ingest-from/opentelemetry/otlp-api/about-metrics-ingest).

### Datadog

Through the Datadog Agent, which receives OTLP once it is told to. Give the Agent, not the server, `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`, and for logs `DD_LOGS_ENABLED=true` and `DD_OTLP_CONFIG_LOGS_ENABLED=true`. Then the server sends to it:

```sh
# On Kubernetes, the node's IP in place of localhost.
OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318
OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE=delta
OTEL_SERVICE_NAME=shop-api
OTEL_RESOURCE_ATTRIBUTES=deployment.environment.name=production
```

Or without an Agent, straight to Datadog's OTLP intake on your site, here US1:

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=https://otlp.datadoghq.com     # EU: https://otlp.datadoghq.eu
OTEL_EXPORTER_OTLP_HEADERS=dd-api-key=<API key>
OTEL_EXPORTER_OTLP_TRACES_HEADERS=dd-api-key=<API key>,compute_stats=true
OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE=delta
OTEL_SERVICE_NAME=shop-api
OTEL_RESOURCE_ATTRIBUTES=deployment.environment.name=production
```

`compute_stats=true` has Datadog compute the trace metrics (requests, errors, latency), which it does not for traces sent straight to the intake. Datadog's unified service tags come from the resource: `service.name` is `service`, `deployment.environment.name` is `env`, and `service.version` is `version`. See [OTLP ingestion by the Datadog Agent](https://docs.datadoghq.com/opentelemetry/setup/otlp_ingest_in_the_agent/) and [Datadog's OTLP intake](https://docs.datadoghq.com/opentelemetry/setup/otlp_ingest/).

### Sentry

```sh
SENTRY_DSN=https://<public key>@o<org ID>.ingest.sentry.io/<project ID>
SENTRY_ENVIRONMENT=production
```

- **An event logged at `ERROR` becomes an issue.** Its error becomes the issue's exception, with the errors that caused it.
- **The `INFO` and `WARN` events before it** become its breadcrumbs, within its request when it has one.
- **A panic becomes an issue**, too.
- **An issue in a request** is named after its route, such as `POST /api/v1/files`, and tagged with its `request_id`. It carries the request's trace ID, which is the trace in your OpenTelemetry backend.
- **Nothing personal is attached**: no headers, no IP addresses, no user. Keep Sentry's server-side data scrubbing on as well, as it is by default.

Sentry also takes OTLP traces and logs, though not metrics. To send it those as well, add:

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=https://o<org ID>.ingest.sentry.io/api/<project ID>/integration/otlp
OTEL_EXPORTER_OTLP_HEADERS=x-sentry-auth=sentry%20sentry_key=<public key>
OTEL_METRICS_EXPORTER=none
```

The project's **Client Keys (DSN)** settings show the endpoint and the key. See [Sentry's OTLP support](https://docs.sentry.io/concepts/otlp/).

Sentry's SDK also reads `HTTP_PROXY` and `HTTPS_PROXY`, and `SSL_VERIFY`. `SSL_VERIFY=false` turns off its certificate checks: never set it outside development.

### Others

Any backend that takes OTLP over HTTP works the same way: its endpoint in `OTEL_EXPORTER_OTLP_ENDPOINT`, its key in `OTEL_EXPORTER_OTLP_HEADERS`. Examples are Elastic, Splunk Observability Cloud, SigNoz, Uptrace and Axiom, Jaeger for traces, and Prometheus for metrics (`OTEL_EXPORTER_OTLP_METRICS_ENDPOINT=http://prometheus:9090/api/v1/otlp/v1/metrics`, with its OTLP receiver turned on). Their docs give the endpoint and the header.

## Limits

- **OTLP over HTTP with protobuf only.** gRPC (`grpc`) and JSON (`http/json`) are not built in, and the server refuses to start with them. Every backend above takes protobuf over HTTP, and a collector takes it and sends on whatever you need.
- **Compression** is `gzip` or `none`. `zstd` is not built in.
- **Certificates.** The exporters trust the system's certificate authorities, as the server's other HTTPS clients do. To trust a private one, such as an ActiveGate's, point `SSL_CERT_FILE` at a PEM file that holds it and the public ones, for every HTTPS client of the server, on Linux; or put a collector in between. Client certificates (`OTEL_EXPORTER_OTLP_CLIENT_CERTIFICATE`) are not read.
- **Attribute limits.** The SDK reads `OTEL_SPAN_ATTRIBUTE_COUNT_LIMIT`, `OTEL_SPAN_EVENT_COUNT_LIMIT` and `OTEL_SPAN_LINK_COUNT_LIMIT`, but not `OTEL_ATTRIBUTE_COUNT_LIMIT` or `OTEL_ATTRIBUTE_VALUE_LENGTH_LIMIT`.
- **Not included**: profiles, and Sentry's own tracing. Traces go to Sentry over OTLP, as above.

## Record your own

**Events and spans**, anywhere, inner layers included, with `tracing`:

```rust
#[tracing::instrument(name = "orders.charge", skip_all, fields(order.id = %id))]
async fn charge(&self, id: OrderId, amount: Money) -> Result<Receipt, AppError> {
    tracing::info!(amount_cents = amount.cents(), "charging the card");
    // …
}
```

- **The span** becomes a child of the one that it runs in, the request's or a GraphQL operation's, and the event a log record in the same trace.
- **Name spans** after what they do, never after an id: ids go in fields.
- **Use the [semantic conventions](https://opentelemetry.io/docs/specs/semconv/)'** names for attributes that have one.
- **Give a field a whole number as an `i64`**, such as `job.attempt = i64::from(attempt)`: `tracing-opentelemetry` exports an unsigned one, such as a `u32` or a `usize`, as text.
- **Never record a secret or personal data**: whatever is logged goes to every backend.
- **Don't log errors that you return**: `shared/web` logs internal errors once, at the edge.
- **Work outside a request**, such as a worker's, logs its errors at `ERROR`, with `std::error::Error` in scope: `tracing::error!(error = err.source().unwrap_or(&err), details = ?err, "…")`.
  - **`error` is an internal error's cause**, as at the edge. Sentry names an issue after the outermost error of the chain it is given, and an internal `AppError` says only "internal error", so every issue would have that name. An error without a cause is its own value.
  - **`details` keeps the whole error in the logs**, code and causes included: its kind, code and message, and each cause's message. JSON logs and OpenTelemetry keep only an error value's message.
  - **Log the `AppError`, `?err`, never `?` of its cause, nor of a database error that you have not made an `AppError` of yet.** An `AppError`'s `Debug` prints each cause's message, never the cause's own `Debug`, which may hold what no log may: sqlx's prints Postgres's detail, which quotes the row that broke a unique, check or not-null constraint, such as `Key (email)=(ada@example.com) already exists.` A message that quotes an input, such as Postgres's `invalid input syntax for type uuid: "…"`, is still logged as it is ([KI-18](../product/known-issues.md)).

**Metrics** come from OpenTelemetry's API, which inner layers may not use (the architecture test says so). Count where the I/O is: in an adapter, or in the module's file in `server/src/`, from what a use case returns, as `framework/src/jobs.rs` times each try of a job by its outcome.

```rust
use opentelemetry::{KeyValue, global};

let placed = global::meter(env!("CARGO_PKG_NAME"))
    .u64_counter("orders.placed")
    .with_unit("{order}")
    .build();
placed.add(1, &[KeyValue::new("order.channel", "web")]);
```

Give a metric attributes of few values, such as an outcome, a route or a status, and never an id or a path: each value makes a series.

**A new name is a promise.** Give each span, metric and attribute that the server exports, a module's too, a row under [Stable names](../product/observability-plan.md#stable-names), and have `do_what_is_recorded()`, in `server/tests/telemetry_names.rs`, do what records it: that test compares what comes out with the list, and fails while they differ.

## When nothing arrives

- **The first lines of the log** say what is on: `exporting telemetry over OTLP` with each signal, and `reporting errors to Sentry`. If neither is there, no endpoint or DSN is set.
- **The exporters' own errors** go to stdout and nowhere else, from targets such as `opentelemetry_sdk` and `opentelemetry_otlp`. A `401` or `403` is the key or its scopes. A `404` is a per-signal endpoint without its `/v1/<signal>` path, or the shared one with it.
- **Metrics but not traces or logs**, or the reverse: per-signal headers replace the shared ones, so each needs the key.
- **No metrics in Dynatrace or Datadog**: set `delta`.
- **Each request is a trace of its own**, although the caller sends one: check `OTEL_PROPAGATORS`, and that every proxy in between forwards `traceparent`.
- **No Sentry issue**: only `ERROR` events and panics become issues, and `RUST_LOG` must let them through. A database that is busy, or gone, makes none for its requests: alert on the 503s, or on readiness.
- **`MAIL_TRANSPORT=log`** sends no email, and writes each one's recipient and subject to stdout, never its body. Use it in development only. `work`, and `serve` while it runs the workers, say so once as they start, with a WARN that is exported like any other: `no email is sent (MAIL_TRANSPORT=log)`. To follow the links, keep `MAIL_TRANSPORT=smtp`, as `.env.example` sets it, and read them in Mailpit, which `docker compose up -d` starts ([send email](send-email.md)). Those events are never exported, since they hold an address: their target ends in `::local_only` (`platform::telemetry::LOCAL_ONLY`), which keeps any event from OpenTelemetry and Sentry. Use it for any event of your own that holds a secret.
- **Keys never cross the network in clear.** The server refuses to start when a signal whose requests carry headers, or a user name in the URL, goes to an `http://` endpoint other than this machine, and when `SENTRY_DSN` is `http://` other than to this machine. A collector that takes no key, such as a sidecar, may use plain HTTP.
- **Redirects are not followed.** A collector or Sentry that answers with a redirect gets an error, not the request again: the ingest key would go with it.
