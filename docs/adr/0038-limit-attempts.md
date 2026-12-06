# 0038. Limit how often the account flows and the token endpoint are tried, per address and per account, in the identity module

- Status: accepted
- Date: 2026-12-06
- Amends [0008](0008-identity-module.md), [0025](0025-service-accounts.md) and [0033](0033-who-authorizes.md)
- Extends [0006](0006-one-error-model.md): the `TooManyRequests` kind (HTTP 429)

## Context

Nothing limited how often a caller may sign in, sign up, ask for a password reset or ask for a new verification link, nor how often a program may ask for a token ([KI-02](../product/known-issues.md)). So anyone could:
- guess passwords, against one account or many, as fast as the server hashes them;
- have the service email an address in bulk, with reset links or verification links, which costs the sender's reputation and floods the inbox of someone who never asked;
- create accounts in bulk;
- keep the CPU busy with Argon2, which every sign-in and sign-up runs, or the database with token requests.

[ADR 0008](0008-identity-module.md), [0025](0025-service-accounts.md) and [0033](0033-who-authorizes.md) left the limit to each project, at a proxy or gateway in front of the service. That has two gaps:
- **A proxy counts requests per address.** It cannot read the email in a JSON body, nor which mutation a GraphQL request runs, so it cannot limit the guesses at one account: a botnet guesses from thousands of addresses, each under its limit.
- **A template without a limit is deployed without one.** Every project has to remember it, and the first that forgets faces the internet with none.

Where the limit can live:
- **A tower layer in front of the routes** would have to parse REST bodies and GraphQL operations to find the email, which is the handlers' and resolvers' work, and it would miss a flow that a new route or field adds.
- **In the use cases, through a port.** They know the flow and its target, REST and GraphQL reach the same ones, handlers stay thin (rule 7), and the port gets an adapter in memory and one on Redis, as the list of revoked tokens does ([ADR 0026](0026-revoke-access-tokens.md)).

What to count:
- **Per address**, which stops one machine trying many accounts, or creating them. An IPv6 address counts by its /64: a provider gives each subscriber at least a /64, so counting each address would give one machine 2^64 limits.
- **Per account**, which stops many machines trying one: the email for signing in and for a password reset, whether or not an account has it, so that a refusal does not tell; the user for a new verification link, who must be signed in to ask. Signing up has no account yet to count, and the token endpoint none worth counting: a client secret is 256 random bits, which nobody guesses, and the client id is not secret, so counting it would let anyone who learns it lock the program out.

How to count:
- **Every attempt, not only the failures.** Counting failures needs a second call after the password is checked, and attempts made together all pass the first before any failure is counted. A right password costs Argon2 too.
- **A fixed window that starts with a key's first attempt**, with its count in one Redis key that expires with it. A caller can make up to twice the limit across the end of one window and the start of the next. A sliding window, or a token bucket such as GCRA, would smooth that, at the cost of more state per key and harder scripts: not worth it for limits this far below what guessing needs.

## Decision

- **A port in identity's domain**, `identity_domain::AttemptLimiter`, checks and counts an attempt against several keys at once, atomically: either every key is under its limit, and the attempt counts against each, or it counts against none, and the answer is how long until every full key allows one again. A refused attempt counts nothing, so a caller who waits as told gets in.
- **The use cases ask it first**, before they parse what costs nothing to refuse, hash, check, look up or send anything (`identity_application::attempts`). Each flow takes the actor for its address. That does not change [ADR 0033](0033-who-authorizes.md): these flows still prove who is calling, and the authorizer is not asked.

  | Flow | Use case | Per address | Per account | Setting, default |
  | --- | --- | --- | --- | --- |
  | `sign_in` | `SignIn` | yes | the email | `AUTH_LIMIT_SIGN_IN_PER_ADDRESS` 50, `AUTH_LIMIT_SIGN_IN_PER_EMAIL` 10 |
  | `sign_up` | `SignUp`, after the password is checked for strength | yes | none | `AUTH_LIMIT_SIGN_UP_PER_ADDRESS` 20 |
  | `password_reset` | `RequestPasswordReset` | yes | the email | `AUTH_LIMIT_PASSWORD_RESET_PER_ADDRESS` 10, `AUTH_LIMIT_PASSWORD_RESET_PER_EMAIL` 3 |
  | `email_verification` | `ResendEmailVerification` | yes | the user | `AUTH_LIMIT_VERIFICATION_PER_ADDRESS` 10, `AUTH_LIMIT_VERIFICATION_PER_USER` 3 |
  | `client_credentials` | `IssueServiceToken` | yes | none | `AUTH_LIMIT_TOKEN_PER_ADDRESS` 300 |

  Each counts within `AUTH_LIMIT_WINDOW_SECS`, 900 (15 minutes) by default, from 1 second to a day, or the server does not start. `0` turns a limit off, as behind a gateway that limits addresses already. They are on by default.
- **Not limited:** refreshing, signing out, verifying an address and resetting a password. Each takes a token that cannot be guessed, and does its costly work, such as hashing a new password, only after the token is found.
- **The address is the actor's**: the TCP peer, or behind a proxy the address in `APP_CLIENT_IP_HEADER`. If a configured `APP_CLIENT_IP_HEADER` supplies no usable address, the per-address limit is skipped and the per-account limit still applies where configured. Sign-up and client-credentials requests have no per-account limit and proceed without an attempt count. When configuring a proxy, verify it supplies a usable address on every request.
- **Keys are keyed hashes.** A key is HMAC-SHA256, under a key derived from `AUTH_JWT_SECRET`, of the flow, the kind of target and the target: an email trimmed and in lower case, as the users module compares them, an IPv4 address (an IPv4-mapped IPv6 one as IPv4), the first 64 bits of an IPv6 one, a user's id. The store holds no address and no email, and without the secret nobody can tell whose key is whose by hashing every IPv4 address. Every instance shares the secret, so each makes the same keys. Another secret starts every count again.
- **Past a limit**, the use case fails with `identity.too_many_attempts`, of the new kind `ErrorKind::TooManyRequests`, which carries the wait:
  - over REST, 429 problem details, with `Retry-After` in whole seconds, rounded up;
  - over GraphQL, `extensions.code` `TOO_MANY_REQUESTS`, `reason` `identity.too_many_attempts`, and `retryAfter`, the same seconds;
  - at the token endpoint, which speaks OAuth, 429 with `Retry-After`, `Cache-Control: no-store` and `{"error": "temporarily_unavailable", ...}`. RFC 6749 names no token-endpoint error for this; `temporarily_unavailable` is its word for it at the authorization endpoint, and a client that does not know it still acts on the status.
- **It fails closed.** When the counts cannot be had, the flow fails with 500, as `Authenticate` does when the list of revoked tokens cannot answer. At the token endpoint, this internal failure uses standard HTTP 500 problem details as an exception to the OAuth error format. The counts live on the same server as that list, so while it is down, signed-in requests fail anyway. Failing open would hand every limit to anyone who can make that server slow, through its 500 ms timeout and the 5-second pause after a failure, and leave Argon2 unbounded while it is.
- **Where the counts live:** `RedisAttemptLimiter`, on the identity module's cache server (`IDENTITY_CACHE_URL`, or `CACHE_URL`), through the same timeout and pause as the list. One Lua script (`EVAL`) checks and counts every key of an attempt, so attempts made together on any instance never pass a limit. Each key, `identity:attempts:<hex>`, expires with its window. Without a cache server, `InMemoryAttemptLimiter` counts in the process, and drops closed windows as its map grows: right for one instance and for tests. The server logs at startup when it counts in memory.
- **What is recorded:** the counter `identity.attempts.refused`, by `flow`, from a wrapper in `server`, and an INFO event, `too many attempts: refused`, with the flow. Never the address, the email, the user or the key.

## Consequences

- Guessing one account's password takes 10 tries per 15 minutes by default, whatever addresses it comes from, and one address tries 50. By default, up to three reset links per email and three verification-link resends per user can be sent in a fixed 15-minute window. The initial verification link sent at sign-up does not count as a resend. Across a window boundary, up to six reset links or six verification-link resends can be sent within a rolling 15 minutes.
- **Anyone can keep an account from signing in with its password**, by spending its 10 tries every 15 minutes. Sessions already open keep refreshing, and a password reset still sends its link, but the new password cannot be used until the window ends. A project that would rather not pay that raises `AUTH_LIMIT_SIGN_IN_PER_EMAIL`, or sets it to `0` and relies on the per-address limit.
- **Behind a proxy, `APP_CLIENT_IP_HEADER` matters more.** Unset, every caller has the proxy's address, and shares one address's limits: 50 sign-ins per 15 minutes for the whole service. Callers behind one NAT, such as an office or a carrier's, share theirs too.
- **With more than one instance, the cache server is required**, as for the list of revoked tokens: each instance that counts in memory gives a caller every limit once more.
- **Every limited flow costs one Redis command** more, and fails with 500 while the cache server does not answer. Signing in and signing up now fail with it too, where before only signed-in requests did. The runbook's fallback to memory applies ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)).
- **The counts share the cache server's memory** with the list: one small key per address, account and flow, for one window. On a server set to `noeviction`, as the list needs, a flood of new addresses that fills the memory makes the limited flows fail, and the list refuses new entries, until the windows expire. An eviction loses only a count, which lets its key try again sooner.
- **Redis Cluster is not supported**: an attempt's keys may fall in different slots, which one script cannot touch. The list of revoked tokens has the same limit.
- The use cases of the five flows take `&Actor`, and their handlers and resolvers pass the caller. A project that copied them updates its calls.
- Behind an identity provider (`AUTH_PROVIDER=oidc`), these flows answer `identity.provider_managed`, and the provider limits its own.
