# 0248. Answer 503 while the database is busy

- Status: accepted
- Date: 2027-01-02
- Amends [0006](0006-one-error-model.md): an internal error that says that a wait for a database or for the job queue was given up is answered with 503 `request.server_busy`, and logged as no `ERROR`
- Amends [0111](0111-give-each-graphql-operation-a-span-and-a-duration.md): what the server fails over GraphQL has one more `error.type`, `request.server_busy`
- Amends [0231](0231-keep-the-list-of-revoked-tokens-in-postgres-without-a-cache-server.md): while Postgres does not answer, no token gets in, as before, but the request fails with that 503

## Context

A request that finds every connection to the database in use waits 5 seconds for one. Then it got 500 `internal`, as if something were broken (#601). On 2027-01-02, on servers with pools of 4 connections, another session locked one of three tables at a time, while one of each of 58 kinds of requests came at once: 101 of 174 answers were a 500, and the log had 113 lines at `ERROR`.

- **The client** could not tell whether another try would help, nor when.
- **Whoever is on call** could not tell a busy minute from a broken release. Each such request was an `ERROR`, and with Sentry an event.

The error starts in an adapter, as sqlx's `PoolTimedOut`. Over 300 places in the modules, and each adapter of a project, turn what sqlx gives them into `AppError::internal`. The layers above must not know sqlx, and `web`, which turns an `AppError` into an answer, depends on `kernel` alone.

Alternatives:

- **A kind of its own, `ErrorKind::Unavailable`**, as #601 proposed, which each adapter makes of sqlx's errors with one function. All of those places would change, and those of each project. One that is left out answers 500 as before. And what asks today for `ErrorKind::Internal`, as what tries a job again does, would have to ask for both.
- **Have `web` look for sqlx's errors.** It would need sqlx, or `platform`, which [the dependency rule](../architecture.md#the-dependency-rule) keeps from it.
- **Set once, for the process, what tells a busy database.** A job's error would be sorted too, and its try has to end as a failure. Tests run many programs in one process.
- **Try again in the server.** The request has waited for 5 seconds by then, and its next wait would only make the queue longer.

## Decision

- **The error's causes tell that the database is busy** ([platform::busy](../../shared/platform/src/busy.rs)):
  - sqlx waited for a connection in vain (`PoolTimedOut`);
  - Postgres ended a statement that waited too long for a lock (SQLSTATE 55P03), or that took too long or was cancelled (57014);
  - code of Bento's, or of a project's, gave up on a database or on the job queue after a limit of its own, and says so with `platform::busy::OutOfTime`.

  Nothing else is busy: no connection that breaks, no deadlock, and nothing that Postgres refuses, such as a table that is missing. Those stay a 500 and an `ERROR`.
- **They are asked where the error becomes an answer, and only within a request.** A middleware of [framework](../../framework/src/busy.rs) gives each request what tells them apart, and `web` asks it in `ApiError` and in `graphql_error`. So no port, no use case and no adapter changes, a project's own included. In a job, in a command and in a route that a program adds with `Bento::router`, an internal error is what it was.
- **The answer is a 503 with a code of its own, `request.server_busy`**: a problem over REST; over GraphQL an error with `SERVICE_UNAVAILABLE` and that reason; at the token endpoint OAuth's `temporarily_unavailable`.
- **Only what wrote nothing is told to come again**, as [ADR 0154](0154-limit-what-large-answers-take.md) has it, in 5 seconds. Over REST, a `GET` has `Retry-After`, as has any request whose access token could not be checked, since it had not begun. Over GraphQL, the errors of an operation in which no mutation began have `retryAfter`. Any other request may have saved something before it met the wait, as one that runs out of time may. Its answer says so, and names no time.
- **The log has one `WARN` for each server, every 5 seconds at most**, with how many requests met it, the pools that were full, by the names of their variables, and the cause of the first. There is no `ERROR`, and so no event in Sentry. In the metrics, each is a 503 of its route, and a GraphQL operation that failed so has `request.server_busy` as its `error.type`.

## Consequences

- Nothing changes for a client that treats each 5xx alike.
- **No 500 was left in the same trial**, with each of the 42 tables locked in turn: 639 problems and 71 GraphQL errors said `request.server_busy`, and 31 answers of the token endpoint `temporarily_unavailable`.
- **A database that refuses connections, or gives no answer, is answered the same way.** sqlx tries again until the 5 seconds are over, and its error is the same. One whose name does not resolve, or whose certificate does not pass, is a 500 at once, as before. `/health/ready` answers 503 in all of these cases. The `WARN` names no full pool then, unless requests hold each of a pool's places while they try to connect.
- **An alert on `ERROR`s, or on new issues in Sentry, no longer says that the database is gone or busy.** One on the share of 5xx does, and one on readiness.
- **What is always too slow is a 503 too**: a statement that never ends within a role's `statement_timeout`. Bento sets none for its statements, but for a few short ones. The `WARN` has Postgres's words.
- **The time to wait is a guess**, as long as most of those requests had waited. Nothing makes a client's next try find a connection.
- **A proxy that sends a request again by itself after a 503** now does so here too, as Istio does by default [before 1.24](https://istio.io/latest/news/releases/1.24.x/announcing-1.24/change-notes). It should only for a `GET`, as with `request.timeout`: else what was saved before the wait may be saved twice.
- **An adapter with a limit of its own has to say that it gave up**, with `OutOfTime`, or its caller gets a 500. A route that answers in a form of its own asks `web::is_busy`, as the token endpoint does.
- A cache server, a blob store or a mail server that does not answer is no part of this, nor is a broker that refuses a job: what they fail is a 500, as before.
- How long a request waits, and how many may, stay as they were.
