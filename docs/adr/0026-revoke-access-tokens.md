# 0026. Refuse revoked access tokens through a list in Redis that keeps each entry until the tokens it stops expire

- Status: accepted
- Date: 2026-12-05
- Amends [0008](0008-identity-module.md) and [0025](0025-service-accounts.md)
- Amended by [0042](0042-erase-a-user-in-every-module.md): a deleted user's entry lives `APP_REQUEST_TIMEOUT_SECS` longer, since a refresh that was past its check of the account issues its token within the request timeout, not within a minute
- Amended by [0074](0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md): deleting a user lists them in the request too, through a contract of the identity module, as deleting a service account does; an entry listed again keeps the later of its two ends, where it was written over
- Amended by [0085](0085-rotate-the-jwt-secret-without-signing-anyone-out.md): a new `AUTH_JWT_SECRET` invalidates every token at once only when the secret it replaces is not listed in `AUTH_JWT_PREVIOUS_SECRETS`, which is still how a leaked secret is cut off
- Amended by [0093](0093-list-revoked-tokens-later-when-the-list-cannot.md): a sign-out, a reused refresh token, a password reset or the revocation of a client secret that cannot list its sessions queues a job that lists them once the list answers, rather than counting on the client to repeat it
- Amended by [0099](0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md): the key that says when the list began counts only on the run of the server that the list began on, since a snapshot, a backup and a replica that lagged keep the key without the last entries; the list then begins again by itself, where an operator had to delete the key
- Amended by [0131](0131-sign-out-of-every-other-session-with-the-refresh-token-of-the-one-to-keep.md): signing out of every other session ends and lists the rest of the user's sessions, with the refresh token of the one to keep
- Amended by [0144](0144-refuse-every-token-of-a-deleted-user-or-service-account.md): a deleted service account's entry lives as long as a deleted user's, twice `APP_REQUEST_TIMEOUT_SECS` longer than an hour and a minute, since its secrets buy tokens until the account goes
- Amended by [0155](0155-let-users-change-their-own-password-by-a-default-policy.md): changing one's password while signed in ends every session of the user too, and lists them as a password reset does; the session that it answers with goes on
- Amended by [0165](0165-let-people-connect-apps-on-a-page-of-this-server.md): an app's connection is a session of the person's, which a sign-out from every other session, a password reset and the rest end too; disconnecting the app ends that one alone, and lists it
- Amended by [0186](0186-end-the-sessions-and-links-of-a-user-whose-address-is-corrected.md): correcting a user's address ends every session of theirs too, and lists them as a password reset does
- Amended by [0222](0222-let-one-account-belong-to-several-tenants.md): the list of what is revoked holds suspended tenants too
- Amended by [0231](0231-keep-the-list-of-revoked-tokens-in-postgres-without-a-cache-server.md): without a cache server, the list lives in the identity module's database, which every instance shares, no longer in each process, so more than one instance no longer requires a cache server for it

## Context

Access tokens are JWTs that the server checks by their signature and expiry alone ([ADR 0008](0008-identity-module.md)). That costs no storage, but nothing can stop a token before it expires, 15 minutes after it was issued:
- a user who signs out can still be called as for up to 15 minutes, by anyone holding a copy of the token;
- after a password reset, which follows a compromise as often as not, a thief's access token keeps working;
- when a used refresh token comes back, the session is revoked, but its access tokens are not;
- a revoked client secret, or a deleted service account, leaves the tokens it bought working ([ADR 0025](0025-service-accounts.md)).

The way to stop them is to keep what was revoked and check every token against it: a denylist. It must hold an entry only until the tokens it stops have expired anyway, so it stays small. It must be shared by every instance of the server, since a sign-out reaches one instance and the next request another. Redis keeps keys with a time to live, which is that, and the template already connects each module to one ([ADR 0012](0012-module-resources.md)).

What an entry names:
- **Each token**, by a `jti` claim. Sign-out would then need the access token itself, while today it takes the refresh token, and a session that refreshed holds several access tokens. A reset could not list them.
- **Each session.** Every access token carries its session's id in a `sid` claim, the name OpenID Connect gives it. Ending a session refuses all of its access tokens, whichever refresh issued them, and the refresh token that signs out is enough. A reset lists the user's sessions from the refresh tokens, which name them.
- **Each user, as a time before which tokens are refused.** `iat` has whole seconds, so a token issued in the same second as the reset would be refused or let in by the rounding.

## Decision

- **Access tokens carry `sid`.** A user's token carries its session, a service account's the client secret that bought it. A token without `sid`, signed before this change, is still accepted: during a rollout, instances that do not sign it yet keep serving. It expires within the access-token lifetime, and only a principal's entry can stop it.
- **A list of revoked tokens**, the port `identity_domain::RevokedTokens`, refuses:
  - the tokens of a session, when it ends: at sign-out, when a used refresh token comes back, and, for every session that issued a token lately, at a password reset;
  - the tokens bought with a client secret, when it is revoked;
  - every token of a service account, when it is deleted.
- **Each entry lives as long as any token it may stop**: an hour, the most that `AUTH_ACCESS_TOKEN_TTL_SECS` may be (`MAX_ACCESS_TOKEN_TTL`), plus a minute for a token issued by a request that raced the revocation, and for clocks that differ a little. Not the current setting: a revocation made under a shorter one would expire before a token issued under a longer one, by an earlier configuration or by another instance during a rollout, and a password reset would look back too short a time for the sessions to end. The server does not start with a longer setting, and `Authenticate` refuses a token that claims a longer life.
- **`Authenticate` asks the list for every token this server signed**, after the signature and the expiry, with one Redis command (`MGET` of when the list began, the session's key and the principal's). A revoked token gets `identity.invalid_token`, as an expired one does: the request is anonymous, and a 401 asks for a new token (`WWW-Authenticate: Bearer error="invalid_token"`).
- **It fails closed.** When the list cannot answer, the request fails with 500 instead of letting a revoked token in. Requests without a token, signing in and refreshing among them, work on.
- **A session's refresh tokens are revoked first**, which needs only the database, then its access tokens are listed: at sign-out, for a reused refresh token, and at a password reset. So while the list cannot answer, a session that ended can no longer refresh, though the request fails with 500. Its access tokens are listed when the client signs out again, or when one of the session's refresh tokens comes back within an entry's lifetime of its revocation. A password reset lists the user's recent sessions whether or not they were revoked before, so a reset that fails half way is finished by the next one. Listing first, as this decision first had it, left a stolen refresh token rotating through an outage.
- **Elsewhere, the list comes first, or the database checks first.** Deleting a service account writes to the list before the database, so that if the list fails, nothing has changed, and trying again does it all. A secret is revoked in the database first, since that checks that it is the service account's, and revoking it again writes the entry again.
- **Where the list lives:** `RedisRevokedTokens`, on the identity module's cache server (`IDENTITY_CACHE_URL`, or `CACHE_URL`), through the same 500 ms timeout and 5-second pause after a failure as the cache, and on the server itself, never a replica, which could miss an entry written a moment before. Without a cache server, `InMemoryRevokedTokens` keeps it in the process: right for one instance and for tests.
- **A list knows when it began**, and refuses every token issued before, since it cannot tell which of them were revoked. `iat` has whole seconds, so a token of that second is refused too.
  - A list in memory begins when its process starts, so a restart lets no signed-out token back in.
  - A list in Redis keeps the second it began in `identity:revoked:began`, which never expires. When the key is missing, the server is new or lost its data, and its entries with it: a restart without persistence, a failover to a replica that lagged, a restore from a backup. The next check writes the key again, and logs a warning.
  - Every client then gets one 401, and refreshes: refresh tokens are in Postgres, and a revoked one stays revoked. So Redis needs no persistence for the list to be safe, only to spare clients a refresh.
  - An operator who fears that entries were lost while the key stayed, such as after a failover, or after the runbook's fallback to memory, deletes the key ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)).
- **Not a cache.** The list must not lose an entry before it expires, so it does not use the `Cache` port, which may forget anything. At startup, the server warns when the cache server's `maxmemory-policy` is not `noeviction`, and logs where the list is kept.
- **Not for an identity provider's tokens.** Behind a provider (`AUTH_PROVIDER=oidc`), signing out and revoking are the provider's ([ADR 0015](0015-identity-providers.md)).

## Consequences

- Signing out, a reset, a reused refresh token, a revoked secret and a deleted service account stop their access tokens at once, on every instance that shares the list.
- Every request with a token costs one Redis command, a round trip on the network. Requests without one cost nothing more.
- **Redis is in the path of every signed-in request.** While it does not answer, those requests fail with 500, and for 5 seconds after each failure the list is not even asked. Signing in and refreshing still work, but the tokens they return fail too. The runbook covers it ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)).
- **With more than one instance, the cache server is required.** Without `CACHE_URL` or `IDENTITY_CACHE_URL`, each instance keeps its own list, and a token revoked through one still works on the others until it expires. The server logs where the list is kept, at startup.
- **A cache server that evicts can let a revoked token back in**, when it runs out of memory. A shared cache that evicts by design (`allkeys-lru`, or ElastiCache's default `volatile-lru`) should not hold the list: give the identity module a server of its own, set to `noeviction`. The entries are small and few, one per sign-out for 61 minutes.
- A token signed before `sid` existed can be stopped only by deleting its principal, for the 15 minutes it has left. Those signed before the list began are refused anyway, so only those that an instance of an earlier release signs during the rollout remain.
- A restart of an instance that keeps the list in memory, or a Redis that loses its data, costs every client a refresh, and lets no revoked token back in.
- `AUTH_ACCESS_TOKEN_TTL_SECS` may be at most 3600, and the server does not start with more. Raising `MAX_ACCESS_TOKEN_TTL` in code is a rollout of its own: until every instance keeps entries for the new lifetime, a longer-lived token outlives a revocation that an older instance makes.
- Changing `AUTH_JWT_SECRET` still invalidates every token at once. The list does not replace that for a leaked secret.
