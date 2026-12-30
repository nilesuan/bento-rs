# 0021. Let jobs wait in RabbitMQ 4.4 or later, in a quorum queue

- Status: accepted
- Date: 2026-12-05
- Amended by [0112](0112-measure-the-backlogs-of-jobs-and-of-email.md): the connection that takes jobs opens at the first claim or the first count, so an instance that runs no worker has it too while it exports metrics, and each count has a channel of its own on it
- Amended by [0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md): a message holds what its job carries, and why it failed, encrypted

## Context

[ADR 0020](0020-jobs-on-sqs.md) narrowed what the `JobQueue` port promises to what a broker keeps, and added SQS. RabbitMQ is the other broker asked for. An adapter has to make up for more of what it lacks:

- **No lease.** A message handed out stays with the channel that took it until that channel acknowledges it, rejects it or closes. Nothing brings it back after a time but the consumer timeout, 30 minutes by default, past which RabbitMQ closes the channel.
- **Counting tries.** Only quorum queues count how often they have had a message back. Their `x-acquired-count` header counts every time. Their `x-delivery-count` counts only failures: from 4.3 on, a reject or the close of the channel that held the message, but neither a nack nor a consumer timeout ([4.3.0 release notes](https://github.com/rabbitmq/rabbitmq-server/blob/main/release-notes/4.3.0.md), [quorum queues](https://www.rabbitmq.com/docs/quorum-queues)).
- **Waiting.** Until 4.4, RabbitMQ could not hold one message until a time. From 4.4 on, any quorum queue keeps a message until the time in its `x-opt-delivery-time` header, in milliseconds since the Unix epoch, with no plugin or queue argument ([RabbitMQ 4.4](https://www.rabbitmq.com/blog/2026/10/20/rabbitmq-4.4-release)).
- **A delivery limit.** From 4.0 on, a quorum queue drops a message once its `x-delivery-count` passes 20, or dead-letters it if it has a dead-letter exchange, unless a policy sets another limit.

Alternatives:

- **Wait queues, for brokers before 4.4.** A queue for each power of two seconds, whose message TTL dead-letters into the jobs queue, and a job sent through those that add up to its wait. It works on 3.x, but costs a dozen or more quorum queues, each with at-least-once dead-lettering to set up, a message for each step of a wait, and waits rounded to the second.
- **The delayed-message exchange plugin.** It is no longer maintained, and kept its messages on one node, in Mnesia ([its repository](https://github.com/rabbitmq/rabbitmq-delayed-message-exchange)).
- **Delayed retry**, from 4.3. A quorum queue holds a message it gets back for a time that grows with the message's delivery count. A job's wait is its own, though, and a message given back cannot carry the error of its try.
- **A consumer** (`basic.consume`) instead of `basic.get`. It is faster under load, but it holds messages before any worker wants them. A worker that stops would then have a try counted for each message held for it.
- **Counting tries with `x-delivery-count`.** It leaves out consumer timeouts, so a job whose tries all outlast the consumer timeout would come back forever.
- **amqprs** instead of lapin. It is lighter, but it reports publisher confirms through callbacks, while lapin gives a future for each message sent.

## Decision

- **`JOBS_QUEUE=rabbitmq`** puts jobs in a durable quorum queue, `JOBS_RABBITMQ_QUEUE` (`bento-jobs` by default), on the broker at `JOBS_RABBITMQ_URL`. The server declares the queue when it starts, unless it exists, with its type alone. A queue of that name of another type stops it from starting. So does one with arguments, since RabbitMQ refuses to declare a queue again with arguments other than those it has: a delivery limit, a dead-letter exchange or a consumer timeout for it comes from a policy. RabbitMQ 4.4 or later is needed.
- **The adapter, `RabbitJobQueue`**, is built on lapin:
  - **Messages:** each job is a persistent message with the same JSON body as on SQS: the job, and the tries made before it was sent. RabbitMQ's `x-acquired-count` adds the tries since: each time it had the message back.
  - **Waiting:** a job due later is sent with its time in `x-opt-delivery-time`.
  - **Claims** take messages one at a time with `basic.get`, and hold each, unacknowledged, for its lease. When a lease runs out, a timer in the worker's process rejects the message. RabbitMQ counts the try and hands the job out again. A worker that stops gives back all it held when its connection closes, and those tries count too.
  - **Completing** acknowledges the message. **Giving a job back** sends it again, with its tries, its error and its time, then acknowledges the message it came in. If sending fails, or the broker has not confirmed it when the lease runs out, opening a connection included, the message stays held for the rest of its lease, as a row does on Postgres, and goes back when it ends. A copy that the broker confirms after that runs too. If the message's channel closed while the copy was sent, the job runs twice, which is logged.
  - **A late worker** finds its lease gone, and what it does changes nothing. A worker whose channel closed finds its jobs back in the queue already: giving one back is then an error, rather than a second copy.
  - **Confirms:** every message is sent `mandatory`, and confirmed by the broker before the call that sent it returns.
  - **Early jobs:** a job handed out before its time by the server's clock is sent again, with the tries RabbitMQ counted, and the claim ends. That happens when the broker's clock runs ahead of the server's, or when the broker is older than 4.4. It is logged as a warning when the job is more than a second early.
  - **Foreign messages:** a message that holds no job is logged and rejected, to the queue's dead-letter exchange if a policy gives it one.
  - **Connections:** one to send jobs and one to take them, each with one channel, for each server. A broker short of memory or disk blocks every connection that publishes, and reads nothing more from it: on one connection, the workers could not acknowledge or take jobs, and empty the queue, until the alarm cleared. The one that takes jobs opens at the first claim. When a channel closes, the next call on it opens another.
- **The contract** runs against RabbitMQ 4.4.1, in `docker-compose.yml` and in CI. Each check gets a queue of its own, deleted when it ends.

## Consequences

- Jobs can wait in RabbitMQ with no change to modules, handlers, the worker or the admin API.
- RabbitMQ 4.4 came out in October 2026, and a managed broker may not offer it yet.
- lapin does not expose the broker's version, so an older broker is not refused at startup. No job runs early even then, but each job that waits goes round the queue until its time, and the warnings say why.
- Leases live in the worker's process. A worker that stops gives back every job it held, with the try counted, as on SQS.
- The queue's delivery limit must stay higher than the most tries of any kind of job, as SQS's `maxReceiveCount` must. A job that died while the dead jobs' database was down stays in the queue and comes back, which also counts. What the queue drops reaches admins only through its dead-letter exchange, which must dead-letter `at-least-once`.
- The longest lease, which is the longest timeout of any kind of job plus a minute, must end before the broker's consumer timeout. Past it, RabbitMQ closes the worker's channel, and every job held on it runs again, perhaps while it still runs.
- Every time RabbitMQ has a job back counts as a try. That includes a claim that failed and gave back what it took, which costs those jobs a try that never began.
- Claims poll with `basic.get`, which RabbitMQ calls very inefficient next to a consumer ([polling](https://www.rabbitmq.com/docs/consumers#polling)). At about one claim a second from each idle worker, the cost is small.
- lapin adds 39 crates to the build.
