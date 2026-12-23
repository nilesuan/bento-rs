# The identity module

These instructions add to [modules/AGENTS.md](../AGENTS.md) and [the root's AGENTS.md](../../AGENTS.md), whose rules apply here too. Identity says who is calling; what they may do is the access module's.

- **Secrets are kept as hashes** (rule 14): passwords with Argon2id, refresh tokens and client secrets with SHA-256. A client secret is shown once, when it is made.
- **A revoked token stays refused until it expires** ([ADR 0026](../../docs/adr/0026-revoke-access-tokens.md)).
  - `RevokedTokens` is not a cache: it must not lose an entry. It runs commands on the module's `cache_server`, never through the `Cache` port, and an error from it is an error.
  - `Authenticate` fails closed: when the list cannot answer, the request fails with 500.
  - Where you can, write to the list before you change the database.
  - A flow that ends sessions lists them through `SessionRevocations` (`application/src/revocations.rs`), which, when the list fails, queues an `identity:ListRevokedTokens` job to list them later, and still returns the error ([ADR 0093](../../docs/adr/0093-list-revoked-tokens-later-when-the-list-cannot.md)). Its payload holds ids and times only, never a token, a secret, a hash of one or an email address.
  - Call `revoke` only for what the flow's own change ended. A flow that finds it ended already, as when a client tries again, calls `list_again`, which tries the list and queues nothing, so that retries add no job; test that a repeat while the list refuses queues none.
- **Flows that check a password or client secret, or send an email, are limited** ([ADR 0038](../../docs/adr/0038-limit-attempts.md)): each calls `self.attempts.count` before all but cheap parsing, and has a test that it is refused before the costly work.
  - Count by keyed hash, never a raw address or email; record only the flow. `AttemptLimiter` is not a cache: it runs on `cache_server`, and flows fail closed when it cannot answer.
  - Where this server keeps the accounts and a limit on attempts is on, `serve` and `work` run `RedisAttemptLimiter::check` as they start, as they run `RedisRevokedTokens::check`, and stop where the server refuses the script ([ADR 0096](../../docs/adr/0096-pause-the-cache-only-when-its-server-does-not-answer.md)). Each check runs its script on a key of the kind that the script writes, and makes it run each of its commands: when you change a script, keep its check doing so.
- **Tokens that stopped working are deleted** `AUTH_TOKEN_RETENTION_DAYS` later, by `DeleteExpiredTokens` ([ADR 0039](../../docs/adr/0039-delete-rows-past-their-retention-period.md)). Until then, a reused refresh token still ends its session.
- **A provider's users are known by its issuer and subject, never by their email**, which can change hands, or be unconfirmed. New users need it confirmed: silent tokens need `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED`. Test with `identity_infrastructure::testing::FakeProvider`, as `server/tests/api/provider.rs` does.
- **Behind a provider** (`AUTH_PROVIDER=oidc`), this server signs no tokens. The account flows and service accounts answer `identity.provider_managed`, signing out and revoking are the provider's, and the provider's machine-to-machine tokens are refused, since they name no user.
- **Programs sign in as service accounts** ([ADR 0025](../../docs/adr/0025-service-accounts.md)) at `POST /api/v1/auth/token`, which speaks OAuth, not the API's camelCase and problem details: keep it so. Never add a long-lived token or an API key.
- **Managing service accounts is recorded** ([ADR 0041](../../docs/adr/0041-record-changes-to-who-may-do-what.md)): creating and deleting one, and creating and revoking a client secret, save a `kernel::Change` in the write's transaction, in `identity.changes`. A record names a secret by its URN (`client_secret(id)`), never by its value or hash.
- **A service account is not a person.** A use case that needs one calls `actor.require_user()?`.
- **The module's emails** are written in `infrastructure/src/mailer.rs`. Their bodies are secrets too (rule 14).
