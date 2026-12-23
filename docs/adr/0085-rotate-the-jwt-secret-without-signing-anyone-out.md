# 0085. Rotate the JWT secret without signing anyone out: sign with the current secret, read with the ones it replaced by their `kid`, and keep the attempt counts by a key of their own

- Status: accepted
- Date: 2026-12-22
- Amends [0008](0008-identity-module.md), [0026](0026-revoke-access-tokens.md) and [0038](0038-limit-attempts.md)

## Context

Access tokens are JWTs signed with HS256 under one secret, `AUTH_JWT_SECRET`, and their header named no key ([ADR 0008](0008-identity-module.md)). A new secret refused every access token at once ([ADR 0008](0008-identity-module.md), [ADR 0026](0026-revoke-access-tokens.md)): every client got a 401 and refreshed, and while instances restarted one by one, those with the old secret and those with the new one refused each other's tokens. The limits on attempts key their counts with HMAC under a key derived from the same secret ([ADR 0038](0038-limit-attempts.md)), so a new secret also started every count again, which hands an attacker who sees the rotation a fresh set of guesses. A routine rotation, after someone who knew the secret leaves, or because a policy or an audit asks for one, cost all of that, and a team that cannot afford it skips rotation (#216).

Laravel Rust, as #216 reports, signs and encrypts with `APP_KEY`, and reads with it or with each key of `APP_PREVIOUS_KEYS`, so a rotation signs nobody out. The same works here, with one more question: which secret checks a token. Trying each in turn costs a check per secret for every token that none of them signed. A `kid` in the header, which RFC 7515 defines for this, names the secret, and the server checks with that one alone.

For the attempt counts, the issue proposed two ways:
1. a key of their own, `AUTH_ATTEMPTS_KEY`, and the key derived from `AUTH_JWT_SECRET`, as before, while it is unset;
2. counting each attempt, for a window, under the keys derived from the current secret and from each previous one.

The second changes what the use cases count: several keys for one address or account, in identity's domain and application. It keeps the counts only while the old secret stays listed, for `AUTH_LIMIT_WINDOW_SECS`, up to a day, rather than one access-token lifetime, and it still starts every count again after an emergency replacement, which lists no previous secret. The first is one choice of bytes in `server`, behind `attempt_limits` and `AttemptKeys::derived_from`, which do not change, and it keeps the counts through any new JWT secret, a leaked one's included. The first was taken: it is simpler, and as safe or safer.

## Decision

- **`AUTH_JWT_PREVIOUS_SECRETS`** lists, separated by commas, with spaces around each ignored, the secrets that `AUTH_JWT_SECRET` replaced. The server signs with `AUTH_JWT_SECRET` alone, and reads a token that it or a listed previous secret signed (`JwtAccessTokens::accepting`). Unset, nothing changes.
- **Each token names its secret in its header's `kid`**: the secret's own signature of the label `bento identity access token key id`, HMAC-SHA256 in base64url, 43 characters, made by the library that signs the tokens. It is no secret, and tells nothing of the secret that the token's signature, HMAC-SHA256 under the same secret, does not. The label holds spaces, which what a token's signature signs never does, so the `kid` signs no token, and it sets the `kid` apart from the other values derived from the secret, such as the attempt keys. Every instance of every release must make the same `kid` from a secret, or one refuses what another signs: a test pins it.
- **The `kid` picks the secret that checks the signature, and nothing more.** A token whose `kid` names no configured secret is refused, as is one whose `kid` names a secret that did not sign it.
- **A token without a `kid`**, signed by a release before this one, **is checked with the current secret, then with each previous one**. So deploying this release signs nobody out, even when the secret changes in the same deployment, and neither does a rollback, since earlier releases read past the `kid`.
- **The server does not start**, for every command that reads the secret, which is every command but `migrate`, with a previous secret shorter than 32 bytes, equal to the current one, or the example `.env.example` once held. The message names `AUTH_JWT_PREVIOUS_SECRETS` and where the secret is in the list, never its value. Two secrets are the same when their `kid`s are.
- **`AUTH_ATTEMPTS_KEY`**, when it is set, is what the attempt limits' keys are derived from, instead of `AUTH_JWT_SECRET`, with the same HMAC; it must be at least 32 bytes, or the server does not start. Unset, they are derived from `AUTH_JWT_SECRET`, as before. Set to the value that `AUTH_JWT_SECRET` has, it derives the same keys, so setting it starts no count again.
- **The settings' types redact them** (rule 14): `BuiltinAuthConfig`'s `Debug` shows how many previous secrets there are, and whether the attempts key is set, never a value.
- **A routine rotation**: set `AUTH_ATTEMPTS_KEY`, once; set `AUTH_JWT_SECRET` to the new secret and `AUTH_JWT_PREVIOUS_SECRETS` to the old one, and restart every instance; wait one access-token lifetime (`AUTH_ACCESS_TOKEN_TTL_SECS`, 15 minutes by default); then remove the old one, and restart again. **An emergency replacement**, after a leak: set the new secret and list nothing, as before, and every token that the leaked secret signed is refused at once. The [guide](../guides/new-project.md#rotate-auth_jwt_secret) and the runbook's [RB-08](../product/runbook.md#rb-08-rotate-a-secret) hold the steps.

## Consequences

- A routine rotation signs nobody out, and, with `AUTH_ATTEMPTS_KEY` set, starts no count again. A leaked secret is still cut off at once, by listing nothing; with `AUTH_ATTEMPTS_KEY` set, the counts survive that too.
- While a rotation's restart rolls through the instances, one still on the old settings refuses the tokens that one on the new settings signs: its clients get a 401 and refresh, again each time such a token reaches it, until it restarts, as refresh tokens owe nothing to the secret. To spare them that, list the new secret in `AUTH_JWT_PREVIOUS_SECRETS` on every instance first, then swap the two.
- A token is checked with one secret, however many are listed. One without a `kid`, which only a release before this one signs, is checked with as many as are configured, an HMAC-SHA256 each.
- The list is split at its commas, and the spaces around each secret are dropped, while `AUTH_JWT_SECRET` is used as it is set. So a secret that holds a comma, or starts or ends with a space or a line break, cannot be listed: replacing it refuses the tokens that it signed, once, as before. `openssl rand -base64 48` makes none.
- `AUTH_ATTEMPTS_KEY` is one more secret to keep in the secret store, the same on every instance. Changing it starts every count again. Anyone who learns it can tell whose a stored count is, if they can also read the store that holds the counts; set to an old JWT secret, it is as secret as that one was.
- Laravel Rust's `key:generate` refuses to replace a key without `--force`. No command here writes a secret, so there is nothing to refuse.
- Asymmetric signing, EdDSA or RS256 with a JWKS endpoint, which would let other services check the tokens, is still for an ADR of its own.
