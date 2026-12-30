# Call the API from another service

A program that calls the API for itself, rather than for a person, signs in as a **service account**. Examples: another server, a scheduled task, or a partner's system. It trades a client id and a client secret for an access token, with OAuth 2.0's client credentials grant. It then sends that token like any other caller, and rotates its own secrets before they expire ([ADR 0025](../adr/0025-service-accounts.md)).

This needs the server to keep its own accounts. Behind an identity provider (`AUTH_PROVIDER=oidc`), programs cannot call the API yet (see [Behind an identity provider](#behind-an-identity-provider)).

## How it works

```mermaid
sequenceDiagram
    participant S as Service
    participant A as API (bento)
    S->>A: POST /api/v1/auth/token, Basic <client id>:<client secret>
    A->>A: hash the secret, find it, check it works
    A-->>S: access_token, expires_in 900
    S->>A: GET /api/v1/users, Authorization: Bearer <access token>
    A-->>S: 200, if its roles, groups or policies allow it
```

- **A service account is a principal, like a user.** It holds roles, joins groups and has policies attached, and the same policies decide what it may do.
- **It holds the role `service` without being given it**, as every signed-in user holds `authenticated`. Out of the box, `service` lets it see itself, list, create and revoke its own client secrets, and ask which features are on. Everything else needs a role, a group or a policy that an admin gives it.
- **Its secret never goes to other routes.** The secret goes only to the token endpoint. Every other request carries an access token that lasts 15 minutes (`AUTH_ACCESS_TOKEN_TTL_SECS`).
- **Secrets expire**, after 90 days by default and at most 365. A service account has at most two working secrets, so the next one can be made before the current one is revoked.
- **What belongs to a person stays a person's.** A service account is not a user, so what needs the caller to be one answers 403 `authorization.denied`:
  - `GET /api/v1/users/me`, and asking for a new verification email;
  - placing an order or uploading a file, since a user owns each;
  - listing orders or files without `customerId` or `ownerId`, which name whose.
- **Feature rollouts reach it only through everyone.** A rollout to named users or a share of users never includes a service account.

## 1. Create the service account

An admin creates it: `identity:CreateServiceAccount`, which `AdministratorAccess` allows. Where `ACCESS_ADMINS` lists [who may be an admin](decide-who-is-an-admin.md#3-list-the-admins-in-your-settings), only who is on it may make service accounts, give them something or make their secrets, whatever a policy allows. A service account that is to be an admin itself is on it too, by its `id`.

```sh
curl -X POST http://localhost:8080/api/v1/service-accounts \
  -H "Authorization: Bearer $ADMIN_TOKEN" -H 'Content-Type: application/json' \
  -d '{"name": "billing-worker", "description": "Sends the invoices."}'
```

```json
{ "id": "0193a3c4-…", "name": "billing-worker", "description": "Sends the invoices.", "createdAt": "2026-12-05T10:00:00Z" }
```

Its `id` is its OAuth client id. A name is unique: a lowercase letter, then up to 62 lowercase letters, digits, `-` and `_`. Over GraphQL the mutation is `createServiceAccount`.

## 2. Give it what it needs

Give the service account as little as it needs, as you would a person. The routes mirror a user's, under `/api/v1/service-accounts/{id}`:

| To | Call |
| --- | --- |
| Give it a role | `PUT /api/v1/service-accounts/{id}/roles/{role}` |
| Attach a policy to it | `PUT /api/v1/service-accounts/{id}/policies/{policy}` |
| Add it to a group | `PUT /api/v1/groups/{group}/members/{id}` |
| See what it holds | `GET /api/v1/service-accounts/{id}/roles`, `/groups` and `/policies` |

A policy written for it can name it in a resource, as `urn:bento::identity:service-account/<id>`, or in a condition, as `principal:Id`. Changes apply from its next request, as they do for users. Over GraphQL the fields are `assignServiceAccountRole`, `attachServiceAccountPolicy`, `addGroupMember`, `serviceAccountRoles`, `serviceAccountGroups` and `serviceAccountPolicies`.

## 3. Create its first client secret

```sh
curl -X POST http://localhost:8080/api/v1/service-accounts/$CLIENT_ID/secrets \
  -H "Authorization: Bearer $ADMIN_TOKEN" -H 'Content-Type: application/json' \
  -d '{"expiresInDays": 90}'
```

```json
{
  "id": "0193a3c5-…",
  "clientId": "0193a3c4-…",
  "clientSecret": "kD9x…",
  "createdAt": "2026-12-05T10:01:00Z",
  "expiresAt": "2027-03-05T10:01:00Z"
}
```

`clientSecret` is shown this once: only its hash is kept. Put it straight into the service's secret store, such as Vault, AWS Secrets Manager, Google Secret Manager, Azure Key Vault or a Kubernetes secret. Never put it in code, a repository or a log. Send `{}` for the default 90 days, or `expiresInDays` from 1 to 365. Keep the secret's `id` too: rotation revokes by it.

## 4. Get an access token

Send the client id and secret with HTTP Basic, which every OAuth library does for you:

```sh
curl -X POST http://localhost:8080/api/v1/auth/token \
  -u "$CLIENT_ID:$CLIENT_SECRET" \
  -d grant_type=client_credentials
```

```json
{ "access_token": "eyJhbGciOi…", "token_type": "Bearer", "expires_in": 900 }
```

Or send them in the form, for a client that cannot send Basic:

```sh
curl -X POST http://localhost:8080/api/v1/auth/token \
  -d grant_type=client_credentials -d client_id="$CLIENT_ID" -d client_secret="$CLIENT_SECRET"
```

- **Send the credentials one way, not both.** A client id in the form is allowed next to Basic only if the two match.
- **The endpoint speaks OAuth, not the rest of the API's dialect.** The request is form-encoded, the fields are snake_case, and errors are `{"error", "error_description"}`, not problem details. Point any OAuth 2.0 client library at it, with the token URL `/api/v1/auth/token` and the client credentials grant.
- **No refresh token and no scopes.** Ask for a new access token shortly before `expires_in` runs out, or when a call answers 401. Policies decide what the token allows, so a `scope` parameter is refused.

| Answer | Means | Do |
| --- | --- | --- |
| 200 | The token | Use it until shortly before `expires_in` |
| 400 `invalid_request` | The form is malformed, repeats a field, lacks `grant_type`, or sends the credentials both ways | Fix the request |
| 400 `unsupported_grant_type` | Not `client_credentials`. The other grants here, where the server has them, are for [apps that people connect](let-people-connect-apps.md) | Use the client credentials grant |
| 400 `invalid_scope` | A `scope` was sent | Leave it out |
| 400 `invalid_target` | A `resource` was sent that is no part of this API which takes tokens of its own. None does yet | Leave it out: the token is then for REST and GraphQL |
| 401 `invalid_client` | Unknown client id; a wrong, expired or revoked secret; or no credentials. The answer does not say which | Check the secret store; if the secret was rotated away, alert a person |
| 404 `identity.provider_managed` | The server is behind an identity provider | None yet: see [Behind an identity provider](#behind-an-identity-provider) |
| 429 `temporarily_unavailable` | Your address asked for more tokens than `AUTH_LIMIT_TOKEN_PER_ADDRESS` allows, 300 in a 15-minute window by default, whichever service accounts asked ([ADR 0038](../adr/0038-limit-attempts.md)) | Wait as many seconds as `Retry-After` says. Ask for a token once and use it until it nearly expires, rather than for each call |
| 500 `server_error` | Something failed on the server, such as its database or the cache server that counts attempts. The cause is in the server's log, not the answer. RFC 6749 defines this error for the authorization endpoint only; the token endpoint uses it to keep OAuth's form | Try again with backoff; alert a person if it lasts |

## 5. Call the API

Send the access token as any caller does:

```sh
curl http://localhost:8080/api/v1/users -H "Authorization: Bearer $ACCESS_TOKEN"
```

GraphQL takes the same header. A 403 `authorization.denied` means its roles, groups and policies do not allow the call: give it what it needs (step 2). Never give it `admin` to make a 403 go away.

## 6. Rotate its secrets

The service rotates its own secrets on a schedule, with its own access token: `IdentitySelfService`, which `service` holds, allows it for itself and no other service account, also where `ACCESS_ADMINS` lists the admins and not this one. Rotate well before expiry, such as every 30 days for 90-day secrets. Alert a person when a rotation fails.

The secret store holds two entries: `current`, which every copy of the service uses, and `previous`, which is empty except while a switch is under way. A run that stops part way leaves both set, and the next run finishes the switch before it starts another, so the old secret is never revoked while a copy may still use it.

1. **Get an access token** with `current`, and keep the `id` of `current` and of `previous`, if any.
2. **List its secrets:** `GET /api/v1/service-accounts/{id}/secrets`. It lists the working secrets, newest first, with when each expires and was last used, but never the secrets themselves.
3. **Finish an unfinished switch.** If `previous` is set, an earlier run stopped after it stored the new secret. Wait until every copy of the service uses `current` (step 7), then revoke `previous` (`DELETE /api/v1/service-accounts/{id}/secrets/{secret}`) and clear it. A second revocation answers 204 again, and 404 `identity.unknown_client_secret` once the secret is deleted, `AUTH_TOKEN_RETENTION_DAYS` (30 days by default) after it stopped working: both mean it is done.
4. **Revoke every listed secret that is neither `current` nor `previous`.** An earlier run that stopped after creating a secret and before storing it leaves one behind, and only two can work at once.
5. **Create the next secret:** `POST /api/v1/service-accounts/{id}/secrets`. A third answers 409 `identity.too_many_client_secrets`.
6. **Store it** as `current`, and the old secret as `previous`, in one write.
7. **Switch to it.** Get access tokens with the new secret. Wait until every copy of the service has read it from the store.
8. **Revoke `previous`, then clear it.** It stops working at once, and so do the access tokens bought with it: switch every copy before this step.

If the service stops at any step, the secret that every copy uses still works: before step 6, `current` is the old secret, and from step 6 on, the old one stays until step 3 or 8 of a run finds every copy switched. Over GraphQL the fields are `clientSecrets`, `createClientSecret` and `revokeClientSecret`.

An admin can do the same for any service account: rotate a leaked secret, or revoke them all. To make rotation an admin's job only, detach `IdentitySelfService` from `service`, or attach a policy that denies `identity:CreateClientSecret` on one service account.

## 7. Revoke or delete

- **Revoke a secret** with `DELETE /api/v1/service-accounts/{id}/secrets/{secret}`. The secret stops working at once.
- **Delete the service account** with `DELETE /api/v1/service-accounts/{id}`. That deletes its secrets, and takes away its roles, groups and policies. If it fails halfway, delete it again: until then the account may stay, while its tokens are refused, for an hour, a minute and twice `APP_REQUEST_TIMEOUT_SECS`.
- **Their access tokens stop at once too**, on every instance that shares the list of revoked tokens ([ADR 0026](../adr/0026-revoke-access-tokens.md)): those a revoked secret bought, and all of a deleted service account's.
- **Each is recorded**, with who did it and when, as are creating a service account and its secrets ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). An admin reads the records with `GET /api/v1/identity/changes?principal=<id>`, the newest first. `GET /api/v1/access/changes?principal=<id>` lists what was given to the service account itself, or taken from it: roles, group memberships and its own policies. A change to a group or a role it holds, or to a policy, names that group, role or policy, not the service account.

To find what the service account could do, and who changed it, follow the URNs that the records name. Read every page of each list, repeating the query with `after=<nextCursor>`, and encode each URN in the query: a policy's name may hold a `+`, which a query reads as a space.

1. `GET /api/v1/access/changes?principal=<id>` names the groups it joined or left (the `resource` of `access:AddGroupMember` and `access:RemoveGroupMember`), the roles it was given or lost (the `resource` of `access:AssignRole` and `access:RevokeRole`), and its own policies (the `related` of `access:AttachUserPolicy` and `access:DetachUserPolicy`).
2. `GET /api/v1/access/changes?resource=<URN>` for each group names the roles it held (the `resource` of `access:AssignGroupRole` and `access:RevokeGroupRole`) and its policies (the `related` of `access:AttachGroupPolicy` and `access:DetachGroupPolicy`). Deleting the group is one record there, which took it from every member at once.
3. The same query for each role names the policies attached to it or detached from it (the `related` of `access:AttachRolePolicy` and `access:DetachRolePolicy`), and shows its deletion. Include `urn:bento::access:role/service`: every service account holds it without a record. Then read the policies that each role holds now, which `GET /api/v1/roles` lists. When startup installs a built-in, it records `access:PutPolicy` on the policy, or `access:PutRole` on the role, and no record names the attachment between them, such as `IdentitySelfService` on `service`. When a release retires a built-in policy, one `access:DeletePolicy` record, naming only the policy, detaches it from every role.
4. The same query for each policy shows each edit of its document (`access:PutPolicy`).

The records show when a policy was edited, and by whom, not the document: `GET /api/v1/policies/{name}` shows what it allows now, and what it allowed before an edit needs another source, such as a backup of the database. What was given before the release that records changes has no record. While the service account exists, `GET /api/v1/service-accounts/{id}/groups`, `/roles` and `/policies` list what it holds now; once it is deleted, they answer 404.

When a secret may have leaked:
1. Revoke it.
2. Check `lastUsedAt` on the listed secrets for use you cannot explain.
3. Check for a secret that nobody created, or a revocation nobody made. A thief with the service account's token can create one, and revoke the owner's. `GET /api/v1/identity/changes?principal=<id>` lists each creation and revocation of its secrets, with the user or service account that made it (`actorKind`, `actorId`) and the secret (`related`). A page holds 20 records, or up to 100 with `limit=100`. Read the next page with the same query and `after=<nextCursor>`, until the records reach back to before the secret could have leaked.
4. If in doubt, delete the service account and create a new one.

## Behind an identity provider

With `AUTH_PROVIDER=oidc`, the token endpoint and the service-account routes answer 404 `identity.provider_managed`. A provider's machine-to-machine tokens, such as Auth0's client credentials, Entra ID's app-only tokens or Cognito's client credentials, name no user. So they are refused ([what callers see](use-an-identity-provider.md#what-callers-see)). Making them principals is [not included yet](../architecture.md#not-included-yet).

## Test it

End to end, as `server/tests/api/service_accounts.rs` does: an admin creates the service account and its secret, the test posts the form to `/api/v1/auth/token`, then calls the API with the token it gets.
