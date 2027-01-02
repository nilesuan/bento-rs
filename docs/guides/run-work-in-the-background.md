# Run work in the background

A **job** is work that a module queues and a worker runs later: work that can wait, such as a report, or that must outlast a failure of what it calls, such as a request to another service or a clean-up in another store. The worker tries a job again while it fails, waiting longer each time, and keeps the jobs that die for an admin to retry or delete. Jobs wait in Postgres, SQS or RabbitMQ. The design is in [ADR 0019](../adr/0019-background-jobs.md), what every queue promises in [ADR 0020](../adr/0020-jobs-on-sqs.md), and how RabbitMQ keeps it in [ADR 0021](../adr/0021-jobs-on-rabbitmq.md).

What begins at set times, such as each night, runs [on a schedule](#run-a-job-on-a-schedule).

This walkthrough follows the job that the files module already has, `files:DeleteContent`: deleting a file removes its record at once and queues the removal of its content, which is tried again while the blob store does not answer. A job of your own takes the same four steps.

## 1. Declare the kind of job

`modules/files/domain/src/jobs.rs` (a module's first job also needs `pub mod jobs;` in `domain/src/lib.rs`):

```rust
use kernel::JobKind;

/// Removes the content of a deleted file. ...
pub const DELETE_CONTENT: JobKind = JobKind::new("files:DeleteContent");

/// Every kind of job the module runs, for its manifest.
pub const JOBS: &[JobKind] = &[DELETE_CONTENT];
```

A kind is named `<module>:<Job>`, like an action. It is tried 10 times at most, and each try may take 60 seconds. Change either for a kind that needs it:

```rust
pub const SEND_REPORT: JobKind = JobKind::new("orders:SendReport")
    .with_max_attempts(5)
    .with_timeout(Duration::from_secs(300));
```

Then list the module's `JOBS` in its manifest: for a module of your project's, `.jobs(orders_domain::jobs::JOBS)` in `server/src/orders.rs`. The server refuses to queue a job of a kind that no module declares.

## 2. Write the handler

The handler is in the application layer, `modules/files/application/src/delete_content.rs`, with the payload it reads:

```rust
/// What a `files:DeleteContent` job carries: the key of the content to remove.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ContentToDelete {
    pub key: String,
}

#[async_trait]
impl JobHandler for DeleteContent {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let content: ContentToDelete = job.payload()?;
        let key = BlobKey::parse(&content.key).ok_or_else(|| {
            AppError::validation("job.invalid_payload", format!("{:?} is not the key of a file's content", content.key))
        })?;
        // While the module is off, it first makes sure of the store (ADR 0170).
        self.blobs.delete(&key).await
    }
}
```

Three rules:

- **Be idempotent.** A job runs at least once, and sometimes twice: a worker can stop after the work and before it records that the work was done. Running a job twice must leave things as running it once would. Deleting content that is gone already succeeds, so this handler is. Where that cannot be, say what a second run does, and see that it does no harm: `identity:SendPasswordReset`, which queues its email in another module, sends a second one, with a link of its own ([ADR 0146](../adr/0146-do-the-same-for-every-address-that-asks-for-a-password-reset.md#consequences)). When a job calls a service that takes an idempotency key, pass `job.id()`: it is the same on every try.
- **Let the error say whether to try again.** An `Internal` error, such as a store that does not answer, is tried again later. Any other kind, such as `NotFound` or `Validation`, means the job can never succeed: it dies at once, and an admin sees why. `job.payload()` fails with `job.invalid_payload`, a validation error. One kind of error does neither: it [puts the job off](#put-a-job-off).
- **Act as the system.** A handler that calls a use case passes `Actor::system()`, which every policy allows. The use case that queued the job asked whether its caller may do it, so the handler does that, and no more.

### Put a job off

A handler that cannot do its work yet, though nothing failed, says when to come back: the service it calls asks its callers to wait, or another worker holds what the job needs.

```rust
return Err(AppError::too_many_requests(
    "billing.provider_busy",
    "the payment provider asks to wait",
    Duration::from_secs(60),
));
```

The job is due again then, a second to a day later, and the worker that put it off looks for it as it is. This one did not count as a try: `job.attempt()` is the same the next time. Nothing else bounds how often a job is put off, so decide in the handler when to give up, such as by the age of what it works on, and return another error then. `SendEmail`, in the notifications module, puts its job off until its email is due, when another job is sending it or has just tried it, and when the outbox fails before the send, for as long as the job has waited since it was queued, from 15 seconds to 5 minutes ([ADR 0103](../adr/0103-send-email-through-jobs.md)). It does so too while the email's provider refuses the sender, and gives up if the provider still does once the email is a day old ([ADR 0102](../adr/0102-keep-emails-while-the-provider-refuses-the-sender.md)).

### List the handler

List it in the module's bundle, `FilesUseCases::job_handlers()`:

```rust
pub fn job_handlers(&self) -> Vec<(JobKind, Arc<dyn JobHandler>)> {
    vec![(DELETE_CONTENT, Arc::new(self.delete_content.clone()))]
}
```

Then give it to the framework, on the parts that the module's file returns: `.job_handlers(use_cases.job_handlers())`. The server does not start unless every kind in the catalog has one handler, and every handler a kind. For handlers that hold something scarce while they run, such as a database connection, use `.job_handlers_at_most(at_once, …)` instead, as the framework does for the one that sends emails. At most `at_once` of their jobs then run at a time in each process, and hold as many of the worker's slots. Up to four more for each of those wait in the worker for a turn, without a slot, for a second at most, which `jobs.try.duration` leaves out. Any other is [put off](#put-a-job-off), and those come back one after another, 50 a second for each that may run at once. So a burst runs about as fast as the turns allow, and the other slots run other jobs, however many of these wait ([ADR 0250](../adr/0250-let-a-few-jobs-wait-in-the-worker-for-their-turn.md)).

## 3. Queue jobs from a use case

The use case takes `jobs: Arc<dyn kernel::Jobs>`, `host.jobs` in the module's file, which that passes to the module's `<Module>UseCases::new`. `DeleteFile` queues the job once the record is deleted, with `change`, the record of the deletion when someone other than the file's owner deletes it ([ADR 0054](../adr/0054-record-what-someone-does-to-another-users-data.md)):

```rust
self.files.delete(id, change.as_ref()).await?;
if let Some(change) = change {
    change.trace();
}
if let Err(err) = self.remove_content(&file).await {
    tracing::warn!(key = %file.blob_key(), error = ?err, "could not queue the removal of a deleted file's content; it is left behind");
}
Ok(())
```

```rust
async fn remove_content(&self, file: &File) -> Result<(), AppError> {
    let content = ContentToDelete { key: file.blob_key().to_string() };
    self.jobs.enqueue(NewJob::new(DELETE_CONTENT, &content)?).await?;
    Ok(())
}
```

- **Queue after the change is saved.** The queue is in another module, with no transaction in common, so queue once the change has happened. If queuing fails, the change stands: return the error, or log it when the job is only a clean-up, as `DeleteFile` does. Queuing fails once the queue has not answered for 6 seconds, or for half of `APP_REQUEST_TIMEOUT_SECS` if that is less, so a broker that holds whoever publishes does not hold the request. An error does not prove that the job will not run: it may still get into the queue in the minute after that, and then runs. So do not tell the caller that nothing will happen.
- **Queue the same job whatever the request found, where the difference would tell something.** A request for a password reset may not tell whether the address has an account, by its answer or by how long it takes. So it queues one job for every address, and the job, which nobody waits for, does what only an account takes ([ADR 0146](../adr/0146-do-the-same-for-every-address-that-asks-for-a-password-reset.md)).
- **Do not wait for the queue where the work is safe without it.** `self.jobs.enqueue_without_waiting(job, Box::new(|err| …))` returns at once, and gives the error to the closure, to log, if queuing fails. The job is lost if the process is killed first, so something must find the work that has none, as the sweeper finds each email of the outbox whose job is missing.
- **Put ids in the payload, not records.** The job then reads what is current when it runs. A payload may be 64 KiB at most, whatever the queue: queuing a larger one fails.
- **Never put a secret in a payload.** Payloads are encrypted in every queue, and among the dead jobs ([ADR 0184](../adr/0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md)), but admins read those of the jobs that die.
- **For later**, queue `NewJob::new(KIND, &payload)?.at(when)`. A job never runs before its time, and runs as soon after it as a worker is free.
- **Once at a time**, queue `NewJob::new(KIND, &payload)?.unique_by(key)`: see below.
- **When another system says that something happened**, let a [webhook](take-webhooks-from-other-systems.md) queue the job: it needs no use case.

### A job unique by a key

A sweep, a resync or a report rebuild should not pile up when a button is pressed twice. Give such a job a key (one that runs [on a schedule](#run-a-job-on-a-schedule) has one by itself):

```rust
let job = NewJob::new(REBUILD_REPORT, &report)?.unique_by(report.id.to_string());
let id = self.jobs.enqueue(job).await?;
```

While a job of the same kind with the same key waits, runs, or waits to be tried again, `enqueue` queues nothing and returns that job's id: the caller cannot tell the two apart, and needs not. The key is free again once the job succeeds, fails for good or dies, so the next dispatch queues a new job ([ADR 0086](../adr/0086-let-a-job-be-unique-by-a-key.md)).

- **Build the key from what makes two jobs the same work**, such as the id of the report it rebuilds, and from ids rather than emails. The jobs module never keeps or logs the key, only a code of it that its own encryption key makes. But while `APP_ENCRYPTION` is `both` or `off` it keeps a hash, and a hash of a guessable value can be matched. For one job of a kind at a time, give every job the same key.
- **Keys are per kind**: two kinds may use the same key.
- **A dispatch while the job runs is dropped.** If the job must see a change made while it runs, do not make it unique, or have it check again before it ends.
- **A job queued for later, with `.at(when)`, holds its key while it waits for its time**: until it has run, a dispatch with that key queues nothing, even one for now.
- **Every queue keeps it the same way.** Keys live in the jobs module's database whatever `JOBS_QUEUE` is, and the job carries its key's code with it. On SQS alone, a worker whose lease ran out, or the first of two that SQS handed the job to at once, releases the key when its try ends the job, while the other may still run it.
- **A key expires an hour after its job is next due**: its time, the end of a worker's lease on it, or the time a failed try gives it back for. A key that nothing releases, as when a broker loses the job's message or an instance stops before it releases the key, holds back its dispatches until then. A job that waits more than an hour past its time for a worker loses its key, and a dispatch can then queue a second one. What nobody has taken over a day later is deleted.
- **The id that `enqueue` returns is always that of a job that was queued.** While another dispatch is still queuing the job that holds the key, `enqueue` waits for that. If queuing it fails, `enqueue` queues its own job. If it takes more than 5 seconds, `enqueue` fails, and can be called again.
- **Queuing the job goes on when its request ends**, as when the client goes away or the request runs out of time, and when `enqueue` fails because the queue has not answered in time, for a minute at most, as for any job. Only an instance that stops cuts it short, once it has waited 6 seconds for the jobs it is queuing. If the job was not queued yet, the key holds for a minute, and dispatches with it fail meanwhile. If it just was, the key may expire in a minute while the job waits, and a dispatch can then queue a second one.
- **An admin's retry of a dead job** runs without its key: a job queued since with that key may run beside it.
- **Take this release everywhere first.** A worker of a release from before unique keys runs a unique job without releasing its key, which then holds for an hour after the job was due.

Test it with `FakeJobs`: `enqueued()` holds each `NewJob` it kept, and `unique_key()` says what it is unique by. `FakeJobs` runs no job, so a job unique by a key holds it for good there: another of its kind with that key is not kept, and gets the first one's id.

### Work behind a feature

An admin may turn a [feature](../architecture.md#feature-flags) off after its work was queued, and before a worker takes it. Take alerts that go to Slack, which not every project wants, and which the server sends by itself:

```rust
pub const SLACK: Feature = Feature::new("notifications:Slack", "Send alerts to Slack.")
    .lasting()
    .all_or_nothing();
```

The use case asks before it queues the job, and goes on either way:

```rust
if self.features.may_be_on(&Actor::system(), SLACK).await {
    self.jobs.enqueue(NewJob::new(SEND_TO_SLACK, &alert)?).await?;
}
```

The handler asks before it does anything:

```rust
if !self.features.still_on(&Actor::system(), SLACK).await? {
    return Ok(());
}
```

So an alert that waits when an admin turns Slack off is dropped, with a line in the log, and turning Slack on again does not send it hours late. While the rollout cannot be read, the job is queued, and then tried again, as [the table](../architecture.md#work-that-waits-in-a-queue) says ([ADR 0171](../adr/0171-keep-the-flag-of-an-optional-part.md)). A whole module that does this is in `framework/tests/hooks/flags.rs`, with a test that turns its feature off in between.

- **Ask for the same caller both times.** That is the system only for a feature that is all or nothing: a rollout to some users never includes it. For any other, it is the person whom the work is for: put their id in the payload, and have the handler ask for `Actor::user(id)`.
- **Return an error of `still_on` as it is**, as `?` does. Where a worker has the feature's whole module [off](../architecture.md#work-that-waits-in-a-queue), and another may have it on, that error leaves the job to the other, for up to a day.
- **Leave nothing half done.** If the module has noted that the alert is to be sent, the handler notes that it was not, before it returns.
- **Ask again at each step of long work**, as the sweep of files does at each page: a feature stops only what asks.

## 4. Test it

- **The use case** queues the right job: use `kernel::testing::FakeJobs` and check `enqueued()`, which holds those that nobody waits for too. `FakeJobs::down()` is a queue that does not answer.
- **The handler**, on its own: build a `kernel::Job` with `Job::new(id, KIND, payload, 1, enqueued_at)` and call `handle`. Test what it does with a payload it cannot read, and that running it twice does no harm. Where it asks for a feature, test it with `FakeFeatures::off()` too, where it does nothing and succeeds, and with `FakeFeatures::unreadable()`, where it fails with an `Internal` error.
- **End to end**, in `server/tests/api/`: `app.run_jobs()` runs every job that is due, as the worker does, and returns how many tries ran. `server/tests/api/jobs.rs` deletes a file, then runs the job that removes its content.

## Run a job on a schedule

Some work begins at a time, and not with a request: a summary each morning, or records to fetch again from another system. The module names the kind of job, when it runs, and the feature that turns it on. Bento then queues one job at each of those times, however many instances run, and whichever queue holds the jobs ([ADR 0225](../adr/0225-run-jobs-on-a-schedule.md)). No cron and no other service is needed.

Nothing runs on a schedule until a module of your project's says so, and what it says is off until an admin turns it on. As an example, the orders module could email the shop, each morning, a summary of the orders of the day before.

**Declare the feature** in `modules/orders/domain/src/features.rs`, and add it to `FEATURES`. The system runs the job, and only a rollout to everyone includes the system, so the feature has to be `all_or_nothing()`: a schedule behind any other does not compile.

```rust
/// A summary of each day's orders, for the shop.
pub const DAILY_SUMMARY: Feature = Feature::new(
    "orders:DailySummary",
    "Email the shop a summary of each day's orders.",
)
.lasting()
.all_or_nothing();
```

**Declare the schedule** beside the kind of job, in `modules/orders/domain/src/jobs.rs`:

```rust
use kernel::{JobKind, Schedule, When};

use crate::features::DAILY_SUMMARY;

/// Emails the shop a summary of the orders of the day before.
pub const SEND_DAILY_SUMMARY: JobKind = JobKind::new("orders:SendDailySummary");

/// Every kind of job the module runs, for its manifest.
pub const JOBS: &[JobKind] = &[SEND_DAILY_SUMMARY];

/// What runs on a schedule, for its manifest too.
pub const SCHEDULES: &[Schedule] = &[Schedule::behind(
    DAILY_SUMMARY,
    SEND_DAILY_SUMMARY,
    When::daily_at(6, 30),
)];
```

Then give both to the manifest, in `server/src/orders.rs`: `.jobs(orders_domain::jobs::JOBS).schedules(orders_domain::jobs::SCHEDULES)`.

| When | Runs, in UTC |
| --- | --- |
| `When::every_minutes(15)` | At :00, :15, :30 and :45 of each hour. From 1 minute to 40,320, which are 28 days |
| `When::daily_at(6, 30)` | Each day at 06:30 |
| `When::weekly_on(Weekday::Monday, 6, 30)` | Each Monday at 06:30 |
| `When::monthly_on(1, 6, 30)` | On the first of each month at 06:30. Day 28 is the last that every month has |

- **A time that does not exist does not compile**, such as `daily_at(25, 0)`.
- **A kind has one schedule.** For two, declare two kinds: one handler can run both.
- **`Schedule::always(KIND, when)` has no feature.** It runs wherever the module is on, for what the module cannot do without.

**Write the handler** as [any other](#2-write-the-handler). The job's payload is the time that it is for:

```rust
#[async_trait]
impl JobHandler for SendDailySummary {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let ScheduledRun { time } = job.payload()?;
        // The day before, however late this runs.
        let until = When::daily_at(0, 0).latest(time);
        let from = until - TimeDelta::days(1);
        self.shop.send_summary(from, until).await
    }
}
```

- **Go by that time, never by the clock.** The job can run hours late, as after an outage, and is then still about the right day. It is the newest time that had come as the job began, and the same in each of its tries.
- **Look for the work that is left**, such as orders that nobody was told of yet, rather than for what the last 15 minutes brought. Times that were missed get one job, not one each.
- **Do no harm when it runs twice**, as every job.
- **Queue a job for each customer**, where there is something to do for each. One that fails is then tried again alone. A schedule for each customer is not needed.
- **Give one that comes often fewer tries**, such as `.with_max_attempts(3)`. A run that fails holds back the next ones until its last try, which takes one to two hours with the ten that a kind has by default.

**Turn it on**, with no restart: `bento set-rollout orders:DailySummary '{"everyone": true}'`, or `PUT /api/v1/features/orders:DailySummary`. `'{}'` turns it off at once: a job that still waits is dropped at its turn. Each start logs the schedules that are on, and those that wait for their feature.

**Test it** end to end, in `server/tests/api/`. `app.queue_scheduled_jobs()` looks once, as the server does every second, and returns the kinds of the jobs that it queued:

```rust
#[tokio::test]
async fn the_shop_gets_a_summary_each_morning() {
    let app = TestApp::in_memory().await;
    app.turn_on("orders:DailySummary").await;
    app.advance(TimeDelta::days(1));

    assert_eq!(app.queue_scheduled_jobs().await, [SEND_DAILY_SUMMARY]);
    assert_eq!(app.run_jobs().await, 1);
}
```

What you can count on, whatever the queue:

| When | Then |
| --- | --- |
| Several instances look at the same moment, and their clocks differ by seconds | The time gets one job |
| The last run still goes, waits for a worker, or is to be tried again | The new time is left out, and counted |
| No worker ran for a day, or the jobs of hours wait for one | One run once a worker is free, for the newest of the times that were missed |
| Two jobs of it are due at once, such as the schedule's and one that an admin asked for | One runs, and the other waits for its turn. It is not tried until then, and loses no try |
| A worker is killed in the middle of a run, or stops it at its kind's timeout | The next run, which may be the same job's, waits until a minute after that timeout |
| The schedule is new, or was just turned on | It begins with its next time |
| Its times changed in the code | The new ones count from the deploy on. While the old release still runs, those of both count |
| The queue or the jobs module's database does not answer, or nothing can tell whether the feature is on | The time waits, and is looked at again every few seconds |
| A run fails for good | It is a [dead job](#when-a-job-dies), and the next time gets its run. Of those that the schedule queued itself, only the newest is kept |

A run begins within seconds of its time, if a worker is free. As any job, one can run twice, as when its worker is stopped at the wrong moment, but one run after the other: [the record](../adr/0225-run-jobs-on-a-schedule.md#consequences) has the details. `jobs.schedule.runs` counts the times that got a job and those left out, and `jobs.schedule.since_last_run` says how long ago each schedule had its last one ([observability](observability.md#what-is-recorded)).

To let an admin ask for a run, have a use case queue one:

- **Run one now**: `self.jobs.enqueue(ScheduledRun { time: self.clock.now() }.job(SEND_DAILY_SUMMARY)?)`. While one that was asked for this way waits or runs, that returns its id and queues nothing. The schedule's own times get their runs all the same.
- **Do a day again**: `self.jobs.enqueue(NewJob::new(SEND_DAILY_SUMMARY, &ScheduledRun { time })?)`, for any `time`. It has no key, so it always queues a job, which runs for that time.

Either waits for its turn, and is dropped while the feature is off.

A use case may also queue the kind for other work, such as the summary of one shop, and the handler then tells the two apart by what they carry. A job with any payload but a `ScheduledRun`, also one with a field more than its `time`, has nothing to do with the schedule: it goes beside a run, and while the feature is off. Nor has one that works for a [tenant](../architecture.md#tenants), whatever it carries: a schedule's own jobs work for the deployment.

### Which way to take

| The work | Use |
| --- | --- |
| Begins at set times | A schedule |
| Begins once, at a time that a request decides, such as a reminder an hour before a visit | A job queued with [`.at(when)`](#3-queue-jobs-from-a-use-case) |
| Deletes rows that were kept for long enough | A [sweep](../conventions.md#retention), which every instance runs each hour |
| Is done by a program of its own, such as a backup or an import script | That program's cron. It can call the API [as a service account](call-the-api-from-another-service.md) |

A job that queues its own next run also repeats, but one dispatch that fails ends it for good, and one job that runs twice doubles it.

## Running the workers

`bento serve` runs the worker beside the API, `JOBS_CONCURRENCY` jobs at once (8), on the same [database connections](run-the-image.md#4-count-the-databases-connections). To scale the two apart, set `APP_RUN_WORKERS=false` on the API, and run `bento work` (`cargo run -p server -- work`) where the jobs should run. Every instance can run a worker: two never run the same try. On SIGTERM, a worker claims nothing more, lets its tries in hand end, and waits until the queue has taken back the jobs to try again. A try that is cut short runs again once its lease runs out. With `APP_HEALTH_PORT`, `bento work` answers `/health/live` and `/health/ready` on that port, and nothing else: liveness fails when the job worker, the search for overdue emails or the looks at a [schedule](#run-a-job-on-a-schedule) are stuck or have stopped, readiness when a database does not answer, until the worker's first claim reaches the queue, and whenever its last claim failed ([run the image](run-the-image.md#3-run-it-in-kubernetes)).

| A failed try | Waits | Then |
| --- | --- | --- |
| 1st | 7.5 to 15 seconds | the 2nd try |
| 2nd | 15 to 30 seconds | the 3rd |
| 3rd | 30 to 60 seconds | the 4th |
| each after | twice as long, up to 30 to 60 minutes | until the kind's last try |
| the last, or one that can never succeed | | the job dies |
| none: the handler [puts the job off](#put-a-job-off) | as long as it says, from a second to a day | the same try |

### Kinds that only some releases know

During a rollout, the workers of two releases share the queue, and after a rollback the older release runs alone. A worker that claims a job of a kind its release does not declare passes it over: it gives the job back untried, for a worker that knows the kind, due again after as long as workers have passed it over, from 15 seconds to 5 minutes. The first time, it logs a `WARN`. Once workers have passed a job over for a day, the next one keeps it as a dead job, with the error "for 24 hours, workers that do not know the job kind … passed it over": see [RB-05](../product/runbook.md#rb-05-handle-dead-jobs) before retrying ([ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)).

- **A new kind** can be queued from the first instance of its release on, once the older release passes jobs over too: each pass-over makes the job due again in 15 seconds to 5 minutes. A newer worker can claim it once it is due, but another older worker can claim and pass it over again; the delay does not tell you when it will run. The workers of a release made before [ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md) kill such a job at once instead, with "no module declares the job kind … any more": keep new kinds out of the queue until all such workers stop. If a job already died for this reason, follow [RB-05](../product/runbook.md#rb-05-handle-dead-jobs) before retrying.
- **Remove a kind** from `JOBS` once no job of it waits. Stop producers of that kind and drain its jobs with workers that still know it before removing it. If you cannot drain the queue, monitor due, scheduled and dead jobs during and after the rollout. Newer workers can repeatedly claim and pass over remaining jobs and eventually bury them even while older workers still run. The day is counted from the first pass-over, so a job queued to run later, which comes due once no older worker runs, dies about a day after it is due.

## Choosing the queue

Jobs wait in Postgres unless told otherwise. Every queue passes the same contract, so choosing another changes nothing in the modules. Dead jobs, and the admin API, stay in Postgres whatever the queue.

| `JOBS_QUEUE` | Jobs wait in | Needs |
| --- | --- | --- |
| `postgres` (default) | the jobs module's database (`jobs.jobs`) | nothing more |
| `sqs` | the SQS standard queue at `JOBS_SQS_QUEUE_URL` | AWS, or a service with its API, such as ElasticMQ or LocalStack |
| `rabbitmq` | the quorum queue `JOBS_RABBITMQ_QUEUE` on the broker at `JOBS_RABBITMQ_URL` | RabbitMQ 4.4 or later |

What every queue promises is less than Postgres keeps, so code must not count on more:
- a job runs at least once;
- order is best effort;
- a job pushed twice may run twice;
- a worker that finishes after its lease ran out may run the job once more;
- on SQS, two workers may now and then run one job at the same time;
- a try takes 11 hours at most: the server does not start with a kind whose timeout is longer.

### SQS

1. **Create a standard queue.** A FIFO queue cannot delay one message, so it is refused at startup. The queue's own visibility timeout and delay do not matter: each claim and each message sets its own.
2. **Set:**
   ```sh
   JOBS_QUEUE=sqs
   JOBS_SQS_QUEUE_URL=https://sqs.eu-west-1.amazonaws.com/123456789012/bento-jobs
   AWS_REGION=eu-west-1
   ```
   Credentials are read as every AWS SDK reads them: `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`, a profile, or the instance, task or pod role.
3. **Allow** `sqs:SendMessage`, `sqs:ReceiveMessage`, `sqs:DeleteMessage` and `sqs:GetQueueAttributes` on the queue: the API instances send, the workers do the first three, and both ask how many jobs wait, where metrics are exported. A queue encrypted with a key of your own also needs `kms:GenerateDataKey` and `kms:Decrypt` on the key. Allow nobody else to send: a worker runs whatever job a message holds, so sending to the queue is as powerful as writing to the jobs module's tables.
4. **A redrive policy is optional.** It moves away messages that hold no job, which a worker logs and leaves alone. It never takes [a job that does not open](../product/runbook.md#rb-05-handle-dead-jobs), which a worker sends again each time. Its `maxReceiveCount` must be higher than the most tries of any kind of job: 10 by default, 12 for `identity:ListRevokedTokens` and 20 for `users:EraseUserData`, so above 20 with Bento's own. Otherwise SQS moves a job to its own dead-letter queue before the job has had all its tries, and admins never see it.
5. **Keep the retention period** (4 days by default) longer than any backlog you expect. A message that waits longer is lost. Retries, long waits, and each look at a job that does not open, as while the jobs module's database is away, send new messages, so only jobs that no worker reaches are at risk.

Locally, `docker compose up -d` runs ElasticMQ, an SQS API, with a queue:

```sh
JOBS_QUEUE=sqs
JOBS_SQS_QUEUE_URL=http://localhost:9324/000000000000/bento-jobs
AWS_ENDPOINT_URL_SQS=http://localhost:9324
AWS_REGION=elasticmq AWS_ACCESS_KEY_ID=x AWS_SECRET_ACCESS_KEY=x
```

What differs from Postgres:
- **Tries.** They come from SQS's count of how often it has handed a message out, which SQS calls approximate.
- **Long waits.** A job due more than 15 minutes ahead is sent again every 15 minutes until its time, at no cost in tries. So is a job that does not open: a minute later where its key may still come back, then after twice as long each time, up to 15 minutes; and a minute later each time where only this worker lacks the key.
- **Polling.** An idle worker keeps one long poll open, so it asks SQS for jobs about once a second: some 2.6 million requests a month for each idle instance.
- **Watching.** `jobs.due.count` is SQS's own count, approximate and perhaps a minute or more behind. While no worker runs, a job due more than 15 minutes ahead counts too once those have passed. There is no `jobs.due.longest_wait`: CloudWatch has `ApproximateAgeOfOldestMessage`.

### RabbitMQ

1. **Run RabbitMQ 4.4 or later.** From 4.4 on, a quorum queue keeps a message until the time in its `x-opt-delivery-time` header, and that is how a job waits ([RabbitMQ 4.4](https://www.rabbitmq.com/blog/2026/10/20/rabbitmq-4.4-release)). An older broker hands such a job out at once. A worker sees that it is early and sends it again, so no job runs before its time, but each job that waits goes round the queue until then, and every round logs a warning.
2. **Set:**
   ```sh
   JOBS_QUEUE=rabbitmq
   JOBS_RABBITMQ_URL=amqps://bento:<password>@rabbitmq.example.com/bento
   JOBS_RABBITMQ_QUEUE=bento-jobs   # the default
   ```
   The URL's path is the virtual host: leave it out for `/`. To a broker off this machine, a URL with a password must be `amqps://`: lapin, the AMQP client, signs in by sending the password as written, so with `amqp://` no command starts, and the error names `JOBS_RABBITMQ_URL` but not its value. lapin trusts the system's certificate authorities, as the server's HTTPS clients do: for a broker whose certificate a private one signed, on Linux, point `SSL_CERT_FILE` at a PEM file that holds it, the public ones, and any other that the server already needs, such as one that signed the identity provider's certificate; on macOS, which ignores `SSL_CERT_FILE`, add it to the system keychain. Either way, check that a new `bento serve` starts, since it reaches both RabbitMQ and the identity provider as it starts, before it replaces the instances that serve. That file, or the keychain, is then the trust of every HTTPS client of the server too, the one that fetches an identity provider's signing keys included, so a private certificate authority added there for the broker could sign a certificate for that provider as well: add only one that you would trust for every host, or give the broker a certificate that a public one signed. `bento serve` and `bento work` declare the queue as they start, durable and of the quorum type, unless it exists, and do not start while RabbitMQ cannot be reached. The other commands start without it, and `bento dead-jobs retry` reaches it once it has a job to queue. A queue of that name of another type stops `serve` and `work` from starting, and so does one declared with arguments: RabbitMQ refuses to declare a queue again with arguments other than those it has. Give the queue what else it needs with policies.
3. **Allow** the server's user to configure and read the queue, and to write to the default exchange, which sends to it: `rabbitmqctl set_permissions -p bento bento '^bento-jobs$' '^amq\.default$' '^bento-jobs$'`.
4. **Keep the delivery limit higher than the most tries** of any kind of job: 10 by default, 12 for `identity:ListRevokedTokens` and 20 for `users:EraseUserData`, so above 20 with Bento's own. A quorum queue drops a message once it has had it back more often than the limit, which is 20 unless a policy sets another: too few for them. A lease that runs out counts, and so does a worker that stops, and so does a job that died while the dead jobs' database was down: it stays in the queue, and comes back when its lease runs out. A dead-letter exchange, set by a policy, keeps what the queue drops instead, and also the messages that hold no job, which a worker logs and rejects. RabbitMQ dead-letters at most once unless told otherwise: a message is lost if the exchange cannot take it then. Ask for `at-least-once`, which needs `reject-publish` as the queue's overflow.
5. **Keep the consumer timeout longer than the longest lease**, which is the longest timeout of any kind of job plus a minute. RabbitMQ's is 30 minutes, unless `consumer_timeout` in `rabbitmq.conf` or a `consumer-timeout` policy sets another. Past it, RabbitMQ closes the worker's channel, and every job the worker holds goes back in the queue and runs again, perhaps while it still runs.

One policy can set both, and send what the queue drops to `bento-jobs-dead`, an exchange that you declare and bind a queue to, at least once:

```sh
rabbitmqctl set_policy -p bento --apply-to quorum_queues bento-jobs '^bento-jobs$' \
  '{"delivery-limit": 30, "consumer-timeout": 3600000, "dead-letter-exchange": "bento-jobs-dead",
    "dead-letter-strategy": "at-least-once", "overflow": "reject-publish"}'
```

A job in that queue never reached the dead jobs, so admins do not see it. Move it back to `bento-jobs` (a shovel, or the management UI's "Move messages") once what dropped it is fixed, and it runs again.

Locally, `docker compose up -d` runs RabbitMQ 4.4, with its management UI at <http://localhost:15672> (user `guest`, password `guest`, as which a URL that names no user signs in):

```sh
JOBS_QUEUE=rabbitmq
JOBS_RABBITMQ_URL=amqp://localhost:5672
```

What differs from Postgres:
- **Leases live in the worker's process.** RabbitMQ has none. A worker holds each message it claimed, unacknowledged, and gives it back when its lease runs out. A worker that stops gives back all it held when its connection closes.
- **Tries.** Each time RabbitMQ has a job back counts as a try: a lease that ran out, a worker that stopped, a consumer timeout, or a claim that failed and gave back what it took. RabbitMQ counts them in its `x-acquired-count` header. A job that does not open is sent again with the tries it had. Only while the broker takes no message, as when it is short of memory or the queue is full, the worker holds it for a lease instead, which counts.
- **Polling.** A worker takes jobs one message at a time, and asks about once a second when the queue is empty.
- **Outages.** When the connection drops, a worker opens another at its next claim, and the jobs it held go back in the queue. Until the broker answers, lapin, the AMQP client, logs errors of its own beside the worker's.
- **Silence.** A broker that hangs, or that the network cuts off without a word, counts as gone after 20 to 25 seconds, by the connection's heartbeat of 10 seconds. RabbitMQ gives up on a worker that stands still after about as long, and the jobs it held run again. `?heartbeat=<seconds>` at the end of `JOBS_RABBITMQ_URL` asks for another heartbeat, which holds unless the broker's own, 60 by default, is shorter; 0 takes the broker's. Keep it from 5 to 20, which RabbitMQ calls optimal ([heartbeats](https://www.rabbitmq.com/docs/heartbeats)): with less, a broker that is only slow may count as gone, and with more, a worker can count as stuck before its claim gives up on a broker that hangs, so that Kubernetes restarts it for nothing.
- **Watching.** RabbitMQ does not say for how long a job has waited, so there is no `jobs.due.longest_wait`: a `jobs.due.count` that does not come down again says that the workers do not keep up. RabbitMQ also answers 0 when it cannot reach the queue's leader, as while most of a cluster's nodes are down. Then each worker logs `claiming jobs failed`, about once a second, and on a node that runs, `rabbitmq-diagnostics check_for_quorum_queues_without_an_elected_leader '^bento-jobs$'` fails.

### Switching queues

Jobs are not moved from one queue to another. To switch:

1. Deploy with the new `JOBS_QUEUE`. From then on, jobs are queued there and its workers run them.
2. Keep one worker on the old queue, `bento work` with the old `JOBS_QUEUE`, until it is empty: `SELECT count(*) FROM jobs.jobs` is 0 for Postgres, and SQS's `ApproximateNumberOfMessages`, `…NotVisible` and `…Delayed` are 0, and RabbitMQ's queue holds no messages, ready, unacknowledged or waiting for their time. Jobs queued to run later, and retries, keep it busy until their time. With the files module on, one may always wait there, the next day's [sweep](../product/runbook.md#rb-11-sweep-the-contents-that-no-file-names): leave it, since the day after has its own.
3. Stop it. Rolling back is the same, the other way round.

## When a job dies

It is kept, with its payload, how many times it was tried, and its last error and causes, for `JOBS_DEAD_RETENTION_DAYS` (90 days by default): then it is deleted, unless an admin retried or deleted it first ([ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)). A job that died again since a retry counts from its latest death. Of the jobs that [a schedule](#run-a-job-on-a-schedule) queued itself, only the newest dead one is kept. A kind declared `.never_swept()` is the exception to both: its dead jobs wait for an admin however long that takes. Declare it only for a job that is all that is left to finish what must be finished, as the erasure's `users:EraseUserData`, `files:EraseOwnerFilesUntil` and `files:EraseOwnerFiles` are ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)). Admins see the jobs that died and act on them; nobody else does unless a policy allows it, since payloads can name people:

| Method | Path | |
| --- | --- | --- |
| `GET` | `/api/v1/jobs/dead?kind&limit&after&before` | The jobs that died, newest first: all, or those of one kind |
| `GET` | `/api/v1/jobs/dead/{id}` | One of them |
| `POST` | `/api/v1/jobs/dead/{id}/retry` | Queue it again, with all its tries ahead of it (202). Fix what killed it first. While the queue still holds the job, as just after it died, it fails with `jobs.still_queued` (409) and changes nothing |
| `DELETE` | `/api/v1/jobs/dead/{id}` | Forget it without running it (204) |

GraphQL has the same as `deadJobs`, `deadJob`, `retryDeadJob` and `deleteDeadJob`. To share them, attach `JobsReadOnlyAccess` or `JobsFullAccess` to a role. To give a team only its module's jobs, write a policy with a condition on `jobs:Kind`, such as `"StringLike": { "jobs:Kind": "files:*" }`. The list shows each job's payload and error, as reading it does, so it needs `jobs:GetDeadJob` as well as `jobs:ListDeadJobs`, under the same condition, for each kind on the page. A page that holds a kind the caller may not read is refused: REST returns HTTP 403, and GraphQL returns HTTP 200 with an error whose `extensions.code` is `FORBIDDEN`. Such a team lists its own kinds one at a time, with `?kind=files:DeleteContent` over REST or by passing `kind: "files:DeleteContent"` to `deadJobs` over GraphQL. This gives the initial authorization check the kind ([ADR 0071](../adr/0071-ask-about-each-item-a-list-returns.md)). A `Deny` of `jobs:ListDeadJobs` alone does not stop `jobs:GetDeadJob`: deny both, or the kind it hides from the list can still be read by id.

A job that dies is logged at `ERROR`, so it reaches Sentry: as `job <kind>` when a try killed it. Each try is a trace of its own, named `job <kind>` and linked to the request that queued the job, and its duration goes into `jobs.try.duration`, by `job.kind` and `outcome`. Two things are worth an alert ([observability](observability.md#what-is-recorded)): dead jobs, which `jobs.dead.count` counts until an admin deals with them or their retention period ends, and jobs that no worker takes, by `jobs.due.longest_wait` and `jobs.due.count`. A job that its handler puts off is not due until its time, so a backlog of those does not show there: count them where your module keeps what they are about, as `notifications.pending.count` does for emails.

An operator or a script does the same from a shell, with no token and no instance that serves:

| Command | |
| --- | --- |
| `bento dead-jobs list [--kind <kind>] [--limit <n>] [--after <cursor>]` | A line for each job that died, newest first, with a tab between its id, its kind, how many times it was tried, when it died, and why: its error up to the first `: `, which is the error's code where a use case failed. Where more follow, the last line is `next`, a tab, and the cursor for `--after` |
| `bento dead-jobs show <id>` | One of them as JSON, as `GET /api/v1/jobs/dead/{id}` answers |
| `bento dead-jobs retry <id>` | Queue it again |
| `bento dead-jobs delete <id>` | Forget it without running it |

It acts as the system, so each retry and deletion is recorded as the system's, not as the operator's. It never migrates, whatever `DATABASE_RUN_MIGRATIONS` says, so a deployment's script cannot start a second migration beside `bento migrate`.

It prints its answer alone on standard output, for a script or for `bento dead-jobs show <id> | jq .payload`, and its log on standard error. A list prints no payload and no more of an error than its start, since either can name a person and what a container prints often becomes a log: `show` prints both.

It exits with 0, or with 1 and, on standard error, `Error: <code>: <message>`, with the code that the API would answer, such as `jobs.not_found`. A call takes as long as a request may (`APP_REQUEST_TIMEOUT_SECS`, 30 seconds by default), and then fails with `request.timeout`. Only `retry` needs the job queue, and RabbitMQ holds it that long while it is short of memory or disk: the job then stays dead, though RabbitMQ may still take it, and a worker run it, once it recovers.

Not every dead job is worth a retry. A `notifications:SendEmail` job that died after its email was given up on sends nothing when it is retried, since the email's body is gone: its user asks for another link ([RB-06](../product/runbook.md#rb-06-email-that-is-not-delivered)). A job that a [webhook](take-webhooks-from-other-systems.md#6-look-regularly-too) queued is better retried than deleted: once the dead job is gone, its sender can no longer have the same delivery taken again.

Nor is every one safe to delete or retry. Before either, for a `users:EraseUserData`, `files:EraseOwnerFilesUntil` or `files:EraseOwnerFiles` job, follow [RB-05](../product/runbook.md#rb-05-handle-dead-jobs) step 5: deleting a pass of an erasure can keep the user's id refused for good, and retrying a pass that a release before #279 queued can delete an account that the same identity made again under the id ([ADR 0094](../adr/0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md)).
