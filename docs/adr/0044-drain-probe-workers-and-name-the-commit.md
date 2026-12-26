# 0044. Drain before stopping, probe the workers on a port of their own, and name the build's commit

- Status: accepted
- Date: 2026-12-06
- Amended by [0103](0103-send-email-through-jobs.md): jobs send the email, so the notification worker is gone, with its heartbeat and its stop, and liveness fails too when the sweeper's search for overdue emails has ended or has not gone round in 10 minutes
- Amended by [0147](0147-close-a-connection-whose-client-takes-nothing.md): a stop waits for the requests in flight, but gives their clients `APP_REQUEST_TIMEOUT_SECS` and 5 seconds at most to take the answers, and starts no request that comes meanwhile

## Context

The [PRD](../product/prd.md#open-questions-and-decision) asked how a deployment should stop and roll out. On 2026-12-06 the Maintainer decided to settle three of its parts before 0.1.0. The fourth, rules for running two versions at once ([KI-14](../product/known-issues.md)), is decided apart.

**Stopping.** On SIGTERM, `bento serve` stopped accepting connections at once, then finished the requests in flight. Nothing told a load balancer first, so it could go on sending requests to an instance that refused them:
- Kubernetes takes the pod out of its Service and sends SIGTERM at the same moment, and kube-proxy, ingress controllers and cloud load balancers learn of it a few seconds later;
- a load balancer that checks the instance itself, such as an AWS target group or HAProxy, learns only after its health checks fail.

The options:
- **A `preStop` hook** that sleeps. The image has no shell, so it would need Kubernetes' own `sleep` action (Kubernetes 1.30 or later), and other platforms have no equivalent.
- **A delay in the binary**, which every platform gets: while it lasts, readiness answers 503 and every request is still served.

**`bento work`** served no HTTP, so an orchestrator could not tell a worker whose loops had stopped, or that could not reach its queue, from one at work. The options:
- **An exec probe**, a `bento` subcommand. It runs in another process, so it cannot see the worker's loops unless the worker writes them down somewhere it can read: a file, which a read-only container needs a volume for, or a listener, which is the next option anyway. Each probe would also start a second copy of the binary.
- **A file whose age is the heartbeat.** As above, it needs a writable volume, and Kubernetes can read it only through an exec probe.
- **An HTTP listener of its own**, serving only the two probes, on a port that no Service exposes. Kubernetes, Nomad and load balancers probe it as they probe `bento serve`.

**The version.** Telemetry's `service.version`, and Sentry's release, were the crate's version, so two builds of one version could not be told apart. A project could set `SENTRY_RELEASE` and `OTEL_RESOURCE_ATTRIBUTES` by hand, but nothing set them from the build. OpenTelemetry's semantic conventions name the revision that code was built from `vcs.ref.head.revision` (the VCS attributes, release candidates as of 2026-12-06), which Datadog, for one, reads from the resource. Sentry writes a build of a version as `<package>@<version>+<build>`. The image is built without the repository's `.git` (`.dockerignore`), so a build script could not ask Git.

## Decision

- **`bento serve` drains before it stops.** On SIGTERM or Ctrl-C:
  1. the workers beside it are told to stop, and end what they have in hand meanwhile: the job worker claims nothing more and ends its tries; the notification worker sends the email in hand and gives the rest of its batch back to the outbox, due at once, within 5 seconds, rather than finish a batch that may take up to its 5-minute lease. What it has not given back by then waits for its lease. The use case takes the timer from its caller, since the application layer has none, and the outbox's port takes no deadline. `bento work`'s workers stop the same way;
  2. `/health/ready` answers 503 (`{"status": "stopping"}`), and every other route answers as before, for `APP_SHUTDOWN_DELAY_SECS`;
  3. the server stops accepting connections, finishes the requests in flight, and exits as before.

  The delay is 0 by default, today's behaviour, so that `cargo run` and the tests stop at once. The image sets 5 seconds: long enough for Kubernetes' endpoints to reach kube-proxy and most ingress controllers, and short enough to add little to stopping, which with the request timeout already outlasts Kubernetes' default grace period of 30 seconds (see Consequences). A load balancer that checks the instance itself needs at least its check interval times its unhealthy threshold.
- **`bento work` answers the probes on `APP_HEALTH_PORT`**, on `APP_HOST`, when that is set, and on nothing otherwise. The port serves `/health/live` and `/health/ready` alone: no API, no GraphQL.
  - **Liveness** fails when the loop of the job worker or the notification worker has ended, a panic included, or has not gone round for longer than it may: a minute for the job worker, which goes round every second; its 5-minute batch lease, a poll and a minute for the notification worker. Each of the two beats a `server::Heartbeat`. On SQS and RabbitMQ a claim takes no more jobs after 45 seconds, retries included, so that a slow queue does not stall the job worker: the claim returns the jobs it took, or fails, and readiness with it. The retention sweeper ([ADR 0039](0039-delete-rows-past-their-retention-period.md)), which goes round once an hour, has none: a sweep that fails is logged and tried again an hour later; one that panics, which takes a bug, is reported like any panic, and ends the sweeps until the instance restarts, rather than restart the jobs and the email with it.
  - **Readiness** fails when a database does not answer within 5 seconds, until the job worker's first claim reaches the queue, and whenever its last claim failed. Following the claims covers SQS and RabbitMQ without a new method on the `JobQueue` port, and a claim is tried every second while the worker has room. The 5 seconds keep a database cut off mid-query from holding a probe, and with it `bento work`'s stop, which waits for the probes in flight.
  - **While stopping**, readiness answers 503, and liveness only says that the process is up, since the loops end as they should.
  - `bento serve`'s probes are unchanged, apart from the drain: workers that run beside the API do not take it out of service when they stall. Run them with `bento work` to have them probed.
- **The build names its commit.** The binary reads `GIT_COMMIT` when it is compiled (`option_env!`). When it is set:
  - telemetry's resource carries `vcs.ref.head.revision`;
  - Sentry's release is `bento@<version>+<commit>`, unless `SENTRY_RELEASE` names another;
  - the binary logs `starting` with its version and commit.

  `service.version` stays the crate's version, so that backends still group a release's builds together. The Dockerfile takes it as a build argument, and CI and the release workflow pass the commit they build. A build without it, such as `cargo run`, names no commit, and works as before. `OTEL_RESOURCE_ATTRIBUTES` still wins over the code's attributes.

## Consequences

- A rollout behind a load balancer no longer refuses the requests sent in its first seconds. Stopping takes the delay longer, so a grace period must cover the delay, then the request timeout, then telemetry's flush, up to 17 seconds: `terminationGracePeriodSeconds` of 55 for `serve` with the defaults, and 80 for `work`, whose longest job may take 60. `serve` runs the workers by default, and then needs as much as `work` for its jobs, unless they run in `work` ([run the image](../guides/run-the-image.md#3-run-it-in-kubernetes)). The notification worker waits for one send at most, 30 seconds from the signal over SMTP, then up to 5 seconds to give the rest of its batch back: 35 seconds, which a grace period must cover too when the delay plus the request timeout is shorter.
- A worker that stalls, or cannot reach its queue, shows in Kubernetes, which restarts it or holds its rollout. A loop that waits longer than its bound for a good reason would be restarted: such a wait, such as a longer batch lease, must move the bound with it.
- The worker's readiness follows its claims: while every slot runs a long job, it does not claim, and its readiness keeps the last answer.
- A platform that probes only by running a command, such as ECS's container health checks or Docker's `HEALTHCHECK`, can probe neither `serve` nor `work`: the image has no shell or HTTP client. A `bento` subcommand that calls the listener would close that gap, for both, later.
- Every project that publishes its image must pass `GIT_COMMIT`, as the workflows do, or its telemetry names no commit.
