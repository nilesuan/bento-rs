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
| `notifications` | Emails addressed to them, pending or sent; earlier builds knew recipients by address only |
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
- **The job** (`EraseUserData`) deletes the account if it is still there, then asks each module's `UserEraser` to erase what it holds, in the order `server` gives (`erasers` in `server/src/modules.rs`): identity, access, features, orders, files, notifications. It takes every step, even after one fails, the account's deletion included, so that one store that is down holds up no other: while the users database does not answer, the modules still erase what they hold. Account deletion gets 15 seconds. Each module has an equal share of half the try's 60 seconds, and one that takes longer fails, as one that does not answer does. If any step failed, the try fails with an internal error that names it, and the next try takes every step again. The kind is tried 20 times rather than 10, which outlasts an outage of six to twelve hours, then waits as a dead job for an admin to retry.
- **The job runs twice.** Some already authenticated requests can still write, such as an order past its customer check or an admin changing a rollout. The job runs again after these requests end:
  - the first pass runs at once. Once every step has succeeded, it queues the last pass, the same job due a minute after the longest a request or a try of a job may run: `APP_REQUEST_TIMEOUT_SECS`, 30 seconds by default, or the longest timeout of a kind of job, 60 seconds for every kind in the template, whichever is longer. With the defaults, two minutes;
  - by then, every request and every try that began before the first pass's identity step has ended: the timeout drops a request that runs longer, and the worker stops a try at its kind's timeout. Since that step, the user's tokens are refused, so nothing new begins in their name. The minute is for a write that a request sent to its database before the timeout dropped it, and for clocks that differ a little between instances;
  - the last pass takes the same steps, and erases what was written in the meantime. Its success ends the erasure, and it queues nothing more.
- **Each eraser** runs as the system, with no actor: the deletion was authorized. It is idempotent, runs at least twice, needs only the id, the address and `until` (`kernel::ErasedUser`), and returns `Internal` for what may pass.
  - **identity** revokes the principal first. It keeps revocation for the maximum access-token lifetime plus the full request timeout and a minute of clock margin, covering tokens a refresh already in flight could still issue, even if the final pass never runs. It then deletes sessions, link tokens, credentials and provider links. Session issuance and password-reset writes hold a live-account permit until their writes finish; deletion waits for the permit.
  - **access** deletes the user's role assignments, group memberships and attached policies (`AccessGrants::forget`, which deleting a service account already used).
  - **features** takes the user out of every rollout that names them; the rollout records that the system changed it.
  - **orders** deletes the customer's orders, whatever their status. A project whose orders must be kept, for its accounts, keeps them without what names the customer instead.
  - **files** checks the owner on the writer after storing an upload and holds the account through record insertion. If deletion won, it discards the unreferenced content. Its eraser deletes each record and queues a `files:DeleteContent` job for its content, as deleting one file does, 100 files at a time: if there are more, it first queues a `files:EraseOwnerFiles` job, so a timeout cannot strand the remaining files. That job deletes the next 100 and queues itself again while any are left. Those jobs are the files module's own: the erasure can end while they wait, and one that dies waits for an admin, with what it had left to delete.
  - **notifications** deletes the user's emails, pending, sent or failed, so that none still waiting is sent: those about their account, whenever they were queued and to whatever address, and those to their address, in any letter case, that are about no account and were queued until `until`. A module that queues an email says which account it is about, if any, in a new column, `account_id`: identity does, in every email it sends. `until` is, on the first pass, the time the request read before it found the account; on the last, the time the last pass was due. Someone may sign up again with the address meanwhile, or an admin may retry a dead job days later: emails tagged with the new account are kept, and only one about no account, queued between the deletion and the last pass, goes with the old user's. During a rollout, earlier builds queue untagged verification and reset emails. If a new account reuses the address, any such email queued before the last pass is due can be erased. Delete users only after every earlier build has stopped serving. Two new indexes find them, `notifications_account_idx` on `account_id`, where it is set, and `notifications_recipient_idx` on `lower(recipient)`. A worker that claimed an email checks that it is still there, and still its claim and holds the row lock through the send. Erasure waits for an admitted send; a deleted row cannot start another.
  - **jobs** has no eraser. Payloads hold no personal data, except the erasure job's own address, which goes with the job when it is done, or with the dead job when an admin retries or deletes it.
- **Identity goes first**, so that the user's tokens stop before the rest is erased, and what they do with a token in the meantime is erased by the steps that follow, or by the last pass. No eraser reads another module's data. If identity's step fails, the other steps still run, and the try fails: no last pass is queued, and a token that still works can write after the other steps. The next try erases that; a job that dies leaves it until an admin retries the job.
- **Access history.** The template keeps no record of who changed access ([KI-15](../product/known-issues.md)). A project that needs this evidence must implement an audit record and define its retention and erasure policy before relying on it.
- **Behind an identity provider** (`AUTH_PROVIDER=oidc`), this server cannot stop the provider's tokens. A good token of a deleted user is a first call again: it makes the account again, with the same id. Once the erasure has ended, that account is empty; until then, it finds what the erasure has not reached yet, such as its roles while the access module's step has not succeeded. So a user is deleted at the provider first, and here once the last token it gave them has expired ([guide](../guides/use-an-identity-provider.md#delete-a-user)). A request that passed its check of that token just before it expired can still make the account again after the deletion: it has ended when the last pass runs, which deletes the account again, and what the request wrote.
- **Logs** name the user by id, and failing modules by name; never the address.

## Consequences

- One request erases a user. A project's own module that keeps users' data must add an eraser and list it in `erasers`, or that data stays: nothing checks it ([add a module](../guides/add-a-module.md#6-erase-a-deleted-users-data)).
- Erasing cannot be undone. The account goes at once; the rest within seconds, while the worker runs, and what was still being written two minutes later, with the default timeouts.
- Until identity's step has succeeded, the user's access tokens still work, for at most their lifetime: a few seconds when the worker is idle, longer when jobs are backed up or the list of revoked tokens does not answer. Their account is gone, so most of what they ask is not found, and the last pass erases what they write.
- The bound holds only where the server is configured as it assumes. Every instance has the same `APP_REQUEST_TIMEOUT_SECS`, or none a longer one than the instance that runs the job. Every instance refuses a revoked token, which needs a cache server that they share ([ADR 0026](0026-revoke-access-tokens.md)): an instance that keeps its own list lets the user's tokens in until they expire, and what they write then is not erased. And no job writes about a user after the bound: a job that was queued before the deletion and runs after the last pass, waiting or retried, writes when the erasure has ended. The template's jobs only delete; a project's job that writes about a user checks that the user still exists.
- The later the first pass succeeds, the later the last: while a module does not answer, or when an admin retries a dead job, an email to the address that is about no account, queued for someone who signed up again with it, goes with the old user's until the last pass is due. Once all earlier builds have stopped, every identity email the template queues is tagged with its account.
- An email that has already been sent is outside the outbox and cannot be recalled.
- A module's step must fit in its share of a try, 5 seconds with the template's six modules: one that always takes longer fails every try, and the job dies after the 20th. A module with much to erase does it in jobs of its own, as files does.
- A dead erasure job keeps the user's address in its payload, which admins can read, until an admin retries it, as they should, or deletes it.
- Not erased: what is outside this server, such as backups, emails in mailboxes and the email provider's records, logs and telemetry, and the account at an identity provider; a rollout that a deleted admin changed last still records their id (`updated_by`); and an entry in the cache of customers that exist, which expires within ten minutes.

- With `AUTH_PROVIDER=oidc`, an admin who deletes a user before their tokens expire brings them back at their next call: with what the erasure has not reached yet until it ends, and empty after.
