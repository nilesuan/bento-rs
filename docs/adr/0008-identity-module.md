# 0008. Authenticate with passwords and rotating sessions in an identity module

- Status: accepted
- Date: 2026-12-04
- Amended by [0014](0014-independent-modules.md): identity reaches users and notifications through bridges in the server, and writes its emails itself (`EmailIdentityMailer`)
- Amended by [0015](0015-identity-providers.md): an identity provider can keep the accounts instead (`AUTH_PROVIDER=oidc`)
- Amended by [0025](0025-service-accounts.md): programs sign in as service accounts, trading a client secret for an access token at an OAuth token endpoint
- Amended by [0026](0026-revoke-access-tokens.md): signing out, a password reset and a reused refresh token stop the session's access tokens at once, through a list of revoked tokens in Redis that every token is checked against
- Amended by [0038](0038-limit-attempts.md): the identity module limits signing in, signing up, asking for a reset link or a new verification link, and asking for a token, per address, and signing in and the two links also per email or user. Refreshing, signing out, verifying an address and completing a reset are not limited: each takes a token that cannot be guessed
- Amended by [0039](0039-delete-rows-past-their-retention-period.md): expired refresh and one-time tokens are deleted once their retention period has passed (`AUTH_TOKEN_RETENTION_DAYS`), so a reused refresh token is caught until then, not forever
- Amended by [0085](0085-rotate-the-jwt-secret-without-signing-anyone-out.md): a new `AUTH_JWT_SECRET` invalidates no access token while the secret it replaced is listed in `AUTH_JWT_PREVIOUS_SECRETS`; each token names its secret in its `kid`
- Amended by [0146](0146-do-the-same-for-every-address-that-asks-for-a-password-reset.md): a request for a password reset queues the same job for every address, and the job, not the request, makes the link and sends it
- Amended by [0222](0222-let-one-account-belong-to-several-tenants.md): once tenants are on, a session is in one or in none, and its tokens say which

## Context

The API has to know who is calling. A team can hand that to an identity provider (Auth0, Keycloak, Cognito, Zitadel) over OpenID Connect, or run it in the API. A boilerplate should work with no outside service and still leave the first option open.

Sessions can be server-side (a session id in a cookie, looked up on every request), self-contained tokens (a JWT, checked without storage but impossible to revoke), or both: a short-lived JWT plus a long-lived refresh token kept in storage.

## Decision

- An `identity` module holds credentials, sessions and the tokens in email links. Users stay in the `users` module: identity creates them through `users_contracts::UserRegistry` and finds them through `UserDirectory`.
- **Passwords**: 12 to 128 characters, not trimmed, no composition rules. Stored as Argon2id hashes with OWASP's recommended settings (19 MiB, two passes, one lane), computed on tokio's blocking pool.
- **Access tokens**: JWTs signed with HS256 (`AUTH_JWT_SECRET`), valid 15 minutes, carrying `sub`, `iss`, `iat` and `exp`. They say who the caller is, not what they may do: the access module decides that on each request ([ADR 0009](0009-access-module.md)). They are checked without storage. The use case checks expiry against the injected `Clock`.
- **Refresh tokens**: 256 random bits, stored as SHA-256 hashes. Each works once and is exchanged for a new pair, valid another 30 days. A used token that comes back means a copy exists, so the whole session is revoked (refresh-token rotation, as in the OAuth 2.0 security best current practice).
- **A bad access token makes the request anonymous** instead of failing it. Clients often attach their token to every request, including the one that refreshes it, so failing would lock them out. The resulting 401, if any, carries `WWW-Authenticate: Bearer error="invalid_token"`.
- **Email links** carry one-time tokens (hashed, 48 hours to verify an address, 1 hour to reset a password), sent through the notifications module. Links point at the web app (`APP_WEB_URL`), which posts the token to the API: a GET that changed state would be triggered by mail scanners that follow links.
- **No account enumeration where it is cheap to avoid**: every sign-in failure is the same `identity.invalid_credentials`, an unknown email still costs one Argon2 verification, and a password-reset request always answers 202. Sign-up does reveal a taken address (`users.email_taken`); most products accept that.
- **A password reset** signs the user out everywhere, voids their other reset links and verifies their address, since the link proves they read it.
- **No transaction across modules.** Sign-up creates the user, then the credential. If the second step fails, a password reset repairs the account by creating the credential.

## Consequences

- Sign-up, sign-in and email flows work with no outside service, for any client: browser, mobile or another server.
- Signing out takes up to the access-token lifetime to reach tokens already issued (role and policy changes apply at once). Shorten `AUTH_ACCESS_TOKEN_TTL_SECS`, or check a denylist in `Authenticate`, if that is too slow.
- Changing `AUTH_JWT_SECRET` invalidates every access token; clients refresh and carry on.
- Only this server can check its tokens. For other services to check them, switch to an asymmetric algorithm (EdDSA) and publish the public key.
- The public endpoints need rate limiting before they face the internet; it is not included.
- Expired refresh and one-time tokens accumulate until a cleanup job is added.
- Moving to an identity provider later means replacing `Authenticate` with an OIDC token check that produces the same `kernel::Actor`, and retiring the identity flows. Use cases, policies and roles do not change.
