# 0146. Do the same for every address that asks for a password reset

- Status: accepted
- Date: 2026-12-26
- Amends [0008](0008-identity-module.md), [0042](0042-erase-a-user-in-every-module.md) and [0103](0103-send-email-through-jobs.md)

## Context

A request for a password reset answers 202 whether or not the address has an account, so that nobody can find out from it who has one ([ADR 0008](0008-identity-module.md)). What it did before it answered told all the same. For an address with an account it made a link, saved it, wrote the email and saved that. For any other it did nothing.

- **How long it took told.** With the server and Postgres on one machine that did nothing else, a request took 3.0 ms for an address with an account, and 1.1 ms for any other (medians of 2,000 each). The time of a single request told which in 99 of 100 cases.
- **So did a store that failed.** While the notifications module's database was down, one with an account got 500, and any other 202.

[ADR 0103](0103-send-email-through-jobs.md) had taken away one such difference, the wait for the job queue. Aikido's scan of the code found what was left, on 2026-12-25.

Alternatives:

- **Queue the address as it was typed, and look it up in the job.** Then the request would not even look, and nothing at all would be left to time. But whatever anyone types would wait in the queue in clear, and for 90 days in a dead job, which admins read: addresses of people who have no account here, and whatever else is typed into that field.
- **Queue a job only for an address with an account, without waiting for the queue** (`Jobs::enqueue_without_waiting`). A process that is killed loses the job, and nothing would look for it, as the sweeper does for an email that has none. And a request that queues one still does more than one that does not.
- **Answer after a fixed time.** What takes longer than that, as on a busy server, tells again, and each request would hold its place for that long.
- **Do the same work for nobody:** save a link that no user has, and an email to no one. Whoever changes one path would have to change the other too, and the tables would fill with rows that mean nothing.

## Decision

- **The request looks the address up, queues one job, waits for the queue, and answers.** It does so for every address. The job, `identity:SendPasswordReset`, carries an id and nothing else: the account's, or a new one that no user has. So the queue takes as many bytes for each, and holds no address.
- **The job does what only an account takes.** It finds the account by its id, makes the link, saves the link's hash, and gives the email to the outbox, for the address that the account has as the job runs. Where no user has the id, it ends.
- **If the queue does not take the job, the request fails, for every address alike.** It waits as long as whatever else queues a job, 6 seconds at most.
- **Behind an identity provider the kind keeps a handler, which sends nothing.** A job left from before the project moved there ends, rather than die.

The code is `RequestPasswordReset` and `SendPasswordReset`, in [password_reset.rs](../../modules/identity/application/src/password_reset.rs).

## Consequences

- **A request takes as long for one address as for any other:** 2.27 ms with an account and 2.23 ms without, on the same machine. The time of a single request told which in 52 of 100 cases, where a guess gets 50. The time of the request that came next told nothing either. And while the notifications module's database is down, both get 202.
- **What is left** is the lookup, which reads one row for an address that has an account, and none for any other. It runs the same statements for both, also since addresses are encrypted ([ADR 0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md)). The limits hold how often one caller may try: 10 requests in 15 minutes from one address, and 3 for one email, by default ([ADR 0038](0038-limit-attempts.md)).
- **Sign-up still tells,** with `users.email_taken`, as ADR 0008 accepts. So this helps most where a project has closed sign-up, or made it answer alike.
- **A request for a reset needs the queue.** While the queue does not answer, the request gets 500, where the email used to wait in the outbox. If the queue took the job after all, the email comes all the same.
- **Whoever runs the workers writes the email.** A `bento work` that runs apart needs `APP_WEB_URL`, and a project's own `IdentityMailer`, as `serve` does. Without the setting, its links lead to `http://localhost:3000`, and nothing warns of it.
- **A change of the password does not stop a reset that still waits in the queue.** The change deletes the links that are about by then ([ADR 0155](0155-let-users-change-their-own-password-by-a-default-policy.md)). The job makes its own later, as another request would, for whoever reads the user's email.
- A link works for an hour from the try of the job that made it, however long the job had waited. The job is tried 10 times, over up to 2 hours. A job that runs twice, as any may, sends two links, and each works.
- A job that dies holds an id, and neither an address nor a link. The user asks again, so it can be deleted.
- Anyone may have the service queue a job, within the limits, for an address that nobody has. The job costs one lookup.
- **During a rollout,** a worker of an earlier release passes the job over, for one that knows it ([ADR 0040](0040-leave-a-newer-releases-jobs-and-built-ins.md)). So what is asked of a new `serve` waits for a new worker, and goes out within 5 minutes of its start as a rule. If none comes within a day, as after a rollback, the job dies.
- **Not every job of Bento's only deletes any more,** as ADR 0042 says. This one writes a link and an email for a user. Each try looks the user up first, and the erasure's last pass waits until a try that had found them has ended. So nothing of theirs is written after it.
- `identity_application::job_handlers` takes the reset's handler too, or `None` behind an identity provider.
