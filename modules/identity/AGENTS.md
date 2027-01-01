# The identity module

These instructions add to [modules/AGENTS.md](../AGENTS.md) and [the root's AGENTS.md](../../AGENTS.md), whose rules apply here too. Identity says who is calling; what they may do is the access module's.

- **Secrets are kept as hashes** (rule 14): passwords with Argon2id, then encrypted, refresh tokens and client secrets with SHA-256. A client secret is shown once, when it is made.
- **Rows that say who someone is are signed** (ADR 0182): list a new column in `SIGNED`, or give the test a reason. Use and sign only what you asked for (`asked_for`, `find_account`). Without a lock, change one only while it has the signature you read.
- **A revoked token stays refused until it expires** ([ADR 0026](../../docs/adr/0026-revoke-access-tokens.md)).
  - `RevokedTokens` is not a cache: it must not lose an entry. It runs commands on the module's `cache_server`, never through the `Cache` port, or without one in its database (ADR 0231), and an error from it is an error.
  - `Authenticate` fails closed: when the list cannot answer, the request fails with 500.
  - In Redis, it counts only on the server's run that it began on: issue a token at `issue_time` (ADR 0099).
  - Where you can, write to the list before you change the database.
  - List with `SessionRevocations`.
- **Flows that check a password or client secret, or send an email, are limited** ([ADR 0038](../../docs/adr/0038-limit-attempts.md)): each calls `self.attempts.count` before all but cheap parsing, and has a test that it is refused before the costly work.
  - Count by keyed hash, never a raw address or email; record only the flow, and log a refusal once in 5 seconds for each flow (`QuietPeriods`, ADR 0137). `AttemptLimiter` is no cache: it runs on `cache_server_apart`, or in the database (ADR 0232), and flows fail closed without it.
  - Where this server keeps the accounts and a limit on attempts is on, `serve` and `work` run `RedisAttemptLimiter::check` as they start, as they run `RedisRevokedTokens::check`, and stop where the server refuses the script (ADR 0096). Each check runs its script on a key of the kind that it writes, with each of its commands: keep it so when you change a script, or what reads the list.
- **What a signed-in user changes about how they sign in asks the authorizer** (ADR 0155): add its action to `IdentityUserSelfService`, and take the current password too.
- **A refresh token used twice and a refused password are logged without saying whose, and seldom** (ADR 0133): a flow and a reason, the first once a session (`log_used_twice`), the second once in 5 seconds for each reason (`QuietPeriods`).
- **Tokens that stopped working are deleted** `AUTH_TOKEN_RETENTION_DAYS` later, by `DeleteExpiredTokens` (ADR 0039). Until then, a reused refresh token still ends its session.
- **A provider's users are known by its issuer and subject, never by their email**, which can change hands, or be unconfirmed. New users need it confirmed: silent tokens need `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED`. Test with `FakeProvider`, as `server/tests/api/provider.rs` does.
- **Behind a provider** (`AUTH_PROVIDER=oidc`), this server signs no tokens. The account flows, service accounts and apps answer `identity.provider_managed`, signing out and revoking are the provider's, and its machine-to-machine tokens are refused, since they name no user.
- **Programs sign in as service accounts** (ADR 0025) at `POST /api/v1/auth/token`, which speaks OAuth, not the API's camelCase and problem details: keep it so.
- **An app that a person lets in is a session of theirs** (ADR 0165), so what ends those ends it. Only `Authenticate::for_resource` takes its tokens. Each step asks the feature `identity:ConnectedApps`, which stays. Change `page.html` with its hashes in `page.rs`.
- **Managing service accounts and apps is recorded** (ADR 0041), by a `kernel::Change` in the write's transaction, which names a secret by its URN (`client_secret(id)`), never by its value or hash.
- **The module's emails** are written in `infrastructure/src/mailer.rs`. Their bodies are secrets too (rule 14). A link holds its token after the `#`, where no server gets it (ADR 0138).
