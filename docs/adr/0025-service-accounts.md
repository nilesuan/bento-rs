# 0025. Let programs sign in as service accounts, with client secrets that expire, over OAuth's client credentials grant

- Status: accepted
- Date: 2026-12-05
- Amended by [0026](0026-revoke-access-tokens.md): revoking a client secret, or deleting a service account, stops the access tokens it bought at once
- Amended by [0028](0028-uuid-primary-keys.md): `access.role_assignments.user_id` is renamed `principal_id`, since the table was rewritten
- Amended by [0038](0038-limit-attempts.md): the token endpoint limits how often one address asks for a token, and answers 429 `temporarily_unavailable` past it, and 500 `server_error` when something fails, both in OAuth's form
- Amended by [0039](0039-delete-rows-past-their-retention-period.md): a client secret that expired or was revoked is deleted once its retention period has passed (`AUTH_TOKEN_RETENTION_DAYS`)
- Amended by [0165](0165-let-people-connect-apps-on-a-page-of-this-server.md): where people may connect apps, the token endpoint takes `authorization_code` and `refresh_token` from those apps too; every grant takes a `resource`, one part of the API that the token is then for alone
- Amended by [0222](0222-let-one-account-belong-to-several-tenants.md): a service account is a tenant's or the deployment's

## Context

Another server, a scheduled task or a partner's system calls the API for itself. No person signs in, so there is no password to type, and no session to keep. The program needs a credential with four properties:
- it can hold the credential;
- an admin can limit what it does, as with any user;
- the credential can be taken back;
- it can replace the credential on a schedule without a person, so that a leaked copy stops working.

The obvious design is a long-lived JWT that the program renews itself. That is unsafe here:
- Access tokens are checked without storage ([ADR 0008](0008-identity-module.md)), so such a token cannot be revoked. The only way is changing `AUTH_JWT_SECRET`, which signs everyone out.
- A copy in a log, a CI variable or a backup works until it expires.
- If a token can mint its own replacement, a thief can renew it forever.
- A denylist checked on each request would make it revocable, and then it is an API key with a signature.

Alternatives:
- **API keys**, opaque and hashed, sent and looked up on every request. They can be revoked. But the key crosses the network on every request, where proxies and clients may log it, and every request reads the database. Nothing standard rotates them.
- **OAuth 2.0's client credentials grant** ([RFC 6749, section 4.4](https://www.rfc-editor.org/rfc/rfc6749#section-4.4)). The program trades a client id and secret for a short-lived access token at a token endpoint.
  - The secret travels only to that endpoint. Requests carry an ordinary access token, checked without storage.
  - Every OAuth library speaks this grant.
  - Identity providers offer machine-to-machine access the same way, Auth0, Okta, Entra ID, Cognito and Keycloak among them.
- **No shared secret.** The client signs an assertion with its private key (`private_key_jwt`, [RFC 7523](https://www.rfc-editor.org/rfc/rfc7523)). Or it proves a TLS client certificate ([RFC 8705](https://www.rfc-editor.org/rfc/rfc8705)). Or it presents a token that its platform issued: Kubernetes, GitHub Actions or a cloud's workload identity. All are stronger, but each needs keys or a platform to set up. Later, each can be another way to authenticate at the same token endpoint.

## Decision

- **Service accounts** live in the identity module. Each has a unique name and a description. Its id is also its OAuth client id. Names are a lowercase letter, then up to 62 lowercase letters, digits, `-` and `_`. Admins create and delete service accounts (`identity:CreateServiceAccount`, `identity:DeleteServiceAccount`).
- **Client secrets** are 256 random bits.
  - Each is returned once, and stored as a SHA-256 hash, as refresh tokens are.
  - Each expires after 90 days, unless a shorter or longer life is asked for, up to 365 days.
  - A service account has at most two secrets that work. A rotation can overlap, and old secrets cannot pile up.
  - Each records when it was last used.
- **The token endpoint** is `POST /api/v1/auth/token`, and takes `grant_type=client_credentials`.
  - The client id and secret come in HTTP Basic or in the form ([section 2.3.1](https://www.rfc-editor.org/rfc/rfc6749#section-2.3.1)).
  - It returns a bearer access token of the kind users get: an HS256 JWT that lasts `AUTH_ACCESS_TOKEN_TTL_SECS`.
  - The token's `sub` and `client_id` both name the service account ([RFC 9068](https://www.rfc-editor.org/rfc/rfc9068#section-2.2)): `client_id` is its id, and `sub` is `service-account:<id>`, not a bare id. A release from before service accounts reads `sub` as a user's id, with the same key and issuer, during a rollout or after a rollback. It refuses a `sub` that is not a UUID, so a service account's token never acts there as a user who holds `authenticated`.
  - There is no refresh token ([section 4.4.3](https://www.rfc-editor.org/rfc/rfc6749#section-4.4.3)): the program asks again.
  - There are no scopes: policies decide what the program may do, so `scope` is refused (`invalid_scope`).
- **The endpoint speaks OAuth**, so that OAuth client libraries work unchanged. It is the API's one exception to camelCase and problem details ([ADR 0006](0006-one-error-model.md)).
  - The request is form-encoded, and the response is in snake_case, with `Cache-Control: no-store`.
  - Errors are `{error, error_description}`.
  - Any failed client authentication is `invalid_client`, with `WWW-Authenticate: Basic`.
- **A service account is a principal**, as [ADR 0024](0024-groups-and-policies-on-users.md) planned.
  - It holds roles, joins groups and has policies attached. The same access actions as for a user apply, on `identity:service-account/<id>`.
  - It holds the implicit role `service` instead of `authenticated`. Through `service` it gets:
    - the built-in `IdentitySelfService`, which lets it read itself, and list, create and revoke its own client secrets, so that it rotates them without a person;
    - `FeaturesSelfService`, so that it can ask which features are on.
  - `principal:Id` is its id.
  - The access module learns that a principal exists through its port `KnownPrincipals`. A bridge answers it from the users and identity modules.
- **What belongs to a person stays a person's.** A use case that needs the caller to be a user refuses a service account with 403 `authorization.denied` (`Actor::require_user`). Examples are `GET /users/me`, and placing an order or uploading a file, which a user owns. A feature's rollout includes service accounts only through `everyone`.
- **Deleting a service account** deletes its secrets. It also takes away its roles, groups and policies, through a bridge to the access module (`access_contracts::AccessGrants`).
- **Behind an identity provider** (`AUTH_PROVIDER=oidc`) there are no service accounts: the token endpoint and the service-account routes answer `identity.provider_managed`. There, programs would use the provider's machine-to-machine clients, but their tokens name no user, so the API refuses them for now. Mapping those tokens to principals is a later decision.

## Consequences

- Any OAuth client library can sign a program in. [Call the API from another service](../guides/call-the-api-from-another-service.md) shows how, and how to rotate secrets.
- The secret crosses the network only at the token endpoint, once per access token rather than on every request. Other requests read no more from the database than a user's do.
- A revoked secret stops working at once. Access tokens already issued keep working until they expire, after `AUTH_ACCESS_TOKEN_TTL_SECS`, 15 minutes by default, as after a user signs out. So do a deleted service account's tokens, but they carry only `service`'s policies, since its grants are gone.
- Deleting a service account takes its grants away in one transaction, but a grant that a concurrent request checked the account for before the deletion may land just after it. Grants are kept by id, so that one applies to the deleted account's tokens until they expire. No new token can follow, since the account's secrets are gone, and ids are never reused, so the row does nothing more.
- A leaked secret works until it expires or is revoked. A thief with the service account's own token can also create a secret and revoke the owner's. That keeps the thief in and locks the owner out.
  - The owner sees `invalid_client` at its next exchange.
  - An admin then deletes the service account, which ends its secrets for good. Or the admin first denies `identity:CreateClientSecret` to it, with a policy attached to the service account. The thief's access token works until it expires, and could otherwise create another secret after the revocation. Then the admin revokes the thief's secret, and lists the secrets again once the tokens issued before the deny have expired.
  - A project that wants admins to rotate secrets detaches `IdentitySelfService` from `service`, or denies `identity:CreateClientSecret` to one service account.
- Checking a secret costs a SHA-256 hash, an indexed read and an update of when it was last used, not an Argon2 verification. 256 random bits cannot be guessed, so the token endpoint needs no `Costly` guard, and it is REST only. It still belongs behind the rate limit that the other auth routes need ([KI-02](../product/known-issues.md)).
- The access tables that held user ids now hold any principal's id, so no table was added. `access.role_assignments.user_id` keeps its name, since a rename would break the running release ([rule 10](../../AGENTS.md#rules)).
- `private_key_jwt`, mutual TLS and workload identity federation can be added later, as more ways to authenticate a client at the same endpoint. That suits a project that wants no shared secret.
