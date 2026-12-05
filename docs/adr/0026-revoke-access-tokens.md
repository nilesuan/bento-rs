# 0026. Refuse revoked access tokens through a list in Redis that keeps each entry until the tokens it stops expire

- Status: accepted
- Date: 2026-12-05
- Amends [0008](0008-identity-module.md) and [0025](0025-service-accounts.md)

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
- **Each entry lives as long as the tokens it stops**: `AUTH_ACCESS_TOKEN_TTL_SECS`, plus a minute for a token issued by a request that raced the revocation, and for clocks that differ a little.
- **`Authenticate` asks the list for every token this server signed**, after the signature and the expiry, with one Redis command (`EXISTS` on the session's key and the principal's). A revoked token gets `identity.invalid_token`, as an expired one does: the request is anonymous, and a 401 asks for a new token (`WWW-Authenticate: Bearer error="invalid_token"`).
- **It fails closed.** When the list cannot answer, the request fails with 500 instead of letting a revoked token in. Requests without a token, signing in and refreshing among them, work on.
- **Revoking comes first** where it can: sign-out, a reused refresh token and a deletion write to the list before they change the database, so that if the list fails, nothing has changed, and trying again does it all. A secret is revoked in the database first, since that checks that it is the service account's, and revoking it again writes the entry again. A password reset lists the user's recent sessions whether or not they were revoked before, so a reset that fails half way is finished by the next one.
- **Where the list lives:** `RedisRevokedTokens`, on the identity module's cache server (`IDENTITY_CACHE_URL`, or `CACHE_URL`), through the same 500 ms timeout and 5-second pause after a failure as the cache, and on the server itself, never a replica, which could miss an entry written a moment before. Without a cache server, `InMemoryRevokedTokens` keeps it in the process: right for one instance and for tests.
- **Not a cache.** The list must not lose an entry before it expires, so it does not use the `Cache` port, which may forget anything. At startup, the server warns when the cache server's `maxmemory-policy` is not `noeviction`, and logs where the list is kept.
- **Not for an identity provider's tokens.** Behind a provider (`AUTH_PROVIDER=oidc`), signing out and revoking are the provider's ([ADR 0015](0015-identity-providers.md)).

## Consequences

- Signing out, a reset, a reused refresh token, a revoked secret and a deleted service account stop their access tokens at once, on every instance that shares the list.
- Every request with a token costs one Redis command, a round trip on the network. Requests without one cost nothing more.
- **Redis is in the path of every signed-in request.** While it does not answer, those requests fail with 500, and for 5 seconds after each failure the list is not even asked. Signing in and refreshing still work, but the tokens they return fail too. The runbook covers it ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)).
- **With more than one instance, the cache server is required.** Without `CACHE_URL` or `IDENTITY_CACHE_URL`, each instance keeps its own list, and a token revoked through one still works on the others until it expires. The server logs where the list is kept, at startup.
- **A cache server that evicts can let a revoked token back in**, when it runs out of memory. A shared cache that evicts by design (`allkeys-lru`, or ElastiCache's default `volatile-lru`) should not hold the list: give the identity module a server of its own, set to `noeviction`. The entries are small and few, one per sign-out for 16 minutes.
- A token signed before `sid` existed can be stopped only by deleting its principal, for the 15 minutes it has left.
- Changing `AUTH_JWT_SECRET` still invalidates every token at once. The list does not replace that for a leaked secret.
