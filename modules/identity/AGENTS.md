# The identity module

These instructions add to [modules/AGENTS.md](../AGENTS.md) and [the root's AGENTS.md](../../AGENTS.md), whose rules apply here too. Identity says who is calling; what they may do is the access module's.

- **Secrets are kept as hashes** (rule 14): passwords with Argon2id, refresh tokens and client secrets with SHA-256. A client secret is shown once, when it is made.
- **A revoked token stays refused until it expires** ([ADR 0026](../../docs/adr/0026-revoke-access-tokens.md)).
  - `RevokedTokens` is not a cache: it must not lose an entry. It runs commands on the module's `cache_server`, never through the `Cache` port, and an error from it is an error.
  - `Authenticate` fails closed: when the list cannot answer, the request fails with 500, rather than let a revoked token in.
  - Where you can, write to the list before you change the database, so that a failure changes nothing.
- **Attempt limits** ([ADR 0038](../../docs/adr/0038-limit-attempts.md)) cover sign-in, sign-up, reset-link requests, verification resends and client credentials.
  - Pass the actor for its address. Call `self.attempts.count(flow, actor, target)` before costly work. New limited flows need an `AttemptFlow`, settings in `platform::config` and a test for early refusal.
  - Reset completion is exempt: hashing requires a valid single-use reset token.
  - Count by keyed hash (`AttemptKeys`), never by raw address or email. Record only the flow. `AttemptLimiter` runs on the module's `cache_server` and fails closed if it cannot count.
- **A provider's users are known by its issuer and subject, never by their email**, which can change hands, or be unconfirmed. Test with `identity_infrastructure::testing::FakeProvider`, as `server/tests/api/provider.rs` does.
- **Behind a provider** (`AUTH_PROVIDER=oidc`), this server signs no tokens. The account flows and service accounts answer `identity.provider_managed`, signing out and revoking are the provider's, and the provider's machine-to-machine tokens are refused, since they name no user.
- **Programs sign in as service accounts** ([ADR 0025](../../docs/adr/0025-service-accounts.md)), with client secrets that expire and that they rotate, traded at `POST /api/v1/auth/token` for a short-lived access token. Never add a long-lived token or an API key. Use OAuth responses there. Internal failures, including limiter outages, use HTTP 500 problem details.
- **A service account is not a person.** A use case that needs one calls `actor.require_user()?`, which refuses a service account with 403.
- **The module's emails** are written in `infrastructure/src/mailer.rs`, and posted to the notifications module's outbox through a bridge. Their links carry tokens, so their bodies are secrets too.
