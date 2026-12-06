# 0042. Erase a deleted user in every module, through a port each module implements and one job that runs them all

- Status: accepted
- Date: 2026-12-06

## Context

Nothing deleted a user. A request to erase someone's data needed SQL in each module's schema, and in the blob store ([KI-16](../product/known-issues.md)). A user's data is spread across every module that refers to them, and no foreign key crosses modules ([rule 4](../../AGENTS.md#rules)):

| Module | What it holds about a user |
| --- | --- |
| `users` | The account: id, address, name |
| `identity` | The credential, sessions (refresh tokens), email-link tokens, links to a provider's identities; their access tokens are checked without a lookup ([ADR 0026](0026-revoke-access-tokens.md)) |
| `access` | Roles given to them, the groups they are in, policies attached to them |
| `features` | Rollouts that name them |
| `orders` | Their orders |
| `files` | Their files' records, and the contents in the blob store |
| `notifications` | Emails addressed to them, pending or sent; the outbox knew people by address only |
| `jobs` | Payloads, which by the rules hold ids and keys, never personal data |

Modules never depend on each other ([rule 3](../../AGENTS.md#rules)). A module may be down while the others answer, and a module's data may live in a database of its own. Erasing must finish even when a module fails halfway, and no step may need data that another module erased before it.

The options were:

1. **A delete route in each module**, which an admin calls in turn. Nothing makes sure they call them all, or in an order that works.
2. **The users use case calls every module**, through a port of its own and a bridge per module. A module that does not answer fails the request after others have erased their part, and nothing tries again.
3. **Integration events** between modules: not included yet, and a queue of jobs does the same here.
4. **Mark the account deleted, and keep the rest.** Nothing is erased.
5. **A port in the kernel, `UserEraser`, that each module with user data implements, and one job that runs them all.** Like `Authorizer` and `FeatureFlags`, it is what every module offers rather than what one needs: no module depends on another, and `server` collects them.

## Decision

Option 5.

- **Who may.** `DELETE /api/v1/users/{id}` (204) and the `deleteUser` mutation ask for `users:DeleteUser` on the user. No built-in policy allows it, so only admins may, through `AdministratorAccess`. A caller who may read the user gets 403, anyone else 404, as if the user did not exist, and an anonymous caller 401. Users may not delete themselves by default: a stolen access token could then erase an account and everything in it, for good. A project that lets them attaches a policy to `authenticated`, after it has added a fresh sign-in or another confirmation in front of the route:

  ```json
  {
    "Version": "2012-10-17",
    "Statement": [
      {
        "Sid": "DeleteYourself",
        "Effect": "Allow",
        "Action": "users:DeleteUser",
        "Resource": "urn:bento::users:user/${principal:Id}"
      }
    ]
  }
  ```

- **The request** (`DeleteUser`) authorizes, reads the time, finds the user, queues a `users:EraseUserData` job with their id, their address and that time, then deletes the account. The time is read before the account is found, so it is no later than the account's deletion, whichever request deletes it. If the job cannot be queued, nothing has changed. If the deletion fails after it was queued, the job deletes the account itself.
- **The job** (`EraseUserData`) deletes the account if it is still there, then asks each module's `UserEraser` to erase what it holds, in the order `server` gives (`erasers` in `server/src/modules.rs`): identity, access, features, orders, files, notifications. It takes every step, even after one fails, the account's deletion included, so that one store that is down holds up no other: while the users database does not answer, the modules still erase what they hold. Each module has an equal share of half the try's 60 seconds, and the account's deletion as long, from the other half; a step that takes longer fails, as one that does not answer does, so that a users database that stalls holds up no module either. If any step failed, the try fails with an internal error that names it, and the next try takes every step again. The kind is tried 20 times rather than 10, which outlasts an outage of six to twelve hours, then waits as a dead job for an admin to retry.
- **The job runs twice.** A request, or a job, that began while the account existed can write for the user after the job has run: an upload storing its content, an order past its check of the customer, a refresh past its check of the account, a password reset that found the account and saves its link, an email on its way to the outbox. None of them looks at the account again, and making every write take a lock that the deletion waits for would tie each module to the users module's database. Instead, what began then ends within a bound, and the job runs again after it:
  - the first pass runs at once. Once every step has succeeded, it queues the last pass, the same job due a minute after the longest a request or a try of a job may run: `APP_REQUEST_TIMEOUT_SECS`, 30 seconds by default, or the longest timeout of a kind of job, 60 seconds for every kind in the template, whichever is longer. With the defaults, two minutes;
  - by then, every request and every try that began before the first pass's identity step has ended: the timeout drops a request that runs longer, and the worker stops a try at its kind's timeout. Since that step, the user's tokens are refused, so nothing new begins in their name. The minute is for a write that a request sent to its database before the timeout dropped it, and for clocks that differ a little between instances;
  - the last pass takes the same steps, and erases what was written in the meantime. Its success ends the erasure, and it queues nothing more.
- **Each eraser** runs as the system, with no actor: the deletion was authorized. It is idempotent, runs at least twice, needs only the id, the address and `until` (`kernel::ErasedUser`), and returns `Internal` for what may pass.
  - **identity** first puts the user on the list of revoked tokens, which refuses every access token issued before ([ADR 0026](0026-revoke-access-tokens.md)), then deletes the refresh tokens, the email-link tokens, the credential and the links to a provider. Refreshing a session already fails once the account is gone (`RefreshSession` asks for it), and signing in finds no account. A refresh, or a reset request, that was past its check of the account can still save a session or a link after the first pass, and following that link sets a password, which signs no one in, since the account is gone: the last pass deletes them. The links go before the password, and a reset checks its link and sets the password in one transaction, so a reset that runs during a pass either finds its link gone, or sets a password that the pass deletes next.
  - **access** deletes the user's role assignments, group memberships and attached policies (`AccessGrants::forget`, which deleting a service account already used).
  - **features** takes the user out of every rollout that names them; the rollout records that the system changed it.
  - **orders** deletes the customer's orders, whatever their status. A project whose orders must be kept, for its accounts, keeps them without what names the customer instead.
  - **files** deletes each record and queues a `files:DeleteContent` job for its content, as deleting one file does, 100 files at a time: if there are more, it first queues a `files:EraseOwnerFiles` job, so that a step cut short at the end of its share still leaves the rest to it. That job deletes the next 100, then queues itself again while any are left. Those jobs are the files module's own: the erasure can end while they wait, and one that dies waits for an admin, with what it had left to delete.
  - **notifications** deletes the user's emails, pending, sent or failed, so that none still waiting is sent: those about their account, whenever they were queued and to whatever address, and those to their address, in any letter case, that are about no account and were queued until `until`. A module that queues an email says which account it is about, if any, in a new column, `account_id`: identity does, in every email it sends. `until` is, on the first pass, the time the request read before it found the account; on the last, the time the last pass was due. Someone may sign up again with the address meanwhile, or an admin may retry a dead job days later: the new account's emails are about it, so no pass erases them, and only one about no account, queued between the deletion and the last pass, goes with the old user's. While an earlier build still serves, as during a rollout, the emails it queues are about no account, the new account's included (below). Two new indexes find them, `notifications_account_idx` on `account_id`, where it is set, and `notifications_recipient_idx` on `lower(recipient)`. A worker that claimed an email takes the row's lock right before it sends it, checks that the email is still there, and still its claim, and keeps the lock until the send has ended (`hold_claimed`): a pass that comes meanwhile waits for the send, so that once a pass has returned, no email that it deleted is being sent, or starts to be.
  - **jobs** has no eraser. Payloads hold no personal data, except the erasure job's own address, which goes with the job when it is done, or with the dead job when an admin retries or deletes it.
- **Identity goes first**, so that the user's tokens stop before the rest is erased, and what they do with a token in the meantime is erased by the steps that follow, or by the last pass. No eraser reads another module's data. If identity's step fails, the other steps still run, and the try fails: no last pass is queued, and a token that still works can write after the other steps. The next try erases that; a job that dies leaves it until an admin retries the job.
- **Records of who changed access are kept**: a record of who gave a role, attached a policy or rotated a secret, and to whom, such as the one [KI-15](../product/known-issues.md) calls for. The template keeps none yet: this decides what becomes of one that a project, or the template, adds. It is the evidence of who held which permissions, and when, which an investigation, or a dispute about what the user did, needs after they are gone; data protection law commonly lets such evidence be kept for legal claims and obligations, which each project confirms with its own advice. It holds only ids and resource names, never an address or a name, and once the account is gone no table here turns the user's id back into a person. An eraser deletes the user's live grants, never that record of them. A project that must remove the record too, or after a period, does so in its own eraser or a retention job, and says which in its privacy notice.
- **Behind an identity provider** (`AUTH_PROVIDER=oidc`), this server cannot stop the provider's tokens. A good token of a deleted user is a first call again: it makes the account again, with the same id. Once the erasure has ended, that account is empty; until then, it finds what the erasure has not reached yet, such as its roles while the access module's step has not succeeded. So a user is deleted at the provider first, and here once the last token it gave them has expired ([guide](../guides/use-an-identity-provider.md#delete-a-user)). A request that passed its check of that token just before it expired can still make the account again after the deletion: it has ended when the last pass runs, which deletes the account again, and what the request wrote.
- **Logs** name the user by id, and failing modules by name; never the address.

## Consequences

- One request erases a user. A project's own module that keeps users' data must add an eraser and list it in `erasers`, or that data stays: nothing checks it ([add a module](../guides/add-a-module.md#6-erase-a-deleted-users-data)).
- Erasing cannot be undone. The account goes at once; the rest within seconds, while the worker runs, and what was still being written two minutes later, with the default timeouts.
- Until identity's step has succeeded, the user's access tokens still work, for at most their lifetime: a few seconds when the worker is idle, longer when jobs are backed up or the list of revoked tokens does not answer. Their account is gone, so most of what they ask is not found, and the last pass erases what they write.
- The bound holds only where the server is configured as it assumes. Every instance has the same `APP_REQUEST_TIMEOUT_SECS`, or none a longer one than the instance that runs the job. Every instance refuses a revoked token, which needs a cache server that they share ([ADR 0026](0026-revoke-access-tokens.md)): an instance that keeps its own list lets the user's tokens in until they expire, and what they write then is not erased. And no job writes about a user after the bound: a job that was queued before the deletion and runs after the last pass, waiting or retried, writes when the erasure has ended. The template's jobs only delete; a project's job that writes about a user checks that the user still exists.
- A worker keeps a connection, and the row of the email it is sending, for as long as each send takes, up to its deadline. An erasure of that email waits as long: past its share of the try, it fails the try, and the email, sent by then, is deleted by the next try at the latest.
- The later the first pass succeeds, the later the last: while a module does not answer, or when an admin retries a dead job, an email to the address that is about no account, queued for someone who signed up again with it, goes with the old user's until the last pass is due. Every email the template sends is about its account, so this concerns only a project's own emails that name none, once no earlier build serves. While one does, as during the rollout of the release that brings this, it queues identity's verification and reset emails with no account: a new account that signs up with a deleted user's address before that user's last pass is due, two minutes after the deletion with the default timeouts, can lose such an email, which the last pass erases with the old user's. To avoid it, delete users only once no earlier build serves.
- An email that a request still running queued after the first pass is about the deleted account, and is sent to its address if the worker gets to it before the last pass deletes it. A link in it works until then: a reset link sets a password that signs no one in, and that the last pass deletes.
- A module's step must fit in its share of a try, 5 seconds with the template's six modules: one that always takes longer fails every try, and the job dies after the 20th. A module with much to erase does it in jobs of its own, as files does.
- A dead erasure job keeps the user's address in its payload, which admins can read, until an admin retries it, as they should, or deletes it.
- Not erased: what is outside this server, such as backups, emails in mailboxes and the email provider's records, logs and telemetry, and the account at an identity provider; a rollout that a deleted admin changed last still records their id (`updated_by`); and an entry in the cache of customers that exist, which expires within ten minutes.
- A kept record of access changes still names the user by id. That id is personal data as long as anything can link it to them: a backup, the logs, and behind an identity provider the provider itself, since the id is derived from the issuer and the subject, which anyone who knows them can derive again.
- With `AUTH_PROVIDER=oidc`, an admin who deletes a user before their tokens expire brings them back at their next call: with what the erasure has not reached yet until it ends, and empty after.
