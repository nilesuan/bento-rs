# 0225. Run jobs on a schedule, one for each of its times, and none until an admin turns it on

- Status: accepted
- Date: 2027-01-01
- Amends [0019](0019-background-jobs.md): a module can have a kind of job run on a schedule. A worker asks, at the turn of such a job, whether another one of it runs, and of its dead jobs only the newest is kept
- Amends [0086](0086-let-a-job-be-unique-by-a-key.md): a dispatch that failed leaves the key to its job where a worker has claimed that job meanwhile. And a job of a schedule releases its key also where the queue did not say whether it took the job out
- Amends [0134](0134-plug-modules-in-through-one-trait.md): a module's `Manifest` names its schedules

## Context

Some work begins at a time, and not with a request: a summary each night, orders that stay unpaid, records that are fetched again from another system. A module had no way to say so ([#64](https://github.com/nilesuan/bento-rs/issues/64)). What such a schedule has to hold to:

- **Many instances** look at the same moment, and one job is wanted, not one each. Their clocks differ by seconds.
- **An instance can stop at any step**, also after it queued the job and before it noted that.
- **A run can take longer than the time to the next**, or fail and be tried again for hours.
- **No worker may run for a day.** Nobody wants the 96 runs of a quarter-hourly job at once.
- **The code changes**: a schedule that came monthly comes hourly from the next deploy on, and during a rollout both are there.
- **Every queue must do**, and none promises more than it does now ([ADR 0020](0020-jobs-on-sqs.md)). A queue can take a job and lose its answer. A RabbitMQ broker that is short of memory holds back whoever publishes, and then takes all of it at once ([ADR 0021](0021-jobs-on-rabbitmq.md)).
- **What a deployment did not ask for is off**, and an admin turns it on and off while the server runs ([ADR 0171](0171-keep-the-flag-of-an-optional-part.md)).

Not taken:

- **A job that queues its next run.** It needs nothing new, but one dispatch that fails ends the chain, and one job that runs twice doubles it.
- **A timer in every instance**, as the retention sweeper has ([ADR 0039](0039-delete-rows-past-their-retention-period.md)). That is right only for work that every instance may do at once.
- **The broker's own schedules.** SQS delays a message by 15 minutes at most and repeats nothing, and each queue would act differently (rule 12).
- **A cron outside**, such as Kubernetes' `CronJob`, which calls the API as a service account. It still works. But each project sets it up again in each environment, its times are not beside the code that they run, and nothing tells it that the last run still goes.
- **The unique key of a job alone** ([ADR 0086](0086-let-a-job-be-unique-by-a-key.md)). It keeps a second run from beginning beside the first. But a run that is over in a second leaves the key free for the next instance that looks, and no key tells that a time was missed.
- **A lock held while the job is queued**, whether of a row, an advisory one or a leader's. A queue may take a minute to answer, and a connection would wait as long. An advisory lock also needs a session, which PgBouncer shares out between transactions ([ADR 0113](0113-size-each-database-pool-and-run-behind-a-pooler.md)).
- **The next time in the table**, in place of the last one that is done. After a change from monthly to hourly, the schedule would sleep for weeks.
- **A job refused at its turn because another began for the same time.** That also refuses a run that somebody asks for on purpose, to do a day again.
- **One id for all the jobs of one time**, so that a copy is known by it. Two copies could then not be told apart, and both would hold the key.
- **Cron's own notation**, at first. Four functions cover most schedules, read as they sound, and do not compile with a mistake in them. The notation needs a crate or a parser, and can come as one more [`When`](../../shared/kernel/src/schedules.rs).
- **Times in a time zone**, at first. A time at night comes twice, or not at all, on the days that the clocks change, and Bento carries no list of zones.
- **A list of schedules for admins, and a button that runs one now**, at first. The list of features shows what is on, and the metrics say when each last had a job.

## Decision

### What a module declares

```rust
pub const DAILY_SUMMARY: Feature =
    Feature::new("orders:DailySummary", "Email the shop a summary of each day's orders.")
        .lasting()
        .all_or_nothing();

pub const SCHEDULES: &[Schedule] = &[
    Schedule::behind(DAILY_SUMMARY, SEND_DAILY_SUMMARY, When::daily_at(6, 30)),
    Schedule::always(CLOSE_UNPAID_ORDERS, When::every_minutes(15)),
];
```

- **A schedule is a kind of job, the times when one is queued, and the feature that turns it on.** The module lists its schedules beside its jobs, and gives them to `Manifest::schedules`. A kind has one schedule at most, which goes by the kind's name.
- **`behind` a feature, it is off until an admin turns that on.** The system runs the job, and a rollout to some users never includes the system, so the feature has to be `all_or_nothing()`: one that is not does not compile. **`always` has no flag**, for what the module cannot do without.
- **Times are in UTC**: `every_minutes` (1 to 40,320), `daily_at`, `weekly_on` and `monthly_on` (1 to 28, since every month has those). One that does not exist does not compile.
- **The job is an ordinary one.** It carries the time that it is for (`ScheduledRun`), so that a summary which is sent late is still about the right day. Its tries, timeout, trace and dead jobs are its kind's.
- **Nothing that Bento ships declares one.** Nor does `orders`, the example.

### How a time gets its job

Each process that runs workers looks at each schedule once a second. How far a schedule has come is a row of `jobs.schedules`, in the jobs module's database, whatever the queue: the time until which it is done. Until a newer time has come than the last that it knows of, a process asks its own clock and nothing else. Then it:

1. **asks whether the feature is on.** While it is off, the time passes. Where nothing can tell, the look fails and the time waits;
2. **claims the schedule's row**, for a minute. Of all that look, one gets it;
3. **queues the job**, unique by the schedule. Where the job of an earlier time still waits, runs or is to be tried again, that one holds the key: the new time is left out, logged and counted;
4. **notes that the schedule is done** until that time.

- **The newest time alone counts.** However many were missed, they get one job, for the newest.
- **A schedule that no process has seen before begins then**: it is done until that moment. So is one whose feature was off, until the last time that passed.
- **If the process stops between 3 and 4**, another claims the time a minute later. While the first job waits or runs, its key keeps a second one out. And as a job begins, it notes its own time itself.
- **A time that the database's clock expects in more than five minutes is refused**: the look fails, and says that one of the two clocks is wrong. Otherwise one server whose clock is a year ahead would silence a schedule for that year, for all.

### Two never run at once

The key keeps a second job from being queued, but a queue can still hold two: it took one and its answer was lost, or a job waited for a worker for so long that its key expired (`KEY_HOLD`). So **a job of a schedule takes the key again at its turn** ([`TakeTurn`](../../modules/jobs/application/src/take_turn.rs)), for as long as it may run. If another job holds it, this one is dropped, with a line in the log: the other stands for both. If nothing can tell, the try fails, as on any other fault, and comes back later.

For that, two answers that get lost no longer leave the wrong job with the key:

- **A dispatch that failed gives the key up, but not where a worker has claimed its job meanwhile** (`UniqueKeys::give_up`): then the queue had taken it. This holds for every job with a key.
- **A job that ended releases its key also where the queue did not say whether it took the job out.** Otherwise the schedule would leave its times out for an hour or more. Should the job come back, it asks for the key again. Only jobs of a schedule do this, since no other asks.

### What stops it

- **Turned off, a schedule stops at once**: a job that waits is dropped at its turn (`still_on`), whoever queued it. A run that has begun goes on to its end.
- **The schedules of a module that is off do nothing**, those that say `always` included, whether or not it ran before.
- **A job that fails for good leaves one dead job**, the newest. The one before goes, so that a schedule which fails each time does not fill the list. Those of a kind that is `never_swept()` all stay.

### The looks themselves

Each schedule has a loop of its own, so that one whose feature cannot be read holds up no other. A look ends within 30 seconds. After one that failed, the next comes 5 seconds later. Each loop has a heartbeat, and `bento work` fails its liveness probe once one has not gone round for a minute.

Each start logs the schedules that are on, and those that wait for their feature. `jobs.schedule.runs` counts the times that got a job and those left out, and `jobs.schedule.since_last_run` says how long ago each schedule had its last job queued.

## Consequences

- **A project with no schedule pays nothing**: no loop, no query. One migration adds an empty table, with a lock timeout, and the running release does not know it.
- **What a time costs.** Each process that looks asks for the feature, and makes one short transaction in the jobs database. The one that queues makes one more, beside what a job unique by a key costs ([ADR 0086](0086-let-a-job-be-unique-by-a-key.md#consequences)), and the job's turn takes three more.
- **A run begins within seconds of its time, if a worker is free.** What must happen to the second needs something else.
- **A time can still get two runs, one after the other**, so a handler allows for that, as each does ([ADR 0019](0019-background-jobs.md)). It takes a queue that took a job and lost its answer, so that another was queued and was over before the first had its turn. Or a process that stopped before it noted the time, while the job could not note it either.
- **One job can still run twice at once**, as any can: on SQS, which now and then hands one message out twice, or where a worker stood still until its lease had run out, and then went on. Its key is its own both times.
- **A time can be left out though nothing runs.** On SQS and RabbitMQ that is so where a worker is killed after its job left the queue and before it released the key, where the jobs database is then away for more than about four minutes, or where the broker loses the job's message. The times that come before the key expires are left out: for an hour after the job's lease, or its time. On Postgres, a job and its key end together.
- **The count of times left out can be one too high.** A process that took a time over from one that stopped finds the first job there, and counts it as left out.
- **A change in the code counts from the next start.** A time of the new schedule that has already come since the last one that was done gets its job at the deploy: one that moves from 06:30 to 08:00, deployed at 09:00, runs then, for 08:00. While two releases run side by side, the times of both count.
- **A feature that is turned on while no worker runs** looks, to the next worker, as if workers had been away: the newest time since the last look gets a job. So does a schedule that comes back to the code, or a module that is turned on again.
- **A missed day is missed.** One job makes up for all, and is told of the newest time only. A handler that has to do each day finds out which ones are left to do.
- **Anything else that queues the kind** is up to the module. It queues a `ScheduledRun` too, so that it does not run beside the schedule's own, and it is dropped as well while the feature is off. An admin's retry of a dead job has no key, and may run beside the next run ([ADR 0086](0086-let-a-job-be-unique-by-a-key.md)).
- **A kind whose name changes begins anew**, and the row of the old name stays in the table. So does that of a schedule that is gone.
- **Runs need not follow each other evenly.** One that fails holds back the next until its last try, which takes one to two hours with the ten tries that a kind has unless it says otherwise. A schedule that comes often does well with fewer.
- Progress of a job ([#87](https://github.com/nilesuan/bento-rs/issues/87)), cancelling one ([#542](https://github.com/nilesuan/bento-rs/issues/542)), and moving Bento's own two timers onto schedules are not part of this.
