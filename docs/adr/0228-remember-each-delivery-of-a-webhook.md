# 0228. Remember each delivery of a webhook as a unique key that outlives its job, until that job is dead

- Status: accepted
- Date: 2027-01-01
- Amends [0039](0039-delete-rows-past-their-retention-period.md): the hourly sweep deletes expired keys too
- Amends [0086](0086-let-a-job-be-unique-by-a-key.md): a key may stand for a webhook's delivery, and then stays once its job has ended; and expired keys are swept, which that record left for later

## Context

A sender sends the same webhook again where the answer was lost or came too late, and where a person asks it to. Two of the same may reach two instances at the same moment. Each delivery is to queue one job ([ADR 0227](0227-take-webhooks-from-other-systems.md)).

**What names a delivery.** A name has to be the same each time, and another for every other delivery. Where it is not signed, whoever has recorded a request can send it under another name.

GitHub signs the text alone. Its id of the delivery, in `X-GitHub-Delivery`, is not signed, and some of its news says neither which event it is nor when it happened, such as that [somebody joined a team](https://docs.github.com/en/webhooks/webhook-events-and-payloads#membership). Somebody who leaves the team and joins it again makes the same text twice.

1. The text names it, as #467 had it. A recorded request then counts again only once its delivery is forgotten. But the second time that somebody joins the team is taken for a repeat of the first, and lost, and nobody hears of it.
2. The id names it, as [GitHub advises](https://docs.github.com/en/webhooks/using-webhooks/best-practices-for-using-webhooks). Whoever recorded one request can then send it under the id of another, which counts as taken from then on.
3. Both do.

**Where deliveries are remembered.**

1. In a table of their own. It needs all that [ADR 0086](0086-let-a-job-be-unique-by-a-key.md) settled for unique jobs: two that come at once, one whose job is still being queued, and an instance that stops halfway.
2. On the cache server. A deployment may have none, and one that is full forgets what it likes.
3. In `jobs.unique_keys`, which settles them.

**When one is free again.** Not when its job succeeds. But once its job has died, the same delivery has to work again, since sending it again is what a person at the sender does.

1. The end of each job says what becomes of its delivery. Then the job has to carry that it came from a webhook, through three kinds of queue, and a worker of an earlier release loses it.
2. Whoever gets the delivery again looks whether its job is dead.

## Decision

- **A delivery is named by what its sender signs**, wherever it signs anything:

  | Sender | The name |
  | --- | --- |
  | Standard Webhooks | The header `webhook-id` |
  | GitHub | The SHA-256 of the text, and `X-GitHub-Delivery` (the third way above). Not the signature, which is another for each secret, so that a change of the secret would take a delivery twice |
  | Stripe | The event's `id`, in the text |
  | Slack | `event_id`, in the text |
  | A secret in a header, such as GitLab's older way | The header that the declaration names, such as `Idempotency-Key`. A request without it is refused |
  | A check of the project's own | What that returns |

  Where Stripe's or Slack's text has no such field, or a check of the project's own returns nothing, the SHA-256 of the text names it.
- **It is a unique key whose kind is the webhook**, `incoming-webhook/orders:ParcelNews`, in `jobs.unique_keys`. What is kept of the name is what is kept of any such key: a code that only the jobs module's own key can make ([ADR 0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md)). It is the deployment's own, whichever tenant its job works for.
- **It is taken for a minute while its job is queued, and then kept for 7 days**, or as many as the webhook says, up to 365. If queuing fails, it is free at once, and the sender gets a 5xx. The same delivery that comes meanwhile waits for up to 5 seconds to hear whether the job is queued, and then gets a 5xx as well, never a `repeated` for a job that may not be there.
- **No job frees it.** Whoever finds it taken asks whether the job that holds it is dead, and only then takes it over, for a job of its own. So workers know nothing of webhooks, and the queues and their messages stay as they are.
- **Where the module makes its job unique by a key that another job holds**, that one does the work, and holds the delivery. A dead one does none, though it may still hold its key, as where a worker stopped before it released that: the delivery's own job takes the key over then.
- **The hourly sweep deletes the keys that expired more than a day ago**, 1,000 at a time, those of deliveries and those that no unique job released. A job that waits behind a long backlog may have lost its key only because it is late: within that day it has it back as soon as a worker claims it.

## Consequences

- The same delivery queues nothing while its job waits, runs or is tried again, and once it has succeeded.
- **Whoever recorded a request of GitHub's can have it taken again**, each time under another id, until the secret is changed. To lose what GitHub signed would be worse than to look there once more.
- **A job may still run twice**, as any may. Where the queue took the job and only its answer was lost, the sender hears a 5xx, and sends again.
- **Retry a dead job rather than delete it.** A retried job holds its delivery as before. With a dead job deleted, by an admin or after `JOBS_DEAD_RETENTION_DAYS`, nothing says any more that it died, so its delivery counts as taken until its days end. The same holds for a job that a broker loses.
- **News whose job is unique by a key can be lost**, as any dispatch with such a key can ([ADR 0086](0086-let-a-job-be-unique-by-a-key.md)): while the job that holds it runs, and on SQS and RabbitMQ for up to an hour after a worker stopped between ending that job and freeing its key. Nothing can ask a broker whether it still has a job. The sender hears that its news was taken, so the guide advises against such a key.
- While the queue hangs, the sender's next tries get a 5xx for up to a minute after the first.
- **Costs.** A delivery is two small transactions beside the queuing of its job, and one that came before is one, and a look at the dead jobs. Each one remembered takes 390 bytes with its indexes, measured on 2027-01-01 with 200,000 in Postgres 16: one a second, for 7 days, is 236 MB. Deleting 1,000 of them took 3 ms.
- One migration adds an index, without a lock that stops writes. An earlier release that still runs beside this one neither reads nor deletes these keys.
- **For a project:** `UniqueKeys` has `delete_expired_before` and `DeadJobRepository` has `is_dead`, for an adapter of its own.
