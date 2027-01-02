# 0225. Run jobs on a schedule, one for each of its times, and none until an admin turns it on

- Status: accepted
- Date: 2027-01-01
- Amends [0019](0019-background-jobs.md): a module can have a kind of job run on a schedule. A worker asks, at the turn of such a job, whether another run of it goes, and of the dead jobs that a schedule queued itself only the newest is kept. And a try can change what its job carries into the next one
- Amends [0086](0086-let-a-job-be-unique-by-a-key.md): a dispatch that failed leaves the key to its job where a worker has claimed that job meanwhile. And a run of a schedule releases its key also where the queue did not say whether it took the job out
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
- **The key as what decides at a job's turn too.** It expires an hour after its job is due. In a backlog longer than that, each job would find it with one that was queued later, and be dropped, so that none ever ran. And a key that is freed late, after an outage of the database, may by then be that of a job that runs.
- **Dropping a job because another runs**, in place of having it wait. A worker that was killed looks like one that runs, for as long as it might have run, and the next run would be lost with its own.
- **The schedule's key for a run that somebody asks for.** While that one waits, or is tried again for hours, the schedule's own times would get no run.
- **Telling a copy by when it was queued**, against when the last run began. Two servers' clocks say the two.
- **One run for each job that waited.** A RabbitMQ that took nothing for a day and then takes all at once would bring the 96 runs in a row after all.
- **Having the first of them run for its own time.** A summary would then be about the oldest day, and none about the newest.
- **One id for all the jobs of one time**, so that a copy is known by it. Two copies could then not be told apart, and both would run.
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
- **If the process stops between 3 and 4**, another claims the time a minute later. While the first job waits or runs, its key keeps a second one out. And as a job begins, its time is noted with that.
- **A server whose clock is more than five minutes ahead of the database's queues nothing.** Its look fails, and says that one of the two clocks is wrong. Otherwise one server whose clock is a year ahead would silence a schedule for that year, for all. For the same reason, how long a claim or a run may hold the row goes by the database's clock alone.

### Two never run at once

The key keeps a second job from being queued, but a queue can hold two all the same: it took one and its answer was lost, a job waited for a worker for so long that its key expired (`KEY_HOLD`), or somebody asked for one. So **the schedule's row says which run goes, and each job asks it at its turn** ([`TakeTurn`](../../modules/jobs/application/src/take_turn.rs)):

- **One run goes at a time.** It has the row until it ends. Where its worker was killed, or stopped it for taking too long, it has the row until a minute after the kind's timeout: what its handler began may still be at work. A job whose turn comes meanwhile is put off for 10 seconds, which costs it no try.
- **Of the jobs that the schedule queued itself, the first to begin does for all.** It runs for the newest time that has come, and its later tries run for that one too. The others for a time until then are dropped at their turn, with a line in the log: a run has begun since their time came. So a backlog of hours ends in one run.
- **A job that somebody asked for runs for the time that it names**, whatever else ran, and stands for no other. That is one that a use case queued, or a dead job that an admin retried. It waits for its turn as well, and holds back none of the schedule's times, since its key is not the schedule's.
- **Where nothing can tell, the job is put off** in the same way, with a warning: an outage of the jobs database, or of what says whether a feature is on, uses up no tries.
- **Whatever else may put a job off is asked first**: whether its feature is on, and, where only so many jobs of its kind run at once, whether there is room. So a job that waits for either has not begun, and is for the newest time once it does.
- **A run that began, or ended, without the database's answer is ended in the background**, by its own id, for about four minutes.

The key then says only which times are left out. For that, two answers that get lost no longer leave it with the wrong job:

- **A dispatch that failed gives the key up, but not where a worker has claimed its job meanwhile** (`UniqueKeys::give_up`): then the queue had taken it. This holds for every job with a key.
- **A job that ended releases its key also where the queue did not say whether it took the job out.** Otherwise the schedule would leave its times out for an hour or more. Only a run of a schedule does this: should it come back, the row keeps it from going beside another.

**A run carries the time that it is for, and nothing else.** A module may queue the same kind for other work too, such as a request's. Such a job has another payload, and nothing of this section or the next is about it: it goes beside a run, and while the feature is off. It keeps its key where an answer is lost, and its dead jobs stay. So it is for each job that works for a tenant, whatever it carries ([ADR 0220](0220-keep-each-tenants-rows-apart.md)). A schedule is the deployment's: what one tenant's requests queue holds back no run of it, and no other tenant's.

### What stops it

- **Turned off, a schedule stops at once**: a run that waits is dropped at its turn (`still_on`), whoever queued it. A run that has begun goes on to its end. While nothing can tell whether it is off, its jobs wait.
- **The schedules of a module that is off do nothing**, those that say `always` included, whether or not it ran before.
- **A schedule that fails each time leaves one dead job**, and not a list of them. The job that dies takes those along that the schedule queued for the times before its own, of the last hundred of the kind. One that somebody else queued stays, and so does each of a kind that is `never_swept()`.

### The looks themselves

Each schedule has a loop of its own, so that one whose feature cannot be read holds up no other. A look ends within 30 seconds. After one that failed, the next comes 5 seconds later. Each loop has a heartbeat, and `bento work` fails its liveness probe once one has not gone round for a minute.

Each start logs the schedules that are on, and those that wait for their feature. `jobs.schedule.runs` counts the times that got a job and those left out, and `jobs.schedule.since_last_run` says how long ago each schedule had its last job queued.

## Consequences

- **A project with no schedule pays nothing**: no loop, no query. One migration adds an empty table, with a lock timeout, and the running release does not know it.
- **What a time costs.** Each process that looks asks for the feature, and makes one short transaction in the jobs database. The one that queues makes one more, beside what a job unique by a key costs ([ADR 0086](0086-let-a-job-be-unique-by-a-key.md#consequences)). Each try of the job asks for the feature, and takes two more, as it begins and as it ends. Each time that one is put off takes one.
- **A run begins within seconds of its time, if a worker is free.** What must happen to the second needs something else.
- **A job can still run twice, one after the other**, as any can, so its handler allows for that ([ADR 0019](0019-background-jobs.md)). A worker may be stopped as a run ends, before the queue has heard of it, and SQS hands a message out twice now and then. Both runs are for the same time.
- **Two can still run at once** in three cases. A worker stood still, as a machine that is paused does, until the kind's timeout and a minute were over, and then went on. What a handler began, such as a thread of its own or a statement in a database, went on for more than a minute after the handler was stopped, which nothing can end. Or a release that first puts an older kind on a schedule is being rolled out: a worker of the one before knows of no turns.
- **After a worker was killed in the middle of a run, or a run took too long, the next one waits** until a minute after the first one's timeout: two minutes after it began, with the timeout that a kind has unless it says otherwise. That holds for the job itself too, which RabbitMQ hands out again at once.
- **A time can be left out though nothing runs.** On SQS and RabbitMQ that is so where a worker is killed after its job left the queue and before it released the key, where the jobs database is then away for more than about four minutes, or where the broker loses the job's message. The times that come before the key expires are left out: for an hour after the job's lease, or its time. On Postgres, a job and its key end together.
- **The count of times left out can be one too high.** A process that took a time over from one that stopped finds the first job there, and counts it as left out.
- **A change in the code counts from the next start.** A time of the new schedule that has already come since the last one that was done gets its job at the deploy: one that moves from 06:30 to 08:00, deployed at 09:00, runs then, for 08:00. While two releases run side by side, the times of both count.
- **A feature that is turned on while no worker runs** looks, to the next worker, as if workers had been away: the newest time since the last look gets a job. So does a schedule that comes back to the code, or a module that is turned on again.
- **A missed day is missed.** One job makes up for all, and is told the newest time only. A handler that has to do each day finds out which ones are left to do, or somebody asks for a run for each.
- **Anything else that queues the kind** is up to the module, and so is the payload that tells a run from other work. A `ScheduledRun` with a field more is no run, whatever time it names.
- **An admin's retry of a dead job is for the time that it failed for**: a job that ran for a newer time than its own carries that one from then on. Only where the queue could not be told so after the last try, as when the worker was killed in it, is the retry for the time that the job was queued for.
- **A kind whose name changes begins anew**, and the row of the old name stays in the table. So does that of a schedule that is gone.
- **Runs need not follow each other evenly.** One that fails holds back the next until its last try, which takes one to two hours with the ten tries that a kind has unless it says otherwise. A schedule that comes often does well with fewer.
- Progress of a job ([#87](https://github.com/nilesuan/bento-rs/issues/87)), cancelling one ([#542](https://github.com/nilesuan/bento-rs/issues/542)), and moving Bento's own two timers onto schedules are not part of this.
