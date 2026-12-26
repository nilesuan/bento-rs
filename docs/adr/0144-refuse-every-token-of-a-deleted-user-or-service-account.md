# 0144. Refuse every token of a deleted user or service account, however the deletion runs

- Status: accepted
- Date: 2026-12-26
- Amends [0026](0026-revoke-access-tokens.md), [0042](0042-erase-a-user-in-every-module.md) and [0074](0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md)

## Context

Deleting a user or a service account puts them on the list of revoked tokens before their account goes, so that none of the access tokens that this server signed for them works once nobody finds them ([ADR 0026](0026-revoke-access-tokens.md), [ADR 0074](0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md)). In two cases, one still could. Aikido's scan of the code found both, on 2026-12-25.

- **A user, where the job is faster than the request.** The request queues the erasure's job, ends the user's sessions, then deletes the account. The job deletes the account too, if it is still there, and did so before its own first listing of the user, identity's step. So where a worker took the job before the request had ended the sessions, the user's tokens kept every right that their roles gave, with no account behind them, until the request or the job had listed them: milliseconds as a rule.
- **A service account, where its deletion takes long.** The request lists the account, takes its grants away, then deletes it with its client secrets, which buy tokens until then. Its entry on the list lasted an hour and a minute: the longest that a token may live, and a minute to spare. But the deletion may take as long as a request may, `APP_REQUEST_TIMEOUT_SECS`. Where that is over a minute, and tokens live for an hour, the last one that a secret bought could outlive the entry, and then work until it expired, with what the role `service` gives. The defaults, 30 seconds and 15 minutes, are far from that.

Alternatives:

- **Have the job keep the account until the list has answered.** While it does not answer, the user could then go on signing in and refreshing, and all that the modules hold about them would stay, for as long as the job is tried, six to twelve hours, and after that until an admin retries it.
- **End the sessions before the request queues the job.** ADR 0074 weighed it: if the job could then not be queued, a user who stays would be refused for over an hour.
- **List the service account again once it has gone.** Where that fails, the request answers 500 for a deletion that has happened.
- **Allow no `APP_REQUEST_TIMEOUT_SECS` over a minute.** Projects that take large uploads over slow connections need more.

## Decision

- **Each pass of the erasure ends the user's sessions before it deletes the account,** through the port that the request uses, `UserSessions`. The two are the users module's own steps, `OwnSteps`, and `framework` gives each of them as long as it gives a module's eraser. If the sessions cannot be ended, the pass logs that and goes on. Identity's step lists the user once more, and it alone decides whether the try fails for it.
- **A deleted service account stays on the list for as long as a deleted user:** an hour, a minute and twice `APP_REQUEST_TIMEOUT_SECS`, and at most a hundred years, since Redis refuses an entry that would end later than it can count. One function gives both, `deleted_principal_revocation`. The token endpoint dates a token from before it looks the secret up, so the last one expires within an hour of the account's going, and the entry outlives it.

The code is `EraseUserData::handle`, in [erase_user_data.rs](../../modules/users/application/src/erase_user_data.rs), and `DeleteServiceAccount`, in [delete_service_account.rs](../../modules/identity/application/src/delete_service_account.rs).

## Consequences

- While the list answers and keeps its entries, and every process shares it, no token that this server signed for them works once the account has gone, whichever of the request and the worker is faster, and however long the deletion takes. Without a cache server, each process keeps its own ([KI-20](../product/known-issues.md#known-issues)): what the job lists stays in the worker's, and only the instance that took the request refuses the user's tokens, once it has listed them.
- **Where the list does not take the user's entry,** nothing changes: the account goes all the same, and the tokens stop at the job's first try once the list answers, as ADR 0074 says.
- **Where the list's server restarts during a deletion,** the list begins again without the entry ([ADR 0099](0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md)). A token issued after that, and before the account goes, works at first: a user's until a pass of the job lists them again, moments later as a rule, and a service account's, which nothing lists a second time, until it expires, an hour at most.
- Each pass lists the user twice, and, while it cannot, logs one WARN more.
- A request that a token let in before the deletion may still run, as before.
- **During a rollout,** a worker of an earlier release still deletes the account first, until the last of them has stopped, and an instance of one lists a service account for an hour and a minute, an entry that stands once it has stopped.
- `UsersUseCases::own_steps` takes the place of `account_eraser`, and `UsersUseCases::job_handlers` and `EraseUserData::new` take what it returns. `IdentityUseCases::new`, `ServiceAccountUseCases::new` and `DeleteServiceAccount::new` take the request timeout.
