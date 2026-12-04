# Run work in the background

A **job** is work that a module queues and a worker runs later: work that can wait, such as a report, or that must outlast a failure of what it calls, such as a webhook or a clean-up in another store. The worker tries a job again while it fails, waiting longer each time, and keeps the jobs that die for an admin to retry or delete. The design is in [ADR 0019](../adr/0019-background-jobs.md).

This walkthrough follows the job that the files module already has, `files:DeleteContent`: deleting a file removes its record at once and queues the removal of its content, which is tried again while the blob store does not answer. A job of your own takes the same four steps.

## 1. Declare the kind of job

`modules/files/domain/src/jobs.rs` (a module's first job also needs `pub mod jobs;` in `domain/src/lib.rs`):

```rust
use kernel::JobKind;

/// Removes the content of a deleted file. ...
pub const DELETE_CONTENT: JobKind = JobKind::new("files:DeleteContent");

/// Every kind of job the module runs, for `server` to collect.
pub const JOBS: &[JobKind] = &[DELETE_CONTENT];
```

A kind is named `<module>:<Job>`, like an action. It is tried 10 times at most, and each try may take 60 seconds. Change either for a kind that needs it:

```rust
pub const SEND_REPORT: JobKind = JobKind::new("orders:SendReport")
    .with_max_attempts(5)
    .with_timeout(Duration::from_secs(300));
```

Then list the module's `JOBS` in `job_catalog()`, in `server/src/modules.rs`. The server refuses to queue a job of a kind that no module declares.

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
        self.blobs.delete(&key).await
    }
}
```

Three rules:

- **Be idempotent.** A job runs at least once, and sometimes twice: a worker can stop after the work and before it records that the work was done. Running a job twice must leave things as running it once would. Deleting content that is gone already succeeds, so this handler is. When a job calls a service that takes an idempotency key, pass `job.id()`: it is the same on every try.
- **Let the error say whether to try again.** An `Internal` error, such as a store that does not answer, is tried again later. Any other kind, such as `NotFound` or `Validation`, means the job can never succeed: it dies at once, and an admin sees why. `job.payload()` fails with `job.invalid_payload`, a validation error.
- **Act as the system.** A handler that calls a use case passes `Actor::system()`, which every policy allows. The use case that queued the job asked whether its caller may do it, so the handler does that, and no more.

List the handler in the module's bundle, `FilesUseCases::job_handlers()`:

```rust
pub fn job_handlers(&self) -> Vec<(JobKind, Arc<dyn JobHandler>)> {
    vec![(DELETE_CONTENT, Arc::new(self.delete_content.clone()))]
}
```

`Modules::wire` adds each module's `job_handlers()`. The server does not start unless every kind in the catalog has one handler, and every handler a kind.

## 3. Queue jobs from a use case

The use case takes `jobs: Arc<dyn kernel::Jobs>`, which `server` passes to the module's `<Module>UseCases::new`. `DeleteFile` queues the job once the record is deleted:

```rust
self.files.delete(id).await?;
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

- **Queue after the change is saved.** The queue is in another module, with no transaction in common, so queue once the change has happened. If queuing fails, the change stands: return the error, or log it when the job is only a clean-up, as `DeleteFile` does.
- **Put ids in the payload, not records.** The job then reads what is current when it runs.
- **Never put a secret in a payload.** Payloads wait in the queue, and admins read those of the jobs that die.
- **For later**, queue `NewJob::new(KIND, &payload)?.at(when)`. A job never runs before its time, and runs as soon after it as a worker is free.

## 4. Test it

- **The use case** queues the right job: use `kernel::testing::FakeJobs` and check `enqueued()`. `FakeJobs::down()` is a queue that does not answer.
- **The handler**, on its own: build a `kernel::Job` with `Job::new(id, KIND, payload, 1, enqueued_at)` and call `handle`. Test what it does with a payload it cannot read, and that running it twice does no harm.
- **End to end**, in `server/tests/api/`: `app.run_jobs()` runs every job that is due, as the worker does, and returns how many tries ran. `server/tests/api/jobs.rs` deletes a file, then runs the job that removes its content.

## Running the workers

`bento serve` runs the worker beside the API, `JOBS_CONCURRENCY` jobs at once (8). To scale the two apart, set `APP_RUN_WORKERS=false` on the API, and run `bento work` (`cargo run -p server -- work`) where the jobs should run. Every instance can run a worker: two never run the same try. On SIGTERM, a worker claims nothing more and lets its tries in hand end. A try that is cut short runs again once its lease runs out.

| A failed try | Waits | Then |
| --- | --- | --- |
| 1st | 7.5 to 15 seconds | the 2nd try |
| 2nd | 15 to 30 seconds | the 3rd |
| 3rd | 30 to 60 seconds | the 4th |
| each after | twice as long, up to 30 to 60 minutes | until the kind's last try |
| the last, or one that can never succeed | | the job dies |

## When a job dies

It is kept, with its payload, how many times it was tried, and its last error and causes. Admins see the jobs that died and act on them; nobody else does unless a policy allows it, since payloads can name people:

| Method | Path | |
| --- | --- | --- |
| `GET` | `/api/v1/jobs/dead?kind&limit&after&before` | The jobs that died, newest first: all, or those of one kind |
| `GET` | `/api/v1/jobs/dead/{id}` | One of them |
| `POST` | `/api/v1/jobs/dead/{id}/retry` | Queue it again, with all its tries ahead of it (202). Fix what killed it first |
| `DELETE` | `/api/v1/jobs/dead/{id}` | Forget it without running it (204) |

GraphQL has the same as `deadJobs`, `deadJob`, `retryDeadJob` and `deleteDeadJob`. To share them, attach `JobsReadOnlyAccess` or `JobsFullAccess` to a role. To give a team only its module's jobs, write a policy with a condition on `jobs:Kind`, such as `"StringLike": { "jobs:Kind": "files:*" }`.

A job that dies is logged at `ERROR`, so it reaches Sentry: as `job <kind>` when a try killed it. Each try is a trace of its own, named `job <kind>` and linked to the request that queued the job, and its duration goes into `jobs.try.duration`, by `job.kind` and `outcome`. A rising count of `outcome=dead` is worth an alert ([observability](observability.md)).
