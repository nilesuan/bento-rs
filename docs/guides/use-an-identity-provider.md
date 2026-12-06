# Use an identity provider

By default this server keeps the accounts: people sign up and sign in with a password, and it signs their tokens ([ADR 0008](../adr/0008-identity-module.md)). With `AUTH_PROVIDER=oidc`, an identity provider keeps them instead: Firebase Authentication, Auth0, Amazon Cognito, Microsoft Entra ID, Okta, Keycloak, or any other that signs its tokens with a key it publishes, as OpenID Connect providers do. Moving from one provider to another is a change of configuration, not of code ([ADR 0015](../adr/0015-identity-providers.md)).

## How it works

```mermaid
sequenceDiagram
    participant C as Client (web, mobile)
    participant P as Identity provider
    participant A as API (bento)
    C->>P: sign in, with the provider's SDK or login page
    P-->>C: a token (JWT), signed with the provider's key
    C->>A: GET /api/v1/users/me, Authorization: Bearer <token>
    A->>A: check its signature, issuer, audience and expiry
    A-->>C: 200, the user
```

- **Clients sign people in with the provider**, then send its token to the API as `Authorization: Bearer <token>`, as they would send this server's own.
- **The API checks the token without calling the provider each time**: the signature against the provider's published keys, which it caches; the issuer, exactly; the audience, which says the token is for this API; and the expiry. Tokens must be signed with a private key whose public half the provider publishes (RS256 and the other RSA, ECDSA and EdDSA algorithms), never with a shared secret, and must name the key (`kid`).
- **The first call of a new user creates their user** from the token's email address and name, and links it to their identity at the provider: its issuer and the token's subject. From then on the link finds them.
- **They are users like any other.** Roles, policies, feature rollouts and the ownership of orders and files work as before, and `bento grant-role` gives them roles.
- **The provider owns the account flows.** Sign-up, sign-in, refresh, sign-out, email verification and password reset answer 404 with the code `identity.provider_managed`, over REST and GraphQL.

## Configure

| Variable | Default | |
| --- | --- | --- |
| `AUTH_PROVIDER` | `builtin` | `oidc` to let an identity provider keep the accounts |
| `AUTH_OIDC_ISSUER` | required | The provider, exactly as its tokens' `iss` says, trailing slash included. Its discovery document is `<issuer>/.well-known/openid-configuration` |
| `AUTH_OIDC_AUDIENCE` | required | This API, as the provider knows it: what the token's audience must hold |
| `AUTH_OIDC_AUDIENCE_CLAIM` | `aud` | The claim that holds the audience, a string or a list |
| `AUTH_OIDC_SUBJECT_CLAIM` | `sub` | The claim that names the user: one that never changes and is never given to someone else |
| `AUTH_OIDC_EMAIL_CLAIM` | `email` | The user's email address |
| `AUTH_OIDC_EMAIL_VERIFIED_CLAIM` | `email_verified` | Whether the provider has confirmed the address |
| `AUTH_OIDC_NAME_CLAIM` | `name` | The user's name. Without one, the user is named after their address (`ada` for `ada@example.com`) |
| `AUTH_OIDC_JWKS_URL` | from discovery | Where the keys are, for a provider without a discovery document |

`AUTH_JWT_SECRET`, `AUTH_JWT_ISSUER` and the token lifetimes are not used: the provider decides how long its tokens last.

The server reads the discovery document and the keys at startup. It does not start if it cannot, or if the document names an issuer other than `AUTH_OIDC_ISSUER`. With `AUTH_OIDC_JWKS_URL` set, it reads no discovery document, so nothing checks the issuer at startup: a wrong one starts, then refuses every token. The provider's URLs must use `https`; plain `http` is accepted only for `localhost`, such as a Keycloak in `docker compose`.

## Providers

Send the token that names your API as its audience and carries the user's email address: an ID token for some providers, an access token for others.

### Firebase Authentication

```sh
AUTH_PROVIDER=oidc
AUTH_OIDC_ISSUER=https://securetoken.google.com/<project-id>
AUTH_OIDC_AUDIENCE=<project-id>
```

Clients send the user's ID token (`await auth.currentUser.getIdToken()` on the web), which the SDKs renew every hour. It carries `email`, `email_verified`, and `name` when the user has a display name. Anonymous users, and users who sign in with a phone number, have no email address and are refused (`identity.email_required`). Firebase documents these claims in [Verify ID tokens](https://firebase.google.com/docs/auth/admin/verify-id-tokens).

### Auth0

```sh
AUTH_PROVIDER=oidc
AUTH_OIDC_ISSUER=https://<your Auth0 domain>/
AUTH_OIDC_AUDIENCE=<your API's identifier, such as https://api.example.com>
AUTH_OIDC_EMAIL_CLAIM=https://example.com/email
AUTH_OIDC_EMAIL_VERIFIED_CLAIM=https://example.com/email_verified
AUTH_OIDC_NAME_CLAIM=https://example.com/name
```

- Keep the trailing slash: Auth0's issuer ends with one. A custom domain is the issuer once tokens are issued through it.
- Register the API under **Applications > APIs**. Clients ask for its identifier as the `audience` when they sign in, and send the access token they get.
- Auth0 puts no email address in access tokens. Add it with a post-login Action, under names in a namespace of yours (a URL you control), which nothing of Auth0's can collide with ([Create custom claims](https://auth0.com/docs/secure/tokens/json-web-tokens/create-custom-claims)):

  ```js
  exports.onExecutePostLogin = async (event, api) => {
    api.accessToken.setCustomClaim("https://example.com/email", event.user.email);
    api.accessToken.setCustomClaim("https://example.com/email_verified", event.user.email_verified);
    api.accessToken.setCustomClaim("https://example.com/name", event.user.name);
  };
  ```

- Auth0's subject names the connection as well as the user (`auth0|65f0…`, `google-oauth2|1098…`), so one person who signs in with a password and with Google is two identities, unless you link them in Auth0.
- An access token for an API lasts a day by default. Shorten it in the API's settings: see [Tokens are not revoked](#tokens-are-not-revoked).

### Amazon Cognito

```sh
AUTH_PROVIDER=oidc
AUTH_OIDC_ISSUER=https://cognito-idp.<region>.amazonaws.com/<user-pool-id>
AUTH_OIDC_AUDIENCE=<app-client-id>
```

With these settings, clients send the ID token. It carries `email`, `email_verified`, and `name` when the user pool has that attribute.

To accept access tokens instead, add `AUTH_OIDC_AUDIENCE_CLAIM=client_id`: Cognito's access tokens have no `aud`, and name the app client in `client_id`. They carry no email address, though, until a [pre token generation trigger](https://docs.aws.amazon.com/cognito/latest/developerguide/user-pool-lambda-pre-token-generation.html) adds `email` and `email_verified` to them. Customizing access tokens needs event version 2 of the trigger, and so the Essentials or Plus feature plan. Each setting accepts one kind of token: ID tokens have an `aud` and no `client_id`, access tokens the reverse.

### Microsoft Entra ID

```sh
AUTH_PROVIDER=oidc
AUTH_OIDC_ISSUER=https://login.microsoftonline.com/<tenant-id>/v2.0
AUTH_OIDC_AUDIENCE=<the API's application (client) ID>
AUTH_OIDC_SUBJECT_CLAIM=oid
```

- Register the API under **App registrations** and expose a scope (`api://<client-id>/access_as_user`). Clients request that scope and send the access token they get.
- In the API's manifest, set `requestedAccessTokenVersion` to `2` (`accessTokenAcceptedVersion` in the older manifest format). Version 1 tokens come from another issuer (`https://sts.windows.net/<tenant-id>/`) and are refused. A version 2 token's audience is the API's client ID ([Access tokens](https://learn.microsoft.com/en-us/entra/identity-platform/access-tokens)).
- `oid` is the user's ID in the tenant, the same in every application. `sub` differs from one application to the next.
- Add the `email` [optional claim](https://learn.microsoft.com/en-us/entra/identity-platform/optional-claims-reference) to access tokens, under **Token configuration**. Entra ID sends no `email_verified`: addresses are set by the tenant's administrators, and are taken as they come. Users without an address in the directory are refused (`identity.email_required`).
- Only the tenant in the issuer can sign in. The `common` and `organizations` endpoints are not supported: the issuer of their tokens is each user's own tenant.

### Okta

```sh
AUTH_PROVIDER=oidc
AUTH_OIDC_ISSUER=https://<your Okta domain>/oauth2/default
AUTH_OIDC_AUDIENCE=api://default
AUTH_OIDC_SUBJECT_CLAIM=uid
```

- Use a custom authorization server, such as the one named `default` (**Security > API**), and its audience. The org authorization server, `https://<your Okta domain>` without `/oauth2/…`, issues access tokens for Okta's own APIs, which other APIs cannot check. Custom authorization servers need Okta's API Access Management in production.
- In an access token, `sub` is the user's login, which can change, and `uid` their Okta ID, which does not.
- Okta puts no email address in access tokens. Add a claim to the authorization server (**Claims > Add Claim**): name `email`, included in the access token always, value `user.email` ([Customize tokens](https://developer.okta.com/docs/guides/customize-tokens-returned-from-okta/main/)). Add `name` the same way, with `user.displayName`, or leave it out and users are named after their address.

### Keycloak

```sh
AUTH_PROVIDER=oidc
AUTH_OIDC_ISSUER=https://<host>/realms/<realm>
AUTH_OIDC_AUDIENCE=<your API's client ID>
```

Keycloak's access tokens carry `email`, `email_verified` and `name`, through the `email` and `profile` client scopes that clients get by default. Their audience is not your API until you add it, with an audience mapper on the client that users sign in through: in its **Client scopes** tab, open its dedicated scope, then **Add mapper > By configuration > Audience**, and choose the API's client as the included client audience. Before Keycloak 17 the issuer was `https://<host>/auth/realms/<realm>`.

### Others

Any provider that signs JWTs with a published public key works the same way: set the issuer and the audience, and name its claims if they differ. Sign in with Google, for example, is `AUTH_OIDC_ISSUER=https://accounts.google.com`, with your OAuth client ID as the audience and the ID token sent. For a provider without a discovery document, set `AUTH_OIDC_JWKS_URL` to where its keys are.

## Users and their identities

- **A user is their identity at the provider**: the issuer and the subject, never the email address. Linking by address would let anyone who controls that address somewhere else take the account. So a second identity with an address that is already taken, such as the same person signing in through another connection, is refused with `users.email_taken` (409). Link the identities in the provider, as most allow, or here (see [Bring existing users along](#bring-existing-users-along)).
- **A new user needs an email address**, or the call is refused with `identity.email_required` (403). An address that the provider says it has not confirmed (`email_verified` false) is refused with `identity.email_unverified` (403). A token that says nothing about it is taken as it comes: providers that leave the claim out, such as Entra ID, set addresses themselves.
- **The address and the name are copied once**, when the user is created. Changes at the provider do not reach the users module, and users deleted there stay here until an admin deletes them here too ([Delete a user](#delete-a-user)).
- **The user's ID comes from their identity**: a UUID made from the issuer and the subject. A new user's first calls, even simultaneous ones, make one user.
- **The provider's scopes, groups and roles are not read.** What a caller may do is decided by this API's policies ([ADR 0009](../adr/0009-access-module.md)): give roles with `bento grant-role` or `PUT /api/v1/users/{id}/roles/{role}`.

## The first admin

Call the API once with your token, so that your user exists, then give it the admin role:

```sh
curl -s localhost:8080/api/v1/users/me -H "authorization: Bearer $TOKEN"
cargo run -p server -- grant-role you@example.com admin
```

Every `bento` command but `migrate` starts the modules, so it reads the provider's keys too, and needs the provider to answer.

## Bring existing users along

Users who already exist, from `AUTH_PROVIDER=builtin` or from another provider, have no link to their new identity: their first call would be refused with `users.email_taken`. First run the new release's `bento migrate`, still with the old `AUTH_PROVIDER`, so that `identity.external_identities` exists. Import the users into the provider, then link each identity to its user before switching:

```sql
INSERT INTO identity.external_identities (id, issuer, subject, user_id, linked_at)
VALUES (uuidv7(), 'https://securetoken.google.com/my-project', '<their subject at the provider>', '<their id in users.users>', now());
```

`uuidv7()` is Postgres 18's: the link's own key ([ADR 0028](../adr/0028-uuid-primary-keys.md)). Most providers can import users in bulk and report the subject that each one gets. Some let you choose it: in Firebase, the UID can be the user's ID here. Passwords are stored as Argon2id hashes in `identity.credentials`. Whether a provider can import them varies; if it cannot, users set a new password at the provider.

Going back to `builtin` works the other way round: the users are still here, and those without a password set one with a password reset (`POST /api/v1/auth/request-password-reset`). Correct their addresses before you switch. An address is copied from the provider once, when the user is created, so one that changed at the provider is stale here, and whoever holds the old address could set the account's password with a reset. Compare `users.users` with the provider's export, and update each address that differs.

## Tokens are not revoked

The API checks a provider's token by itself, so the token keeps working until it expires, even after its user has signed out or been blocked at the provider. The tokens this server signs are different: their sessions can be ended, which stops them at once ([ADR 0026](../adr/0026-revoke-access-tokens.md)). Keep tokens short-lived, an hour or less, as Firebase's and Cognito's are by default. Roles and policies, by contrast, apply from the next request.

## Delete a user

Delete them at the provider first, then here, with `DELETE /api/v1/users/{id}` or the `deleteUser` mutation, once the last token the provider gave them has expired ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)).

The order matters because this server cannot stop the provider's tokens. Deleting a user here deletes their account, and a job then erases what every module holds about them, their link to the provider included: at once, and again once the requests that were running have ended, two minutes later with the default timeouts. A token of theirs that is still good after that is a first call again: it makes the account again, with the same ID, since the ID comes from their identity. That account is empty once the erasure has ended; before, it finds what the erasure has not reached yet, such as its roles while the access module's step has not succeeded.

Deleted at the provider first, they get no new token. A request that checked their last token just before it expired may still be running when you delete them, and make the account again: the erasure's second pass, which runs once that request has ended, deletes the account again, and what the request wrote. After that, nothing brings them back. If a token did, because it had not expired when you deleted them, delete them here again.

## Keys and outages

- The keys are refetched when they are an hour old, and when a token names a key the API has not seen, at most once a minute, so the provider can rotate its keys without warning. A key that the provider withdraws stops working once the keys are refetched.
- If the provider cannot be reached, the API keeps the keys it has. It does not start without them, though. A token signed with a key it does not have then gets a 500, not a 401: the provider may have rotated to that key. A provider that publishes an empty key set has withdrawn every key, and every token is refused until it publishes one.
- The server needs outbound HTTPS to the provider. The Docker image has the CA certificates.
- Expiry is checked against the server's clock: keep it in sync.

## What callers see

| Response | When |
| --- | --- |
| The caller is anonymous; a route that needs a user answers 401 with `WWW-Authenticate: Bearer error="invalid_token"` | The token's signature, issuer, audience or expiry is wrong, or it names no user |
| 403 `identity.email_required` | A new user's token is good but has no email address. The caller is not made anonymous: the request is refused whatever its route, account flows included |
| 403 `identity.email_unverified` | The provider says the address is not confirmed. As above, whatever the route |
| 500 `internal` | The token names a key the API does not have, and the provider's keys cannot be fetched: an outage at the provider, not a bad token |
| 409 `users.email_taken` | Another user has the address |
| 404 `identity.provider_managed` | An account flow: sign-up, sign-in, refresh, sign-out, email verification, password reset |

## Test

End-to-end tests start the app against `identity_infrastructure::testing::FakeProvider` (the crate's `testing` feature), a provider on 127.0.0.1 that publishes a discovery document and keys and signs tokens: `TestApp::with_provider(&provider)`, then send `provider.token("ada")`. See `server/tests/api/provider.rs`.

## Not included

- More than one provider at a time, or a provider and passwords together. One provider can bring many: Firebase, Auth0, Cognito and Okta sign people in with Google, Apple, GitHub or SAML themselves.
- Tokens that name no user, such as machine-to-machine (client credentials) tokens. They are refused only because they carry no email address: the API cannot tell them from a user's token otherwise. Don't add an email claim to them at the provider (with a mapper, a hook or an action), or each client becomes a user. This server's own service accounts are unavailable behind a provider too, so programs cannot call the API yet ([call the API from another service](call-the-api-from-another-service.md#behind-an-identity-provider)).
- Copying profile changes from the provider, and removing users whom the provider deleted: an admin deletes them here too.
