# The identity module

These instructions add to [modules/AGENTS.md](../AGENTS.md) and [the root's AGENTS.md](../../AGENTS.md), whose rules apply here too. Identity says who is calling; what they may do is the access module's.

- **Secrets are kept as hashes** (rule 14): passwords with Argon2id, refresh tokens and client secrets with SHA-256. A client secret is shown once, when it is made.
- **A revoked token stays refused until it expires** ([ADR 0026](../../docs/adr/0026-revoke-access-tokens.md)).
  - `RevokedTokens` is not a cache: it must not lose an entry. It runs commands on the module's `cache_server`, never through the `Cache` port, and an error from it is an error.
  - `Authenticate` fails closed: when the list cannot answer, the request fails with 500, rather than let a revoked token in.
  - Where you can, write to the list before you change the database, so that a failure changes nothing.
- **Tokens that stopped working are deleted** `AUTH_TOKEN_RETENTION_DAYS` later, by `DeleteExpiredTokens` ([ADR 0039](../../docs/adr/0039-delete-rows-past-their-retention-period.md)). Until then, a reused refresh token still ends its session.
- **A provider's users are known by its issuer and subject, never by their email**, which can change hands, or be unconfirmed. A new user is made only from an address the token says is confirmed: a token that says nothing counts as unconfirmed, unless the operator sets `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED` ([ADR 0043](../../docs/adr/0043-only-confirmed-provider-addresses.md)). Test with `identity_infrastructure::testing::FakeProvider`, as `server/tests/api/provider.rs` does.
- **Behind a provider** (`AUTH_PROVIDER=oidc`), this server signs no tokens. The account flows and service accounts answer `identity.provider_managed`, signing out and revoking are the provider's, and the provider's machine-to-machine tokens are refused, since they name no user.
- **Programs sign in as service accounts** ([ADR 0025](../../docs/adr/0025-service-accounts.md)), with client secrets that expire and that they rotate, traded at `POST /api/v1/auth/token` for a short-lived access token. Never add a long-lived token or an API key. That endpoint speaks OAuth, not the API's camelCase and problem details, so that OAuth libraries work with it: keep it so.
- **Managing service accounts is recorded** ([ADR 0041](../../docs/adr/0041-record-changes-to-who-may-do-what.md)): creating and deleting one, and creating and revoking a client secret, save a `kernel::Change` in the write's transaction, in `identity.changes`, as access records its own changes. A record names a secret by its URN (`client_secret(id)`), never by its value or hash. Admins read them at `GET /api/v1/identity/changes` (`identity:ListChanges`).
- **A service account is not a person.** A use case that needs one calls `actor.require_user()?`, which refuses a service account with 403.
- **The module's emails** are written in `infrastructure/src/mailer.rs`, and posted to the notifications module's outbox through a bridge. Their links carry tokens, so their bodies are secrets too.
