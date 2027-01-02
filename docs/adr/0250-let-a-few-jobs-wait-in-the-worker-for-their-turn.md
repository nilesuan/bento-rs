# 0250. Let a few jobs wait in the worker for their turn

- Status: accepted
- Date: 2027-01-02
- Amends [0103](0103-send-email-through-jobs.md): an email's job that finds as many emails being sent as a process may send at once is no longer always put off at once, and the worker looks for those that it did put off as each is due

## Context

A process sends 2 emails at once by default, so that a slow mail server leaves connections to requests and slots to other jobs. [ADR 0103](0103-send-email-through-jobs.md) put the job of any other email off at once, to come back after a second, one after another, 50 a second for each email that may be sent at once: soon enough for a turn that ends to find its next job.

They did not come back so. When 60 people signed up within 0.6 seconds, the last of their emails left 24.9 seconds later, and half of them after more than 4.9, though the mail server took 12 within the first second (#604). Two things kept the turns idle:

1. **Nothing woke the worker when a job that it had put off was due.** It looks for jobs as one of its own ends, and otherwise once a second. So it found them together, 8 at a time, sent 2 of each 8 and put 6 off again.
2. **A job that comes back finds a turn free by chance.** Woken for each, the worker sends 60 emails that take 10 milliseconds each in 1.6 seconds rather than 13.5. But most mail servers take longer, and then the jobs that come back while both turns are taken go away again for a second or more, all at about the same time. Of emails that take 200 milliseconds each, 60 still took 12.8 seconds, where two at a time need 6.

These two times, and those of the first table below, are the worker's own on a stopped clock, with every job queued at the same moment, and where each email took from half to one and a half times as long as said.

## Decision

**A job that finds no turn free waits for the next one in the worker, for a second at most, if fewer than 4 wait so for each that may run at once.** Any other is put off as before, and so is one that waited in vain. `Handlers::add_at_most` does this for every kind of job added with it, so a project's own take it too.

- **A job that waits holds none of the worker's slots**, nor a connection. The worker goes on to claim other jobs, and it goes on putting the emails off that find no seat, so that a long backlog of them hides no other job.
- **The wait is no part of the try.** The timeout of the job's kind begins with its turn, and `jobs.try.duration` leaves the wait out. The job's lease has a minute to spare for it ([ADR 0019](0019-background-jobs.md)).
- **Four for each, and a second.** With one that runs, five emails fill the second for which the others are away where each takes a fifth of a second. Where each takes less, the wake below brings the next ones in time. Where it takes more, those that waited in vain are put off, and lose nothing.

**The worker looks for the jobs that it put off as each is due**, besides once a second and as one of its jobs ends. It remembers when the next 10,000 are due, whatever put them off, and finds any more as it polls. While the queue fails, it asks once a second, as before, so that its log does not fill with an error for each.

The last of 60 emails that are queued at once then leaves after:

| Each takes | Until now | With the wake alone | Now | Two at a time, at best |
| --- | --- | --- | --- | --- |
| 10 ms | 13.5 s | 1.6 s | 1.5 s | 0.3 s |
| 200 ms | 27.5 s | 12.8 s | 6.2 s | 6 s |
| 500 ms | 31.4 s | 24.5 s | 15 s | 15 s |

On a real server, 60 people signed up within 1 to 3 seconds, and a stand-in for the mail server took 200 milliseconds for each email. The last one left this long after the first of them asked, in two or three runs each:

| Jobs in | Until now | Now |
| --- | --- | --- |
| Postgres | 42, 44 and 55 s | 7.3, 7.6 and 7.8 s |
| RabbitMQ | 48 and 50 s | 7.6 and 8 s |
| SQS, by ElasticMQ | 12, 13 and 13 s | 7.2, 7.5 and 7.6 s |

### Rejected

- **The wake alone**, which #604 proposed. It helps where an email takes some milliseconds, as with a mail server on the same machine.
- **Bring fewer back each second**, as many as the turns can take. Nobody knows how many that is: a mail server takes 10 milliseconds or a second, and slows down when it is busy.
- **Place the jobs that are put off in the widest gap between those to come**, rather than at the end of the line. By a simulation, the 60 then took 9.3 seconds.
- **Let the jobs wait in their slots.** Eight slow emails would hold up every other job.
- **Claim no job of a kind that has no turn free.** Only the queue in Postgres can choose by kind, as ADR 0103 says.

## Consequences

- **A process holds up to 8 more jobs by default** than it runs, for a second at most. One that is killed leaves them leased, as the ones that it runs: they run once their leases end.
- **A process told to stop takes up to a second longer**: a job that waits then may still get its turn, and has its kind's timeout from there. The 25 seconds that [run the image](../guides/run-the-image.md#3-run-it-in-kubernetes) adds to the longest timeout cover it.
- **For a moment a worker may run more jobs than it has slots**, by as many as may run at once of those that take turns: the next one starts as the last one's end is being saved.
- **A burst costs less**: the jobs of 60 emails of 200 milliseconds were claimed 195 times in all, where they were claimed 548 times. While a long backlog of emails waits, the worker goes on claiming up to 100 of their jobs a second, and looks for each as it is due: with SQS, each look is a request that is paid for.
