# 0074. Stop a deleted user's access tokens in the request that deletes the account

- Status: accepted
- Date: 2026-12-16
- Amends [0026](0026-revoke-access-tokens.md) and [0042](0042-erase-a-user-in-every-module.md)

## Context

Deleting a user ([ADR 0042](0042-erase-a-user-in-every-module.md)) queued a `users:EraseUserData` job, then deleted the account. The access tokens this server had signed for the user stopped only at the job's first step, identity's, which puts the user on the list of revoked tokens ([ADR 0026](0026-revoke-access-tokens.md)). No check on a request's path reads the account: `Authenticate` checks a token's signature, its expiry and the list, and the authorizer finds the caller's policies by their id. So until that step had succeeded, the deleted user's tokens kept every right their roles gave: for seconds while a worker ran, and for the rest of a token's life, 15 minutes by default and an hour at most, when jobs backed up or no worker ran.

Meanwhile a deleted admin could act on others. #147 records a test, run in memory at `1804b53`: a deleted admin, before any job ran, still passed RB-02's check of an admin, created a service account and gave another user the `admin` role, and neither pass of the erasure took either away. Access's eraser takes only the deleted user's own grants. ADR 0042 said otherwise: that what the user does with a token in the meantime is erased by the steps that follow, or by the last pass, and among its consequences, that the last pass erases what they write. That holds for what they write about themselves, not for what they do to others.

Deleting a service account already stopped its tokens in the request: the list first, then the database, so that a failure changes nothing (ADR 0026).

The options were:

1. do nothing: the window stays, and so does ADR 0042's claim;
2. correct the docs only, and have admins revoke a user's grants before deleting them: the window stays;
3. stop the tokens in `DeleteUser`, through a port of the users module, a contract of the identity module and a bridge in `server`, as for a service account;
4. take the user's grants in `DeleteUser`, through a bridge to the access module: it would work behind an identity provider too, but the token would keep the `authenticated` role's rights until the job ran, and the record would name the caller, where ADR 0042 records the erasure's as the system's.

The third was taken, as #147 proposed, since the maintainer had asked for each such choice to take the proposed option. So was the order it proposed: the job, then the tokens, then the account.

## Decision

- **`DeleteUser` ends the user's sessions** after it has queued the erasure job and before it deletes the account, through a port of the users module, `users_domain::UserSessions`. `server` answers it with a bridge, `bridges::users::IdentityUserSessions`, over a contract of the identity module, `identity_contracts::TokenRevocation`, which `identity_application::TokenRevocationService` implements over the same list of revoked tokens as the use cases. The contract takes no actor: `DeleteUser` has authorized its caller ([ADR 0033](0033-who-authorizes.md)).
- **The entry lasts as long as the identity eraser's**, an hour and a minute plus twice `APP_REQUEST_TIMEOUT_SECS`, computed by one function that both use. The entry is written before the account goes, and the request that writes it may take up to `APP_REQUEST_TIMEOUT_SECS`, 30 seconds by default, to delete the account. A refresh that passes its check of the account before then issues a token that names the user within as long again, and the token may live an hour. So the entry alone refuses that token until it has expired, with a minute to spare for clocks that differ a little. ADR 0042's eraser listed the user for one request timeout more than a revocation, which covers only an account that goes within a minute of the entry.
- **A user listed again keeps the later of the two ends**, in memory and in Redis, where a short Lua script compares them in the same command that writes. ADR 0042 lets serving instances have a shorter `APP_REQUEST_TIMEOUT_SECS` than the worker that erases, so the request may list the user for less time than a pass of the eraser; when it writes after that pass, as when a worker takes the job at once, it must not cut the pass's entry short. Sessions' entries keep the later end too. This amends ADR 0026, whose entries were written over.
- **In this order: the job, the sessions, the account.**
  - If the job cannot be queued, nothing has changed, as before, and the admin tries again.
  - If the list cannot answer, the request fails with 500, before the account goes. The queued job deletes the account, then lists the user once the list answers.
  - If the account cannot be deleted, the request fails, and the job deletes it, as before. The tokens are stopped already.
  - The tokens first, as for a service account, would change nothing when the list fails; but if the job then could not be queued, the user, still there, would be refused for over an hour. The tokens after the account, as in the job, would answer 500 for a deletion that happened.
- **Identity's eraser stays first**, and each pass lists the user again: it stops the tokens where the request could not, and covers a refresh on an instance whose `APP_REQUEST_TIMEOUT_SECS` is over a minute longer than that of the instance that served the deletion.
- **An identity provider's tokens are untouched**: the list plays no part behind one (ADR 0026). Its users are deleted at the provider first, as before.

## Consequences

- From the answer that the account is gone, before any job runs, every access token this server signed for the user is refused, the one that deleted it included when a policy lets users delete themselves: as for any revoked token, a request with one is anonymous, and its answer carries `WWW-Authenticate: Bearer error="invalid_token"`. Every instance that shares the list refuses it. Without a cache server, only the instance that served the deletion does, as only the one that ran the job's identity step did before (ADR 0026).
- A request that a token let in before the deletion may still run, within `APP_REQUEST_TIMEOUT_SECS`, and what it does to others stays: this amends ADR 0042's "Identity goes first", whose claim held only for what the user writes about themselves, and its consequence that the tokens work until identity's step has succeeded.
- Behind an identity provider, where no request otherwise needs the list, a cache server that is set and does not answer now makes a deletion answer 500. The queued job finishes it once the list answers, as it would have anyway, since the eraser's step needs the list too. Without a provider, a request with a token fails already while the list does not answer.
- `UsersUseCases::new` and `DeleteUser::new` take the port: a project's own calls of them change, and so do the tests that build them.
- The list's Redis server must allow `EVAL`, and the `PTTL` and `SET` that its script runs: where an ACL refuses them, every sign-out and deletion fails, and the cache pauses after each failure as after any other. The same server already ran a script through `EVAL` for the limits on attempts ([ADR 0038](0038-limit-attempts.md)), at each sign-in, sign-up, password reset, email verification and service account's token, so the requirement is new only behind an identity provider, where those flows and service accounts answer `identity.provider_managed`. The script leaves an entry that has no end, which only someone writing to the server by hand can make, as it is. An adapter of `RevokedTokens` that a project wrote keeps the later end too; the port's contract checks it (`an_entry_listed_again_keeps_the_later_end`).
- During a rollout, an instance of the earlier release stops the tokens at the job, as before, and writes an entry over, with `SET`: a worker of that release that takes the job lists the user for an hour and a minute plus one `APP_REQUEST_TIMEOUT_SECS` from when it writes, which can end the entry earlier than this release's request listed it. The eraser's last pass, due a minute after the longest a request may run ([ADR 0042](0042-erase-a-user-in-every-module.md)), lists the user again, and so outlasts every token that a refresh could issue before the account went, unless that pass is held up for over an hour, as while no worker runs, or the deletion request took over a minute between queuing the job and listing the user; a token could then outlive the entry, by less than one `APP_REQUEST_TIMEOUT_SECS`. Once every instance runs this release, no listing shortens another. Reverting this change does the same as the earlier release.
