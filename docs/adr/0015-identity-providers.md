# 0015. Let an identity provider keep the accounts, over OpenID Connect

- Status: accepted
- Date: 2026-12-04
- Amends [0008](0008-identity-module.md)
- Amended by [0043](0043-only-confirmed-provider-addresses.md): a token that says nothing about whether its address is confirmed is refused, as one that says no is. `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true`, for a provider that confirms every address it sends, lets the first through, never the second
- Amended by [0053](0053-reach-only-the-services-a-command-uses.md): only `serve` needs the provider to answer as it starts; `work` and the commands that repair access start without it
- Amended by [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md): a link added with SQL counts only once `bento keys rotate identity` has signed it, as the [guide](../guides/use-an-identity-provider.md) says
- Amended by [0222](0222-let-one-account-belong-to-several-tenants.md): once tenants are on, a claim that a setting names says which one a caller is in
- Amended by [0230](0230-let-in-only-tokens-with-a-given-claim.md): with `AUTH_OIDC_REQUIRED_CLAIM`, a good token lets its user in only if it has the claim that the setting names, with the value that it names

## Context

[ADR 0008](0008-identity-module.md) has this server keep the accounts: passwords, sessions and email links. Many teams would rather hand that to an identity provider (Firebase Authentication, Auth0, Amazon Cognito, Microsoft Entra ID, Okta, Keycloak), which also brings social sign-in, multi-factor authentication and account recovery. What was asked: swapping in any of them should be easy.

They differ in their consoles, their SDKs and the claims they put in tokens. They agree on what an API needs: each signs JSON Web Tokens with a private key and publishes the public keys, and most describe themselves in an OpenID Connect discovery document.

Alternatives:

- **An adapter per provider** (`FirebaseTokens`, `CognitoTokens`). Five adapters that verify the same kind of token, with five sets of settings. What differs between providers is which claim holds what, which is configuration.
- **The providers' SDKs.** Few of them have one for Rust, and each would bring its own dependencies and rules.
- **Token introspection** (RFC 7662), asking the provider about every token. A network call on every request, and not every provider offers it.
- **Linking users by email address.** The simplest way to find a returning user, and an account takeover: anyone who controls that address at another provider, or at an identity the provider does not verify, would get the account.
- **Passwords and a provider together.** More to test and to explain (which token is which, which flows apply to whom), for a need that one provider usually meets: Firebase, Auth0, Cognito and Okta federate Google, Apple, GitHub and SAML themselves.

## Decision

- **`AUTH_PROVIDER` chooses who keeps the accounts**: `builtin` (the default, ADR 0008) or `oidc`. With `oidc`, the API is a resource server for one provider: clients sign in there and send its token, an ID token or an access token, as `Authorization: Bearer`. `AUTH_OIDC_ISSUER` and `AUTH_OIDC_AUDIENCE` are required; the claims that hold the audience, the subject, the email address, whether it is verified and the name have defaults (`aud`, `sub`, `email`, `email_verified`, `name`) and can be renamed, so that one adapter serves every provider. The guide lists the settings for each: [use-an-identity-provider.md](../guides/use-an-identity-provider.md).
- **Two ports in identity's domain**: `ExternalTokens`, which turns a token into the claims it vouches for, and `ExternalIdentityRepository`, which links a provider's identity to a user (`identity.external_identities`, in memory or in Postgres).
- **One adapter, `OidcTokens`**, in identity's infrastructure, over reqwest:
  - It reads the discovery document, which must name exactly the configured issuer, or the keys at `AUTH_OIDC_JWKS_URL`. The server does not start without them.
  - It accepts asymmetric algorithms only (RSA, RSA-PSS, ECDSA and EdDSA, never `none` or HMAC), requires the key's id, and refuses a key whose own algorithm differs from the token's.
  - It checks the issuer, the audience (a string or a list), `nbf`, and a subject of at most 255 bytes. The use case checks the expiry, against the injected `Clock`.
  - It refetches the keys when they are an hour old, and for an unknown key id at most once a minute. It keeps the old keys when the provider is down.
  - It accepts only `https` URLs, redirects included, and `http` on localhost for development. It refuses tokens over 16 KiB and documents over 1 MiB.
- **Users are linked by issuer and subject, never by email address.** On a user's first call, identity creates their user from the token's email address and name, then links the identity. The user's id is a UUID (version 8) derived from the issuer and the subject, and the users module's `register_user_with_id` is idempotent, so simultaneous first calls make one user. A taken address is refused (`users.email_taken`).
- **A new user needs an email address** (`identity.email_required`, 403). One that the provider says it has not verified is refused (`identity.email_unverified`, 403); a token that says nothing about it is trusted, since providers that leave the claim out set addresses themselves.
- **The account flows belong to the provider.** Sign-up, sign-in, refresh, sign-out, email verification and password reset answer `identity.provider_managed` (404). `IdentityUseCases` holds them only when this server keeps the accounts.
- **Only a token that fails its checks makes the request anonymous.** A good token that cannot become a user ends the request with the reason (403 or 409), and an internal error with a 500, instead of leaving the caller anonymous without saying why.

## Consequences

- Moving to Firebase, Auth0, Cognito, Entra ID, Okta, Keycloak or another OpenID Connect provider is configuration. Use cases, policies, roles and the other modules do not change: the provider's users are users, and get their roles from this API's policies ([ADR 0009](0009-access-module.md)), not from the provider's groups.
- A provider's token cannot be revoked here. It keeps working until it expires, so its lifetime should be short.
- The email address and name are copied once. Changes at the provider, and users it deletes, do not reach the users module.
- Existing users need their identities linked before a switch, by inserting rows into `identity.external_identities`, or their first call is refused as a taken address. Going back to `builtin` works through a password reset, which creates the missing credential.
- Starting the server, and every command but `migrate`, needs the provider to answer.
- Machine-to-machine tokens, which name no user, are refused.
- `server/src/auth.rs` now ends a request on any error but a 401. The built-in tokens fail only with a 401 or an internal error, so nothing changes for them.
- identity's infrastructure depends on reqwest, which the files module's S3 client (`object_store`) already brought in, with the same TLS. Its `testing` feature provides `FakeProvider`, an identity provider on 127.0.0.1 for end-to-end tests.
