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
| `notifications` | Emails addressed to them, pending or sent; the outbox knows people by address only |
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

- **The request** (`DeleteUser`) authorizes, finds the user, queues a `users:EraseUserData` job with their id, their address and the time, then deletes the account. If the job cannot be queued, nothing has changed. If the deletion fails after it was queued, the job deletes the account itself.
- **The job** (`EraseUserData`) deletes the account if it is still there, then asks each module's `UserEraser` to erase what it holds, in the order `server` gives (`erasers` in `server/src/modules.rs`): identity, access, features, orders, files, notifications. If deleting the account fails, the attempt stops before any eraser runs. A users database outage lasting all 20 attempts leaves module data in place until an admin retries the dead job. Once the account deletion succeeds, it asks every module, even after one fails, so that one module that is down holds up no other. If any failed, the try fails with an internal error that names those modules, and the next try asks every module again. The kind is tried 20 times rather than 10, which outlasts an outage of six to twelve hours, then waits as a dead job for an admin to retry.
- **Each eraser** runs as the system, with no actor: the deletion was authorized. It is idempotent, needs only the id, the address and when the account was deleted (`kernel::ErasedUser`), and returns `Internal` for what may pass.
  - **identity** first puts the user on the list of revoked tokens, which refuses every access token issued before ([ADR 0026](0026-revoke-access-tokens.md)), then deletes the credential, the refresh tokens, the email-link tokens and the links to a provider. Refreshing a session already fails once the account is gone (`RefreshSession` asks for it), and signing in finds no account.
  - **access** deletes the user's role assignments, group memberships and attached policies (`AccessGrants::forget`, which deleting a service account already used).
  - **features** takes the user out of every rollout that names them; the rollout records that the system changed it.
  - **orders** deletes the customer's orders, whatever their status. A project whose orders must be kept, for its accounts, keeps them without what names the customer instead.
  - **files** deletes each record and queues a `files:DeleteContent` job for its content, in batches of 100, as deleting one file does.
  - **notifications** deletes every email addressed to the user's address, in any letter case, pending or sent, so that none still waiting is sent. Identity queues mail under a live-account permit and tags it with the account id. Only untagged mail uses the address and time cutoff. Delivery holds a guard on each claimed message while sending: deletion waits for an active send, and a deleted claim cannot start a send. A new index, `notifications_recipient_idx` on `lower(recipient)`, finds them.
  - **jobs** has no eraser. Payloads hold no personal data, except the erasure job's own address, which goes with the job when it is done, or with the dead job when an admin retries or deletes it.
- **Identity goes first**, so a successful revocation stops new local authentication before the remaining erasers run. If the revocation list is unavailable, those erasers still run. No eraser reads another module's data.
- **Records of who changed access are kept**: a record of who gave a role, attached a policy or rotated a secret, and to whom, such as the one [KI-15](../product/known-issues.md) calls for. It is the evidence of who held which permissions, and when, which an investigation, or a dispute about what the user did, needs after they are gone; data protection law commonly lets such evidence be kept for legal claims and obligations, which each project confirms with its own advice. It holds only ids and resource names, never an address or a name, and once the account is gone no table here turns the user's id back into a person. An eraser deletes the user's live grants, never that record of them. A project that must remove the record too, or after a period, does so in its own eraser or a retention job, and says which in its privacy notice.
- **Behind an identity provider** (`AUTH_PROVIDER=oidc`), this server cannot stop the provider's tokens. A good token of a deleted user is a first call again: it makes them a new account, with the same id. So a user is deleted at the provider first, and here once the last token it gave them has expired ([guide](../guides/use-an-identity-provider.md#delete-a-user)).
- **Logs** name the user by id, and failing modules by name; never the address.

## Consequences

- One request erases a user. A project's own module that keeps users' data must add an eraser and list it in `erasers`, or that data stays: nothing checks it ([add a module](../guides/add-a-module.md#6-erase-a-deleted-users-data)).
- Erasing cannot be undone. The account goes at once; the rest within seconds, while the worker runs.
- Until the job's first step, the user's access tokens still work, for at most their lifetime: a few seconds when the worker is idle, longer when jobs are backed up or the list of revoked tokens does not answer. Their account is gone, so most of what they ask is not found, but if identity could not revoke their tokens, they can still write after another eraser has finished. A later attempt can remove those writes; if the job dies, an admin must retry it. A request that was already past authentication when identity's step ran can still write until its timeout, after the later steps ran; that is left behind.
- A dead erasure job keeps the user's address in its payload, which admins can read, until an admin retries it, as they should, or deletes it.
- Not erased: what is outside this server, such as backups, emails in mailboxes and the email provider's records, logs and telemetry, and the account at an identity provider; a rollout that a deleted admin changed last still records their id (`updated_by`); and an entry in the cache of customers that exist, which expires within ten minutes.
- A kept record of access changes still names the user by id. That id is personal data as long as anything can link it to them: a backup, the logs, and behind an identity provider the provider itself, since the id is derived from the issuer and the subject, which anyone who knows them can derive again.
- With `AUTH_PROVIDER=oidc`, an admin who deletes a user before their tokens expire can restore the same id with any grants access has not yet erased, at their next call.
