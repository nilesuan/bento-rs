# API and event contract

| Field | Value |
|---|---|
| Document ID | DOC-12 |
| Product or service | Bento, the Rust API framework: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-06 |
| Review trigger | When a route, a GraphQL field, a wire type, an error code, authentication, a limit or the compatibility policy changes: at least when `server/schema.graphql`, an `api` crate, `framework/src/app.rs`, `framework/src/auth.rs` or `shared/web` changes |
| Related work | [Architecture](../architecture.md); ADRs [0008](../adr/0008-identity-module.md), [0009](../adr/0009-access-module.md), [0015](../adr/0015-identity-providers.md), [0025](../adr/0025-service-accounts.md), [0038](../adr/0038-limit-attempts.md), [0042](../adr/0042-erase-a-user-in-every-module.md), [0165](../adr/0165-let-people-connect-apps-on-a-page-of-this-server.md); [PRD](prd.md), [non-functional requirements](nonfunctional-requirements.md), [threat model](threat-model.md), [known issues](known-issues.md), [technical debt](tech-debt.md); [SECURITY.md](../../SECURITY.md) |

## Contract identity

- **API or event name and version:** the bento HTTP API: REST under `/api/v1`, and a GraphQL schema without a version at `/graphql`. The software is 0.5.0 ([Cargo.toml](../../Cargo.toml)), released as `v0.5.0` on 2026-12-31 ([status](status.md#boundary-decision-and-updates)); 0.4.0 was released as `v0.4.0` on 2026-12-27, 0.3.0 as `v0.3.0` on 2026-12-25, 0.2.0 as `v0.2.0` on 2026-12-23, and 0.1.0 as `v0.1.0` on 2026-12-11. Only the OpenAPI document reports the version, as its `info.version`, where `APP_OPENAPI=true` serves it.
- **Producer and consumers:** the `bento` binary ([app.rs](../../framework/src/app.rs)), owned by the Maintainer. Consumers: Unknown; no client is in the repository. The identity emails assume a web app at `APP_WEB_URL` whose `/verify-email` and `/reset-password` pages read the token from their address, after the `#` since #416 ([ADR 0138](../adr/0138-put-the-token-of-an-emailed-link-after-the-hash.md)), and post it to the API ([mailer.rs](../../modules/identity/infrastructure/src/mailer.rs)).
- **Authoritative machine-readable schema:** for GraphQL, [`server/schema.graphql`](../../server/schema.graphql), generated and checked by a test. For REST, [`server/openapi.json`](../../server/openapi.json), an OpenAPI 3.1 document generated from each module's `api/src/rest.rs` and `api/src/dto.rs`, checked by a test, and served at `GET /api/openapi.json` where `APP_OPENAPI=true` ([ADR 0078](../adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md)); it closes [KI-08](known-issues.md). GraphQL shares the wire types ([ADR 0004](../adr/0004-rest-and-graphql-share-use-cases.md)), and the schema's descriptions name the REST bodies.
- **Environments and base addresses:** `http://localhost:8080` in development ([README](../../README.md)), and port 8080 in the image ([Dockerfile](../../Dockerfile)). Plain HTTP, so TLS ends in front. No deployed environment is defined ([build and deployment](build-and-deployment.md)).
- **Compatibility and deprecation policy:** [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md), since 2026-12-06. It defines a breaking change; a field or route is deprecated for at least one release before it goes (`@deprecated` in GraphQL; `Deprecation` and `Sunset` headers over REST); GraphQL has no versions, and `/api/v2` is only for a change that adding routes cannot make; before Bento's 1.0.0, a minor release may break the example API, never without notice in the changelog. Error codes are never changed or reused ([ADR 0006](../adr/0006-one-error-model.md)).

**Each project sets** its document ID, consumers, addresses and compatibility policy, and updates this document for its [configuration](../architecture.md#configuration) (`AUTH_PROVIDER`, `AUTH_JWT_ISSUER` or `AUTH_OIDC_*`, `AUTH_LIMIT_*`, `AUTH_CONNECTED_APPS`, `APP_PUBLIC_URL`, `APP_WEB_URL`, `APP_CORS_ALLOWED_ORIGINS`, `APP_ALLOWED_HOSTS`, `APP_GRAPHQL`, `APP_GRAPHIQL`, `APP_GRAPHQL_INTROSPECTION`, `FILES_ENABLED`, `FILES_MAX_BYTES`, `FILES_MAX_UPLOADS`, `FILES_MAX_DOWNLOADS`, `APP_REQUEST_TIMEOUT_SECS`), built-in policies and modules ([new project](../guides/new-project.md)).

## Operations

[Architecture: HTTP surface](../architecture.md#http-surface) lists the routes; these tables add each one's GraphQL field, default holders and notable errors, which [Errors and recovery](#errors-and-recovery) explains. Module paths are under `/api/v1`, checked against each `rest.rs` at `c615b15`. Since #439, `/graphql` and the routes and fields of files are there only where a deployment turns them on, and those of a project's own module may be turned off: a path then answers 404 `request.unknown_route`, and a field is not in the schema ([switches](../architecture.md#switches)). Where REST answers 404 for one item, the GraphQL lookup returns null, and `me` does where REST answers 401. A mutation whose route answers 202 or 204 returns `Boolean!`, always `true`.

### Authentication on the wire

See [who is calling](../architecture.md#who-is-calling) and [what callers see](../guides/use-an-identity-provider.md#what-callers-see). On the wire:

- `Authorization: Bearer <access token>`, the scheme in any case, for REST and GraphQL. No cookies or API keys ([auth.rs](../../framework/src/auth.rs)).
- Programs get their access token from `POST /api/v1/auth/token`, by OAuth 2.0's client credentials grant, and send it the same way. Its `sub` and `client_id` are the service account's id ([service accounts](#service-accounts)).
- An app that a person let into their account gets its tokens from the same endpoint, with its code and then its refresh token, where `AUTH_CONNECTED_APPS` lets apps in ([connected apps](#connected-apps)). Its access token's `sub` is the person's id, its `client_id` the app's address, and its `aud` the one part of the API that it opens. REST and GraphQL refuse every token that has an `aud`, as they do a forged one; only with `AUTH_PROVIDER=oidc` does the provider's `aud` count.
- A refused token makes the caller anonymous. What needs a caller then fails: over REST with a 401 and `WWW-Authenticate: Bearer error="invalid_token"`, over GraphQL with an `UNAUTHENTICATED` error in a 200 response. Every response to a request with a refused token carries that header, GraphQL's included, so a client can tell it from no token. `me` is null.
- With built-in accounts, the default, access tokens last 900 seconds (`expiresIn`) and sessions end after 30 days unused, unless configured otherwise. Two refreshes at once count as a reuse, which revokes the session. So does signing out of every other session with a token that a refresh has used: send the newest one, and not while a refresh is under way. Verification links last 48 hours, reset links 1 hour.
- With `AUTH_PROVIDER=oidc`, the ten account operations, the token endpoint, the service-account operations, the list of identity's changes included, and all that is about [connected apps](#connected-apps), answer 404 `identity.provider_managed` once the body is read. A valid token that cannot be given a user ends a request to any route but the probes with 403 `identity.email_required` or `identity.email_unverified`, or 409 `users.email_taken` or `users.erasure_pending`; one whose user cannot be looked up ends any request with 500.

### Who may call

The third column is the action that the use case asks for ([what they may do](../architecture.md#what-they-may-do)): refused, an anonymous caller gets 401 `authentication.required`, and a user or a service account 403 `authorization.denied`. **Hidden**: the resource's 404 instead. **Readers 403**: 403 if the caller may read the resource, else 404. In brackets, the default holders: **own** is every signed-in user, for their own data; **self** is every service account, for itself; **support** is that role; **everyone** includes anonymous callers and service accounts. Without brackets, only `admin`. A **page** is a REST list body.

### Identity

[rest.rs](../../modules/identity/api/src/rest.rs). A session is a `SessionDto`, with `Cache-Control: no-store` over REST only.

| Route | GraphQL | Who may call | Success | Notable errors |
|---|---|---|---|---|
| `POST /auth/sign-up` | `signUp` | Public | 201 session | 409 `users.email_taken`, `identity.account_exists`; 422 `identity.weak_password`, `users.invalid_email`, `users.invalid_name`; 429 `identity.too_many_attempts` |
| `POST /auth/sign-in` | `signIn` | Public | 200 session | 401 `identity.invalid_credentials`; 429 `identity.too_many_attempts` |
| `POST /auth/refresh` | `refreshSession` | Public | 200 session | 401 `identity.invalid_refresh_token` |
| `POST /auth/sign-out` | `signOut` | Public | 204, even for an unknown token. The session's access tokens stop at once | — |
| `POST /auth/sign-out-others` | `signOutOtherSessions` | Public | 204. The user's other sessions end, and their access tokens stop at once. The token is not spent | 401 `identity.invalid_refresh_token` |
| `POST /auth/verify-email` | `verifyEmail` | Public | 204 | 422 `identity.invalid_link` |
| `POST /auth/resend-verification` | `resendEmailVerification` | Signed in | 204 | 429 `identity.too_many_attempts` |
| `POST /auth/request-password-reset` | `requestPasswordReset` | Public | 202, account or not; a job emails the link | 429 `identity.too_many_attempts`, account or not |
| `POST /auth/reset-password` | `resetPassword` | Public | 204; ends the user's sessions | 422 `identity.invalid_link`, `identity.weak_password` |
| `POST /auth/change-password` | `changePassword` | `identity:ChangePassword` on oneself (own, but not service accounts) | 200 session: a new one. Every other ends, the caller's included, and their access tokens stop at once | 422 `identity.wrong_password`, `identity.weak_password`, `identity.same_password`; 429 `identity.too_many_attempts` |

### Service accounts

[rest.rs](../../modules/identity/api/src/rest.rs) and [oauth.rs](../../modules/identity/api/src/oauth.rs); [ADR 0025](../adr/0025-service-accounts.md); [guide](../guides/call-the-api-from-another-service.md). A service account's id is its OAuth client id.

| Route | GraphQL | Who may call | Success | Notable errors |
|---|---|---|---|---|
| `POST /auth/token` | — | A service account, with its id and a client secret; or an app, with its code or its refresh token ([connected apps](#connected-apps)) | 200 `{access_token, token_type, expires_in}`, and for an app the next `refresh_token`, with `no-store` | OAuth's, below; 429 `temporarily_unavailable` |
| `GET /service-accounts` | `serviceAccounts` | `identity:ListServiceAccounts`, then `identity:ListServiceAccounts` and `identity:GetServiceAccount` on each service account of the page | 200 page | 403 `authorization.denied` for a page that holds a service account, when the caller may not read them ([ADR 0077](../adr/0077-ask-about-each-user-policy-and-service-account-a-list-returns.md)) |
| `POST /service-accounts` | `createServiceAccount` | `identity:CreateServiceAccount` | 201 | 409 `identity.service_account_name_taken`; 422 `identity.invalid_service_account_name`, `identity.invalid_description` |
| `GET /service-accounts/{id}` | `serviceAccount` | `identity:GetServiceAccount` (self) | 200 | 404 `identity.unknown_service_account` |
| `DELETE /service-accounts/{id}` | `deleteServiceAccount` | `identity:DeleteServiceAccount` | 204; its secrets, roles, groups and policies go too | 404 `identity.unknown_service_account` |
| `GET /service-accounts/{id}/secrets` | `clientSecrets` | `identity:ListClientSecrets` (self) | 200: those that work, the newest first, never the secrets | 404 `identity.unknown_service_account` |
| `POST /service-accounts/{id}/secrets` | `createClientSecret` | `identity:CreateClientSecret` (self) | 201, with the secret this once, and `no-store` over REST | 404 `identity.unknown_service_account`; 409 `identity.too_many_client_secrets`; 422 `identity.invalid_secret_lifetime` |
| `DELETE /service-accounts/{id}/secrets/{secret}` | `revokeClientSecret` | `identity:RevokeClientSecret` (self) | 204, again for a revoked one | 404 `identity.unknown_client_secret` |
| `GET /identity/changes` | `identityChanges` | `identity:ListChanges` | 200 page of records, the newest first | 422 `request.invalid_query` |

Creating and deleting a service account, and creating and revoking a client secret, each save a record of who did it and when, in the same transaction ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). A revocation that finds the secret revoked already records nothing. `GET /identity/changes` lists the records, narrowed by `actor`, `principal` (the service account) and `resource` (a service account's URN, or a client secret's, `urn:bento::identity:client-secret/<id>`), as [records of changes](#records-of-changes) describes.

**The token endpoint speaks OAuth, not this API's dialect** ([RFC 6749, sections 4.4 and 5](https://www.rfc-editor.org/rfc/rfc6749#section-4.4)), so that OAuth client libraries work unchanged.
- The request is form-encoded: `grant_type=client_credentials`, with the credentials in HTTP Basic, or as `client_id` and `client_secret` in the form, not both. What an app sends is under [connected apps](#connected-apps).
- Fields are snake_case, and a service account gets no refresh token.
- Behind an identity provider, it answers 404 `identity.provider_managed` in problem details, as the other `/auth` routes do.
- Answers that the server gives in the endpoint's place are problem details, as on any route, such as a 500 when an access token sent with the request cannot be checked, or the timeout's 503 `request.timeout`. The limits on requests are the exception: past them, the endpoint answers 429 `temporarily_unavailable` in OAuth's form, and while they cannot be counted, 500 `server_error` ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)).
- Every other error is `{"error", "error_description"}`, not problem details, with `Cache-Control: no-store`, an internal failure's included:

| `error` | Status | When |
|---|---|---|
| `invalid_request` | 400 | The form is malformed or repeats a field, `grant_type` or something that the grant takes is missing, or the credentials come both ways |
| `unsupported_grant_type` | 400 | The grant is not `client_credentials`, nor, where `AUTH_CONNECTED_APPS` lets apps in, `authorization_code` or `refresh_token`. Or it is one of those two, and the feature `identity:ConnectedApps` is off for the person: the code or token that the app sent is not used up |
| `invalid_grant` | 400 | An app's code or refresh token is unknown, expired, used, revoked, or another app's; the code's `redirect_uri` or `code_verifier` is wrong; or its person is gone. The answer does not say which |
| `invalid_target` | 400 | A `resource` that this server gives the client no token for: a part of the API that there is not, or not the one that the person let the app into. A service account may name none yet |
| `invalid_scope` | 400 | A `scope` was sent: policies decide what the token allows |
| `invalid_client` | 401, with `WWW-Authenticate: Basic realm="bento"`, the program's name | No credentials, an unknown client id, or a wrong, expired or revoked secret: the answer does not say which. Or an app whose host `AUTH_CONNECTED_APPS` does not name, or that sends a secret or an `Authorization` header |
| `temporarily_unavailable` | 429, with `Retry-After` in seconds | The caller's address asked for more tokens of service accounts than `AUTH_LIMIT_TOKEN_PER_ADDRESS` allows in the window, whatever the credentials ([ADR 0038](../adr/0038-limit-attempts.md)). An app's requests are not counted there, since what it shows cannot be guessed. RFC 6749 names no token-endpoint error for it; this is its word at the authorization endpoint |
| `server_error` | 500 | Something failed that the client cannot fix, such as the database, or the cache server that counts attempts. The cause is logged, never sent. RFC 6749 defines this error for the authorization endpoint only (section 4.1.2.1); the token endpoint answers with it to keep OAuth's form |

### Connected apps

[authorize.rs](../../modules/identity/api/src/authorize.rs), [rest.rs](../../modules/identity/api/src/rest.rs) and [oauth.rs](../../modules/identity/api/src/oauth.rs); [ADR 0165](../adr/0165-let-people-connect-apps-on-a-page-of-this-server.md); [guide](../guides/let-people-connect-apps.md). An app's OAuth client id is the address of the document that describes it. Without `AUTH_CONNECTED_APPS`, the first two routes answer 404 `identity.connected_apps_off`, and the token endpoint has neither of an app's grants. While the feature `identity:ConnectedApps` is off, the first two answer 404 `feature.unavailable`, every token of an app is refused, and its grants answer `unsupported_grant_type`; no connection ends, and the app goes on once the feature is on again. The last two routes answer as ever, with or without either.

| Route | GraphQL | Who may call | Success | Notable errors |
|---|---|---|---|---|
| `GET /auth/authorize`, with the query that the app opened the page with | — | Public; feature `identity:ConnectedApps`, on for anyone at all | 200 `{host, name, resource, returnsTo, returnsToThisComputer, declineUrl}`, with `no-store`. Only `host` is proved; `name` is what the app calls itself, or null | 403 `identity.app_not_allowed`; 422 `identity.invalid_app_request`, `identity.unreadable_app`, `identity.invalid_target`; 429 `identity.too_many_attempts`; 404 `feature.unavailable` while it is off |
| `POST /auth/authorize`, with the same query, and `{email, password}` | — | Public; then, of the user whose password it is, the feature `identity:ConnectedApps`, and `identity:ConnectApp` (own, but not service accounts) | 200 `{returnUrl}`, with `no-store`: the address to send the browser to, which holds the app's code | 401 `identity.invalid_credentials`; 403 `authorization.denied`; and those of `GET` |
| `GET /auth/connected-apps?userId` | `connectedApps` | `identity:ListConnectedApps`, then again on each app of the page (own, but not service accounts) | 200 page: those that still work, of the caller unless `userId` names another | 403 `authorization.denied` for someone else's |
| `DELETE /auth/connected-apps/{id}` | `disconnectApp` | `identity:DisconnectApp` (own, but not service accounts); readers 403 | 204, again for one that has ended. Its access tokens stop at once, and it gets no more | 404 `identity.unknown_connected_app` |

**What an app sends is OAuth 2.1's** ([authorization code grant](https://datatracker.ietf.org/doc/html/draft-ietf-oauth-v2-1)), which the page's query and the token endpoint take by OAuth's names:
- To `GET /oauth/authorize`, in the person's browser: `response_type=code`, `client_id`, `redirect_uri`, `code_challenge`, `code_challenge_method=S256` and `resource`, all required, and `state`, which comes back as it was. A `scope` is refused, a parameter that comes twice too, and any other is ignored. Whatever is wrong with the request, the person is told on the page, and the browser is not sent to the app.
- Back at its `redirect_uri`, it gets `code`, `state` and `iss`, or `error=access_denied`, `state` and `iss` if the person said no. An `http` address on `localhost`, `127.0.0.1` or `[::1]`, which is a program on the person's own computer, may have any port, whatever the one in the app's document.
- To `POST /api/v1/auth/token`, with `client_id` in the form and no secret: `grant_type=authorization_code`, `code`, `code_verifier`, and `redirect_uri` and `resource` if it wants to say them again; then `grant_type=refresh_token`, `refresh_token`, and `resource` if it likes. Each refresh token works once, and brings the next.
- A code works once, for 60 seconds. One that comes back after its use, or a refresh token that does, ends the connection.
- **No part of the API is a `resource` yet**: until one is (#422), every app is told `identity.invalid_target`.

Letting an app in, and disconnecting it, each save a record of who did it and when, in the same transaction, as `identity:ConnectApp` and `identity:DisconnectApp` on `urn:bento::identity:connected-app/<id>`, with the user as its principal. It never says which app. Another disconnect records nothing, and nor does an end that comes with the person's sessions.

### Users

[rest.rs](../../modules/users/api/src/rest.rs).

| Route | GraphQL | Who may call | Success | Notable errors |
|---|---|---|---|---|
| `GET /users/me` | `me` | Signed in; `users:GetUser` (own) | 200 | — |
| `GET /users/{id}` | `user` | `users:GetUser` (own, support); hidden | 200 | 404 `users.not_found` |
| `GET /users` | `users` | `users:ListUsers`, then `users:ListUsers` and `users:GetUser` on each user of the page (support) | 200 page | 403 `authorization.denied` for a page that holds a user, when the caller may not read them ([ADR 0077](../adr/0077-ask-about-each-user-policy-and-service-account-a-list-returns.md)) |
| `DELETE /users/{id}` | `deleteUser` | `users:DeleteUser`; readers 403 | 204 (GraphQL: `true`) once the account is gone; a `users:EraseUserData` job erases the rest of the user's data in every module ([erasing a user](../architecture.md#erasing-a-user)) | 404 `users.not_found`; 409 `users.id_of_service_account` |

Each deletion saves a record of who deleted the user, and when, in the transaction that deletes the account ([ADR 0049](../adr/0049-record-every-admin-action.md)). Admins read it in [the one list](#audit), at `GET /audit/changes`, as `users:DeleteUser` on `urn:bento::users:user/<id>`, with the user as its principal. If the request fails once the erasure is queued, the job deletes the account, and the record still names the admin ([ADR 0052](../adr/0052-record-an-account-the-erasure-job-deletes-as-the-admins-deletion.md)).

### Access

[rest.rs](../../modules/access/api/src/rest.rs). The routes under `/service-accounts/{id}` act as those under `/users/{id}` do, with the same actions. Listing a service account's roles, groups and policies, and attaching or detaching a policy, act on `urn:bento::identity:service-account/<id>`. Giving and taking a role act on the role, `urn:bento::access:role/<role>`, with `access:AssignRole` and `access:RevokeRole`, for a user and a service account alike. A `/users/{id}` route given a service account's id, or the other way round, answers 404 `access.unknown_user` or `access.unknown_service_account`.

| Route | GraphQL | Who may call | Success | Notable errors |
|---|---|---|---|---|
| `GET /policies` | `policies` | `access:ListPolicies`, then `access:ListPolicies` and `access:GetPolicy` on each policy | 200 | 403 `authorization.denied` when the caller may not read policies ([ADR 0077](../adr/0077-ask-about-each-user-policy-and-service-account-a-list-returns.md)) |
| `GET /policies/{name}` | `policy` | `access:GetPolicy` | 200 | 404 `access.unknown_policy` |
| `PUT /policies/{name}` | `putPolicy` | `access:PutPolicy` | 200, even on create | 409 `access.built_in_policy`, `access.changed_concurrently`; 422 `access.invalid_policy` |
| `DELETE /policies/{name}` | `deletePolicy` | `access:DeletePolicy` | 204 | 404 `access.unknown_policy`; 409 `access.policy_in_use`, `access.built_in_policy` |
| `GET /roles` | `roles` | `access:ListRoles` | 200 | — |
| `PUT /roles/{role}` | `putRole` | `access:PutRole` | 200 | 409 `access.built_in_role`, `access.changed_concurrently`; 422 `access.invalid_role_name` |
| `DELETE /roles/{role}` | `deleteRole` | `access:DeleteRole` | 204 | 404 `access.unknown_role`; 409 `access.built_in_role` |
| `PUT /roles/{role}/policies/{policy}` | `attachRolePolicy` | `access:AttachRolePolicy` | 204 | 404 `access.unknown_role`, `access.unknown_policy` |
| `DELETE /roles/{role}/policies/{policy}` | `detachRolePolicy` | `access:DetachRolePolicy` | 204 | — |
| `GET /users/{id}/roles` | `userRoles` | `access:ListUserRoles` (own) | 200, without `authenticated` | — |
| `PUT /users/{id}/roles/{role}` | `assignRole` | `access:AssignRole` | 204 | 404 `access.unknown_user`, `access.unknown_role`; 422 `access.implicit_role` |
| `DELETE /users/{id}/roles/{role}` | `revokeRole` | `access:RevokeRole` | 204 | 422 `access.implicit_role` |
| `GET /users/{id}/groups` | `userGroups` | `access:ListUserGroups` (own) | 200 | — |
| `GET /users/{id}/policies` | `userPolicies` | `access:ListUserPolicies` (own) | 200: those attached to the user, not through a role or a group | — |
| `PUT /users/{id}/policies/{policy}` | `attachUserPolicy` | `access:AttachUserPolicy` | 204 | 404 `access.unknown_user`, `access.unknown_policy` |
| `DELETE /users/{id}/policies/{policy}` | `detachUserPolicy` | `access:DetachUserPolicy` | 204 | 404 `access.unknown_policy` |
| `GET /service-accounts/{id}/roles` | `serviceAccountRoles` | `access:ListUserRoles` | 200, without `service` | — |
| `PUT /service-accounts/{id}/roles/{role}` | `assignServiceAccountRole` | `access:AssignRole` | 204 | 404 `access.unknown_service_account`, `access.unknown_role`; 422 `access.implicit_role` |
| `DELETE /service-accounts/{id}/roles/{role}` | `revokeServiceAccountRole` | `access:RevokeRole` | 204 | 422 `access.implicit_role` |
| `GET /service-accounts/{id}/groups` | `serviceAccountGroups` | `access:ListUserGroups` | 200 | — |
| `GET /service-accounts/{id}/policies` | `serviceAccountPolicies` | `access:ListUserPolicies` | 200: those attached to it, not through a role or a group | — |
| `PUT /service-accounts/{id}/policies/{policy}` | `attachServiceAccountPolicy` | `access:AttachUserPolicy` | 204 | 404 `access.unknown_service_account`, `access.unknown_policy` |
| `DELETE /service-accounts/{id}/policies/{policy}` | `detachServiceAccountPolicy` | `access:DetachUserPolicy` | 204 | 404 `access.unknown_policy` |
| `GET /groups` | `groups` | `access:ListGroups` | 200 | — |
| `PUT /groups/{group}` | `putGroup` | `access:PutGroup` | 200, even on create | 409 `access.changed_concurrently`; 422 `access.invalid_group_name` |
| `DELETE /groups/{group}` | `deleteGroup` | `access:DeleteGroup` | 204 | 404 `access.unknown_group` |
| `GET /groups/{group}/members` | `groupMembers` | `access:ListGroupMembers` | 200, a page | 404 `access.unknown_group` |
| `PUT /groups/{group}/members/{id}` | `addGroupMember` | `access:AddGroupMember`; the id is a user's or a service account's | 204 | 404 `access.unknown_group`, `access.unknown_principal` |
| `DELETE /groups/{group}/members/{id}` | `removeGroupMember` | `access:RemoveGroupMember` | 204 | 404 `access.unknown_group` |
| `PUT /groups/{group}/roles/{role}` | `assignGroupRole` | `access:AssignGroupRole`, with `access:GroupName` | 204 | 404 `access.unknown_group`, `access.unknown_role`; 422 `access.implicit_role` |
| `DELETE /groups/{group}/roles/{role}` | `revokeGroupRole` | `access:RevokeGroupRole`, with `access:GroupName` | 204 | 404 `access.unknown_group`, `access.unknown_role`; 422 `access.implicit_role` |
| `PUT /groups/{group}/policies/{policy}` | `attachGroupPolicy` | `access:AttachGroupPolicy` | 204 | 404 `access.unknown_group`, `access.unknown_policy` |
| `DELETE /groups/{group}/policies/{policy}` | `detachGroupPolicy` | `access:DetachGroupPolicy` | 204 | 404 `access.unknown_group`, `access.unknown_policy` |
| `GET /access/changes` | `accessChanges` | `access:ListChanges` | 200 page of records, the newest first | 422 `request.invalid_query` |

Where another request deletes the role, the policy or the group that one of them names at the same moment, a `PUT` that gives it answers 404, as for one that never was, and any other `PUT` or `DELETE` above 409 `access.changed_concurrently`: neither changes anything. Every one that changes something saves a record of who did it and when, in the same transaction; one that changes nothing, such as attaching a policy twice, records nothing ([ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). Installing the built-ins at startup, and `bento grant-role`, `attach-policy` and `detach-policy`, record the system as the actor. Deleting a service account takes away what it was given, and that is recorded here as well as in identity: one record, with identity's action, `identity:DeleteServiceAccount`, the service account's URN as `resource` and its id as `principalId`.

#### Records of changes

`GET /access/changes`, `GET /identity/changes` and `GET /audit/changes`, and the GraphQL fields `accessChanges`, `identityChanges` and `auditChanges`, return the same record, a `Change`:

| Field | Meaning |
|---|---|
| `id` | The record's id, a UUIDv7 |
| `changedAt` | When the change was made |
| `actorKind` | `USER`, `SERVICE_ACCOUNT`, `SYSTEM` (startup, or a `bento` command) or `ANONYMOUS` |
| `actorId` | The user's or service account's id; null for `SYSTEM` and `ANONYMOUS` |
| `action` | The action the use case asked for, such as `access:AssignRole` |
| `resource` | What it acted on, by URN, such as `urn:bento::access:role/support`; a role given to a group is the role, a policy attached to a user is the user, and what a deleted service account held, taken away, is the service account. The URNs of policies, roles and groups hold their names |
| `related` | The other resource it linked or unlinked, or the client secret, by URN; or null |
| `principalId` | The user or service account it gave something to or took it from, or the service account concerned; or null |

The query takes `actor` (a UUID), `principal` (a UUID) and `resource` (a URN, matched against `resource` and `related`), each narrowing the list, and `limit`, `after` and `before` as every page does; GraphQL takes the same filters with `first`, `after`, `last` and `before`. Only `AdministratorAccess` allows `access:ListChanges`, `identity:ListChanges` and `audit:ListChanges` out of the box. Records are never changed or deleted. With `AUTH_PROVIDER=oidc`, `GET /identity/changes` answers 404 `identity.provider_managed`, as the other service-account operations do.

### Orders

[rest.rs](../../modules/orders/api/src/rest.rs), an example module.

| Route | GraphQL | Who may call | Success | Notable errors |
|---|---|---|---|---|
| `POST /orders` | `placeOrder` | Signed in; `orders:PlaceOrder` (own) | 201 | 422 `orders.invalid_total`, `orders.total_too_large`, `orders.unknown_customer` |
| `GET /orders?customerId` | `orders` | `orders:ListOrders`, then `orders:ListOrders` and `orders:GetOrder` on each order of the page (own, support) | 200 page | 403 `authorization.denied` for a page that holds an order the caller may not read ([ADR 0071](../adr/0071-ask-about-each-item-a-list-returns.md)) |
| `GET /orders/{id}` | `order` | `orders:GetOrder` (own, support); hidden | 200 | 404 `orders.not_found` |
| `POST /orders/{id}/cancel` | `cancelOrder` | `orders:CancelOrder` (own); readers 403 | 200 | 404 `orders.not_found`; 409 `orders.already_cancelled`, `orders.changed_concurrently` |
| `POST /orders/{id}/reorder` | `reorder` | Feature `orders:Reorder`; `orders:GetOrder`, `orders:PlaceOrder` (own) | 201 | 404 `feature.unavailable` while it is off |

A cancel of someone else's order, by an admin or anyone else a policy lets cancel it, saves a record of who cancelled it, and when, in the transaction that saves the order cancelled ([ADR 0054](../adr/0054-record-what-someone-does-to-another-users-data.md)). Admins read it in [the one list](#audit), at `GET /audit/changes`, as `orders:CancelOrder` on `urn:bento::orders:order/<id>`, with the order's customer as its principal, at the order's `cancelledAt`. A customer's cancel of their own order, a request that fails, and the erasure of a deleted user's orders record nothing.

### Files

[rest.rs](../../modules/files/api/src/rest.rs) ([files](../architecture.md#files)). An upload's `Content-Type` defaults to `application/octet-stream`. Where it is a type whose files begin in a way of their own, the content must begin so, or the upload gets 422 `files.content_type_mismatch` and nothing is stored ([ADR 0162](../adr/0162-refuse-an-upload-that-does-not-begin-as-files-of-its-type-do.md)): `image/png` and `image/x-png`; `image/jpeg`, `image/jpg` and `image/pjpeg`; `image/gif`; `image/webp`; `image/bmp`, `image/x-bmp` and `image/x-ms-bmp`; `image/x-icon` and `image/vnd.microsoft.icon`; `application/pdf` and `application/x-pdf`; `application/zip` and `application/x-zip-compressed`; and `application/gzip` and `application/x-gzip`. Any other type is the uploader's word, another name for one of these formats too: the server does not check the content against it.

| Route | GraphQL | Who may call | Success | Notable errors |
|---|---|---|---|---|
| `POST /files?name` | None | Signed in; `files:UploadFile` (own) | 201 | 413 `request.too_large`, `files.size_required`; 422 `files.invalid_name`, `files.invalid_content_type`, `files.content_type_mismatch`; past the [limits](#limits) on uploads at once, 429 `files.too_many_transfers` or 503 `files.at_capacity` |
| `GET /files?ownerId` | `files` | `files:ListFiles`, then `files:ListFiles` and `files:GetFile` on each file of the page (own) | 200 page | 403 `authorization.denied` for a page that holds a file the caller may not read ([ADR 0071](../adr/0071-ask-about-each-item-a-list-returns.md)) |
| `GET /files/{id}` | `file` | `files:GetFile` (own); hidden | 200 | 404 `files.not_found` |
| `GET /files/{id}/content` | None | `files:GetFile` (own); hidden | 200 attachment, with its `Content-Length`: one that breaks off brings fewer bytes than that | 404 `files.not_found`; past the [limits](#limits) on downloads at once, 429 `files.too_many_transfers` or 503 `files.at_capacity` |
| `DELETE /files/{id}` | `deleteFile` | `files:DeleteFile` (own); readers 403 | 204 | 404 `files.not_found` |

A deletion of someone else's file, by an admin or anyone else a policy lets delete it, saves a record of who deleted it, and when, in the transaction that deletes the file's record ([ADR 0054](../adr/0054-record-what-someone-does-to-another-users-data.md)). Admins read it in [the one list](#audit), at `GET /audit/changes`, as `files:DeleteFile` on `urn:bento::files:file/<id>`, with the file's owner as its principal. An owner's deletion of their own file, a request that fails, and the erasure of a deleted user's files record nothing.

### Features

[rest.rs](../../modules/features/api/src/rest.rs) ([feature flags](../architecture.md#feature-flags)).

| Route | GraphQL | Who may call | Success | Notable errors |
|---|---|---|---|---|
| `GET /features` | `features` | `features:ListFeatures` (support) | 200 | — |
| `PUT /features/{name}` | `updateFeature` | `features:UpdateFeature` | 200 | 404 `features.unknown_feature`; 409 `features.changed_concurrently`; 422 `features.invalid_percent`, `features.too_many_users`, `features.all_or_nothing`, `features.invalid_version` |
| `GET /features/enabled` | `enabledFeatures` | `features:ListEnabledFeatures` (everyone) | 200, the names on for the caller, but those of [webhooks](#events-and-webhooks) | An error, not an empty list, if the store fails |

Each answer about a feature carries its rollout's `version`, opaque text, null while the rollout was never set. A change that sends it back unchanged, as `expectedVersion`, is saved only while the rollout is still at that version, and otherwise answers 409 `features.changed_concurrently`, `CONFLICT` over GraphQL, and changes nothing; text that is not a version, such as `updatedAt`, answers 422 `features.invalid_version`. Without `expectedVersion`, or with null, a change replaces whatever is set, so a change decided on a rollout never set, whose `version` is null, is not checked ([ADR 0083](../adr/0083-refuse-a-rollout-change-made-from-a-stale-read.md)). Send it, and select `version` over GraphQL, only once every instance runs a release that takes them: an earlier one refuses both.

Each answer also says whether the feature's flag stays, `lasting`, or goes once the feature is on for everyone; and whether it is on for everyone or for no one, `allOrNothing`, since the server itself does what it turns on. A rollout of such a feature that sets `percent` or `users`, beside `everyone` too, answers 422 `features.all_or_nothing` and changes nothing ([ADR 0171](../adr/0171-keep-the-flag-of-an-optional-part.md)).

Each rollout set saves a record of who set it and when, in the same transaction ([ADR 0049](../adr/0049-record-every-admin-action.md)). Admins read it in [the one list](#audit), at `GET /audit/changes`, as `features:UpdateFeature` on `urn:bento::features:feature/<name>`; those of `bento set-rollout`, which calls the same use case from a shell, have the system as their actor. The record does not hold the rollout.

### Jobs

[rest.rs](../../modules/jobs/api/src/rest.rs) ([background jobs](../architecture.md#background-jobs)).

| Route | GraphQL | Who may call | Success | Notable errors |
|---|---|---|---|---|
| `GET /jobs/dead?kind` | `deadJobs` | `jobs:ListDeadJobs`, then `jobs:ListDeadJobs` and `jobs:GetDeadJob` with each kind on the page | 200 page | 403 `authorization.denied` for a page that holds a kind the caller may not read ([ADR 0071](../adr/0071-ask-about-each-item-a-list-returns.md)) |
| `GET /jobs/dead/{id}` | `deadJob` | `jobs:GetDeadJob`; hidden | 200 | 404 `jobs.not_found` |
| `POST /jobs/dead/{id}/retry` | `retryDeadJob` | `jobs:RetryDeadJob`; readers 403 | 202 | 404 `jobs.not_found`; 409 `jobs.kind_not_declared`, `jobs.still_queued` |
| `DELETE /jobs/dead/{id}` | `deleteDeadJob` | `jobs:DeleteDeadJob`; readers 403 | 204 | 404 `jobs.not_found` |
| `POST /incoming-webhooks/{name}` | None | `jobs:ReceiveWebhook` (everyone), behind the feature of the webhook's name, for a request that its sender signed: [webhooks](#events-and-webhooks) | 200 `{"outcome":"accepted"}`, or `repeated` or `ignored`; to Slack without a text | 401 `jobs.webhook_refused`; 404 `feature.unavailable`; 413 `request.too_large`; 422 `jobs.webhook_unreadable`; past the [limits](#limits) on large requests at once, 429 `jobs.too_many_large_webhooks` or 503 `jobs.webhooks_at_capacity` |

Each retry and each deletion saves a record of who did it, and when, with the forgetting of the dead job ([ADR 0049](../adr/0049-record-every-admin-action.md)). Admins read them in [the one list](#audit), at `GET /audit/changes`, as `jobs:RetryDeadJob` and `jobs:DeleteDeadJob` on `urn:bento::jobs:dead-job/<id>`; those of `bento dead-jobs`, which calls the same use cases from a shell, have the system as their actor. A record holds neither the payload nor the error.

### Audit

[rest.rs](../../modules/audit/api/src/rest.rs) ([ADR 0047](../adr/0047-one-list-of-every-modules-changes.md)).

| Route | GraphQL | Who may call | Success | Notable errors |
|---|---|---|---|---|
| `GET /audit/changes` | `auditChanges` | `audit:ListChanges`, and the own list of each module in it: `access:ListChanges`, and `identity:ListChanges` unless `AUTH_PROVIDER=oidc` | 200 page of every module's records, the newest first | 422 `request.invalid_query`, `page.invalid_cursor` |

Every module's [records of changes](#records-of-changes) in one list: access's, features', users', jobs', orders', files', and identity's unless `AUTH_PROVIDER=oidc`. It takes the same filters and pages, with one cursor for every module. A module that cannot answer fails the list: 500 over REST, and over GraphQL an error whose `extensions.code` is `INTERNAL_SERVER_ERROR`. A walk through the list that outlasts a change of its modules, such as a release that adds one or a change of `AUTH_PROVIDER`, does not show the added module's records in the pages it read before the change: start again to read them.

### Operational endpoints

[app.rs](../../framework/src/app.rs), behind the same middleware.

| Route | Who may call | Success | Notable errors |
|---|---|---|---|
| `POST /graphql` | Each field as its row, with `APP_GRAPHQL=true`; otherwise 404 `request.unknown_route` | 200 `application/graphql-response+json`, errors included | 413 `request.too_large` over 64 KiB, `graphql.batch_too_long` over 10 operations, or `graphql.query_too_large` or `graphql.too_many_fields` past the limits below; 422 `request.invalid_body` if the body is not a GraphQL request; past a [limit on requests](#limits), 429 in GraphQL's form, `application/graphql-response+json` too; past the [limits](#limits) on answers, errors in the 200, or a 413, 429 or 503 problem |
| `GET /graphql` | Public, only with `APP_GRAPHQL=true` and `APP_GRAPHIQL=true` | 200 GraphiQL's page, `text/html`, which loads exact versions of its scripts and stylesheet from unpkg.com, each with its `integrity` hash, under a `Content-Security-Policy`, with `X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer` | 404 `request.unknown_route` without GraphQL; 405 `request.method_not_allowed`, `Allow: POST`, without GraphiQL |
| `GET /oauth/authorize` | Public, only with `AUTH_CONNECTED_APPS`; otherwise 404 `identity.connected_apps_off`, or `identity.provider_managed` with `AUTH_PROVIDER=oidc`. Feature `identity:ConnectedApps`, on for anyone at all; otherwise 404 `feature.unavailable` | 200 `text/html`: the page where a person [lets an app in](#connected-apps), the same bytes whatever the query says, with `no-store` and `Referrer-Policy: no-referrer`, under a `Content-Security-Policy` that runs its own script and style alone and lets no other site frame it | — |
| `GET /.well-known/oauth-authorization-server` | As the page | 200 `application/json`: OAuth's description of this server ([RFC 8414](https://www.rfc-editor.org/rfc/rfc8414)), for apps | — |
| `GET /api/openapi.json` | Public, with `APP_OPENAPI=true`; otherwise 404 `request.unknown_route` | 200 `application/json`: the OpenAPI document of every route under `/api/v1` that is on, byte for byte `server/openapi.json` where every module is | — |
| `GET /health/live` | Public | 200 `{"status":"ok"}` | — |
| `GET /health/ready` | Public | 200 `{"status":"ok"}` if every database answers (not caches) | 503 `{"status":"unavailable"}`; since #44, 503 `{"status":"stopping"}` from SIGTERM on, while the server still serves for `APP_SHUTDOWN_DELAY_SECS` |

A batch is a JSON array of operations, run concurrently and answered in order, so none may depend on another. A body that is not `multipart/form-data` is read as JSON, whatever its `Content-Type`. Since #144, GraphiQL and introspection are off unless a deployment turns them on ([KI-17](known-issues.md), [ADR 0076](../adr/0076-leave-graphiql-and-introspection-off-unless-set-and-pin-graphiqls-scripts.md)): `APP_GRAPHIQL=true` serves GraphiQL, and `APP_GRAPHQL_INTROSPECTION=true`, which GraphiQL needs, answers introspection and suggests names in the errors of unknown fields and arguments. Off, `__schema` and `__type` answer `null`, without an error, and those errors suggest nothing. `.env.example` turns both on for development. The schema is in [`server/schema.graphql`](../../server/schema.graphql) either way.

### Events and webhooks

**Taken from other systems**, since #467: what they send to `POST /api/v1/incoming-webhooks/{name}`, for the webhooks that a project's modules declare ([ADR 0227](../adr/0227-take-webhooks-from-other-systems.md), [guide](../guides/take-webhooks-from-other-systems.md)). Bento's own declare none, so until a project's does, each name answers 404 `feature.unavailable`. So does a webhook whose feature is off, and one that has no secret.

- **The sender decides the format.** The body may be of any media type, and counts byte for byte as it was signed: with [Standard Webhooks](https://www.standardwebhooks.com), as GitHub, Stripe or Slack do, or in a way that the module names, a secret in a header among them. Where the sender signs the time, it may be 5 minutes off at most. No token is needed, and the signature gives nobody an identity: the caller is an anonymous one, which a policy may ask for its address.
- **The status tells the sender what to do.** 200 ends it: `accepted` once its job is queued, `repeated` for a delivery that came before, and `ignored` where the module needs nothing of it. Slack alone gets a 200 without a text, since it acts on one. 401, 404 and 422 will be the same the next time. 429 and 5xx, as while a database does not answer, ask for the same delivery once more.
- **One delivery queues one job**, however often it comes, for 7 days, or for as long as the webhook says, unless that job died ([ADR 0228](../adr/0228-remember-each-delivery-of-a-webhook.md)). The order in which they come means nothing.

**None go out:** no events, webhooks or GraphQL subscriptions (`EmptySubscription` in [graphql.rs](../../framework/src/graphql.rs)); integration events are [not included yet](../architecture.md#not-included-yet).

## Behaviour and constraints

### Requests and fields

- **A route that takes JSON needs a body**, `{}` at least, with `Content-Type: application/json`, or it answers 422 `request.invalid_body`. Unknown fields are ignored, except by a rollout and the orders routes, whose body and query refuse them with 422 so that a stale `customerId` or a misspelt filter fails rather than act for the caller ([extract.rs](../../shared/web/src/extract.rs)).
- **Clients ignore what they do not know** in a response: a field, a header, a type, and a value of an enum whose description says that new values may come. The API adds those without notice ([ADR 0037](../adr/0037-what-the-api-promises-its-clients.md)).
- **REST reads the input before authorizing**: a malformed request gets 422 even from a caller who would be refused, and a path id that is not a UUID gets 422 `request.invalid_path`, not 404.
- **Units and names:** times are RFC 3339, in UTC. `totalCents` is a whole number of cents, in a currency that each project defines: from 1 to 2,147,483,647 for an order placed since #39 ([findings](#findings)); `sizeBytes` is in bytes, `expiresIn` in seconds, `percent` 0 to 100. Names are camelCase, and enum values upper case (`PLACED`), except at the token endpoint, which speaks OAuth: snake_case (`expires_in`).
- **Email addresses are trimmed and lowercased**, so two that differ only in case are one account.
- **Defaults and nulls:** a left-out `description` is `""`, and a left-out rollout field empty. A feature's `updatedAt` and `version` are null if its rollout was never set, and a left-out `expectedVersion` sets the rollout whatever it is. In GraphQL, an order or a file in a page, as a `node` or in `nodes`, or returned by `cancelOrder`, is null when the query asks for its total or size and that is more than `Int` holds, with a field error, and so is every other selection of it under the same response key ([findings](#findings)). Like any field that fails, `cancelOrder` is left out when it fails for another reason, such as `orders.already_cancelled`, and `data` is null when nothing else in it succeeded ([example](#examples)).

### Pagination and ordering

[Architecture: lists](../architecture.md#lists), [conventions](../conventions.md#lists) and [ADR 0018](../adr/0018-keyset-pagination.md) describe paging. Beyond them: a cursor is at most 128 characters, and one that holds another kind of key gets `page.invalid_cursor` ([page.rs](../../shared/kernel/src/page.rs)); a `limit` that is not a number gets `page.invalid_limit`, as one out of range does. Lists are newest first, then by id: users, files and service accounts by creation, orders by placement, dead jobs by death, records of changes by when the change was made, connected apps by when they were let in. A service account's client secrets come whole, the newest first.

### Limits

| Limit | Value | Over it |
|---|---|---|
| Request line and headers | 65,536 bytes together, since #481, and 100 headers ([serve.rs](../../framework/src/serve.rs)). A longer one may pass, which is no promise | hyper's own 431, or 414 for the path alone, with no body |
| REST body | JSON: 65,536 bytes (`MAX_BODY_BYTES` in [app.rs](../../framework/src/app.rs)); a body frame that would push the total over the limit is refused. Uploads: `FILES_MAX_BYTES`, 10 MiB by default and at most 2,147,483,647; at most 10 MiB for one that does not say how large it is (`Content-Length`). To a webhook: 65,536 bytes, or as many as it declares, up to 1 MiB | 413 `request.too_large`; `files.size_required` past 10 MiB where `FILES_MAX_BYTES` is larger |
| Uploads at once | `FILES_MAX_UPLOADS` for each process, 24 by default, and a quarter of them for each user, one at least. One more waits for up to 5 seconds, or half of `APP_REQUEST_TIMEOUT_SECS` if that is less, before any of its body is read ([ADR 0150](../adr/0150-store-uploads-as-they-arrive-a-limited-number-at-once.md)) | 429 `files.too_many_transfers` for the user's share, 503 `files.at_capacity` for the process, both with `Retry-After` |
| Downloads at once | `FILES_MAX_DOWNLOADS` for each process, 128 by default, and a quarter of them for each caller, one at least: a user, a service account or, where a policy lets everyone read files, an address. One more waits as an upload does ([ADR 0151](../adr/0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md)) | 429 `files.too_many_transfers` for the caller's share, 503 `files.at_capacity` for the process, both with `Retry-After` |
| Large requests to webhooks at once | 16 of more than 65,536 bytes for each process, and 4 for one caller, which is an address, since senders have no account here. One more waits as an upload does, and its place is taken only once its headers are found right ([ADR 0227](../adr/0227-take-webhooks-from-other-systems.md)) | 429 `jobs.too_many_large_webhooks` for the caller's share, 503 `jobs.webhooks_at_capacity` for the process, both with `Retry-After` |
| Order total | 1 to 2,147,483,647 cents, so that GraphQL's 32-bit `Int` holds it ([order.rs](../../modules/orders/domain/src/order.rs)) | 422 `orders.invalid_total` or `orders.total_too_large` |
| GraphQL body and batch | JSON, up to 65,536 bytes (`MAX_BODY_BYTES`); a batch of up to 10 operations ([graphql.rs](../../framework/src/graphql.rs)) | 413 `request.too_large` or `graphql.batch_too_long` |
| GraphQL query size | Across a request's operations, up to 10,000 fields, fragment spreads, inline fragments, arguments, directives and values: a fragment counts where it is defined and at each place it is spread, a variable at each place it is used, and a string one more for each KiB in it. Braces, brackets and parentheses nest up to 64 deep, and selections too once fragments are expanded; no fragment is spread inside itself. Names and numbers are up to 1,024 bytes long. Fields that share a name in a selection set differ in name or arguments up to 100 times, counted as async-graphql's check counts them ([graphql.rs](../../framework/src/graphql.rs)) | 413 `graphql.query_too_large` |
| GraphQL block strings | A block string that a query opens is closed, as GraphQL's grammar requires; async-graphql's parser alone would read it as other strings | 422 `request.invalid_body` |
| GraphQL root fields | Up to 50 fields of `Query` and `Mutation` across a request's operations, each alias counted, `__typename` not ([graphql.rs](../../framework/src/graphql.rs)) | 413 `graphql.too_many_fields` |
| GraphQL costly fields | One per HTTP request, across aliases and a batch's operations: `signUp`, `signIn`, `resendEmailVerification`, `requestPasswordReset`, `resetPassword`, `changePassword` and `signOutOtherSessions` | A field error, `BAD_USER_INPUT`, reason `graphql.too_many_costly_fields` |
| GraphQL depth and complexity | 10 and 1,000 per operation, introspection included ([graphql.rs](../../framework/src/graphql.rs)) | An error without extensions |
| What the answers to a GraphQL request take | Up to 8 MiB while they are put together, those to a batch between them: 256 bytes for each value beside its name, and its text as JSON writes it, and 3 KiB for each that is not done. That is some 30,000 values, where a page of 100 with ten fields has 1,000 ([large_answers.rs](../../framework/src/large_answers.rs), [ADR 0154](../adr/0154-limit-what-large-answers-take.md)) | In the 200, each field of `Query` or `Mutation` that is not done, of an operation that would take more, has an error at its `path` in place of what it has: `extensions.code` `BAD_USER_INPUT`, `reason` `graphql.answer_too_large`. One that has not begun does not run. For a mutation that ran, and so is saved: `ANSWER_LEFT_OUT`, `graphql.answer_left_out`, and in `cause` the reason that a query would have. A request with mutations is refused before any of it runs, with 413 `graphql.answer_too_large`, if the room for small answers to all of them (two rows down) comes to more, as it does where they ask for very many fields |
| Errors of a GraphQL operation that does not pass GraphQL's checks | Up to 100 | One more, which says how many are left out |
| Large answers at once, over REST too | What each takes past 64 KiB shares 32 MiB for each process while GraphQL puts it together, and another 32 while it waits for its client, with REST's. Each caller has a quarter of both: a user, a service account or, without a sign-in, an address. The answers to a GraphQL batch share their 64 KiB. One may take more than its caller's quarter if it is their only one, and more than all if there is no other ([ADR 0154](../adr/0154-limit-what-large-answers-take.md)) | 429 `request.too_many_large_answers` for the caller's part, 503 `request.at_capacity` for the process, both with `Retry-After`; but where the request may have written something, over REST with any method other than `GET`, and over GraphQL where a mutation ran, always that 503, without it. While GraphQL puts an answer together, errors instead, as in the row on a GraphQL request: `TOO_MANY_REQUESTS` or `SERVICE_UNAVAILABLE`, with `extensions.retryAfter` unless a mutation before it in the operation may have written something, and for a mutation that ran, `ANSWER_LEFT_OUT`. One runs only where there is room for 16 KiB beside what there is so far, so a small answer is never left out there. And none of a request runs unless there is room for small answers to all of them: 64 KiB for each operation that has some, or more where these are many, or ask for many fields. Else the request is refused as a whole, with that 429 or 503 and `Retry-After`. One operation of a few always finds room, but where there is no other, it leaves none to the queries beside it in a batch: they get such errors, with `extensions.retryAfter`. Where a mutation of a batch ran, and the answers find no room once they are to be sent, the operations that ran none get such errors in place of theirs, the largest first, until there is room for the rest: the request is refused as a whole then only if the answers of those that ran one find none by themselves |
| Request time | `APP_REQUEST_TIMEOUT_SECS`, 30 seconds by default | 503 `request.timeout` |
| A request that has its answer before all of it was sent, as an upload without a token has | 10 seconds more to send, for a client that looks for the answer only then ([ADR 0149](../adr/0149-hear-out-a-client-that-is-answered-early.md), [ADR 0153](../adr/0153-hold-little-of-what-the-server-has-not-read.md)) | The connection is closed. The answer said that it would be (`Connection: close`) |
| An answer that its client leaves | `APP_WRITE_TIMEOUT_SECS`, 60 seconds by default, without the client taking anything of it ([ADR 0147](../adr/0147-close-a-connection-whose-client-takes-nothing.md)) | The connection is closed |
| Requests, once a project sets a limit | None by default. `APP_RATE_LIMIT_PER_PRINCIPAL` requests by each signed-in user or service account, and `APP_RATE_LIMIT_PER_ADDRESS` by anonymous callers from each address (an IPv4 address, or an IPv6 /64), in a window of `APP_RATE_LIMIT_WINDOW_SECS`, 60 seconds by default, from a caller's first request. Every route counts, REST and `POST /graphql` alike, but the health probes, an unknown path and a method a route does not take; a GraphQL batch counts once, and a request whose token is refused, or gives its caller no account, counts as an anonymous one. A route may count apart, against limits of its own, which the program sets with `Bento::route_limits` ([lib.rs](../../server/src/lib.rs)): none here. A refused request counts nothing ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)) | 429 with `Retry-After`, `RateLimit-Policy` and `RateLimit` (`"default";q=600;w=60` and `"default";a=0;w=17`, named after the route when it counts apart; they follow [version 12 of an IETF draft](https://datatracker.ietf.org/doc/draft-ietf-httpapi-ratelimit-headers/12/), and may change with it in a minor release, so go by `Retry-After`): over REST `request.too_many_requests`; at `/graphql`, an error whose `extensions.code` is `TOO_MANY_REQUESTS`, with `extensions.retryAfter`, and no `data`; at the token endpoint, OAuth's `temporarily_unavailable` |
| Attempts, with built-in accounts | In a window of `AUTH_LIMIT_WINDOW_SECS`, 15 minutes by default, from a key's first attempt: sign-ins, which letting an app in counts as, 50 per address and 10 per email; apps looked up for the page 50 per address; sign-ups 20 per address; reset links 10 per address and 3 per email; changes of a password 50 per address and 10 per user; new verification links 10 per address and 3 per user; service accounts' tokens 300 per address. An address is an IPv4 address or an IPv6 /64; an email counts whether or not an account has it. REST and GraphQL count together. A refused attempt counts nothing ([ADR 0038](../adr/0038-limit-attempts.md)) | Over REST, 429 `identity.too_many_attempts` with `Retry-After`. Over GraphQL, a 200 with an error whose `extensions.code` is `TOO_MANY_REQUESTS`, with `extensions.retryAfter`. At the token endpoint, 429 with `Retry-After` and OAuth's `temporarily_unavailable` |
| Input, in each module's `domain` crate | Email address up to 254 bytes. User name 1 to 100 characters, password 12 to 128, file name 1 to 255, media type up to 255, role name 1 to 63, group name 1 to 63, service account name 1 to 63, policy name 1 to 128, description up to 1,000, a client secret's life 1 to 365 days (90 by default), two working client secrets per service account; an app's `state` up to 4,096 bytes, and its document up to 5 KB, read within 5 seconds; the crates set the characters allowed. No text takes a control character, and so no NUL, except that a description may hold line breaks and tabs; an email address also refuses `<>"(),;:[]\`, which could give it a display name or a second address, and characters that do not show, such as a zero-width space, which could make it pass for someone else's: an address that an earlier release took with one still signs its user in, and is shown with U+FFFD in place of it ([ADR 0127](../adr/0127-refuse-invisible-characters-in-email-addresses.md)). A user's name is kept without the characters that control the direction of text, such as U+202E, and so may differ from the one sent. A client that shows an address in one line with a name puts the address in an element such as HTML's `<bdi>`, since after a Hebrew or Arabic name `(163@10086.com)` reads as `(10086@163.com)`. Policy document 16,384 bytes ([document.rs](../../modules/access/domain/src/document.rs)); rollout 1,000 users ([rollout.rs](../../modules/features/domain/src/rollout.rs)) | 422, the module's code |

Rate limits: the attempts above, which fixed [KI-02](known-issues.md), and since #213, the limits on requests, off until a project sets them. CORS headers only for the origins that `APP_CORS_ALLOWED_ORIGINS` lists, since #41 ([KI-03](known-issues.md)); unset, none, and browsers refuse calls from web apps on other origins. A listed origin's preflight is answered without a token. Its requests may send `Authorization`, `Content-Type`, `X-Request-Id`, `traceparent`, `tracestate` and `baggage` with `GET`, `HEAD`, `POST`, `PUT` and `DELETE`; it may read `WWW-Authenticate`, `X-Request-Id`, `Content-Disposition`, `Retry-After`, `RateLimit-Policy` and `RateLimit`, besides the headers browsers always show. No credentials: tokens go in `Authorization` ([configuration](../architecture.md#configuration)).

Hosts: the server answers whatever host a request names, until `APP_ALLOWED_HOSTS` lists those that it answers for (#583, [ADR 0242](../adr/0242-answer-only-for-the-hosts-that-a-deployment-lists.md)). Any other is then [refused](#errors-and-recovery), over REST and GraphQL alike. The health probes still answer for any, and so do routes that a project adds with `Bento::router`, which are no part of this contract.

### Idempotency and retries

No route reads an `Idempotency-Key` header, but that of the [webhooks](#events-and-webhooks), for one whose module says that this header names the delivery.

- **Safe to repeat:** every `GET` and GraphQL query; `PUT` of a policy, role or rollout, but a rollout's with `expectedVersion` (below); attach, detach, assign, revoke, revoking a client secret, sign-out, and sign-out of every other session, which ends those begun since too (204 again; a repeated access change or revocation records nothing, but a repeated `PUT` of a policy, role or group records each time); disconnecting an app; sign-in (another session), and a service account at the token endpoint (another access token); resending verification and requesting a password reset (maybe another email). Each repeat of these last four counts against their [limits](#limits), as a repeated sign-up does.
- **Safe, with another answer:** a second delete of a policy, role, file, service account, user or dead job, or retry of a dead job, gets 404, a second creation of a service account 409 `identity.service_account_name_taken`, a second change of a rollout with the same `expectedVersion` 409 `features.changed_concurrently`, since the first set it, and a second delivery of a webhook 200 `repeated`. These answers mean the operation was already done; for a rollout, read the feature to check that it holds the change. A second cancel returns 409 `orders.already_cancelled` if the caller may still cancel the order in its cancelled state. If the caller may still read it but may no longer cancel it, the response is 403 `authorization.denied`. Once all instances of the previous release have been replaced, if two initially authorised requests try to cancel the same placed order, one succeeds with 200 and the other gets the same answer as a second cancel after its policy is checked again.
- **Not safe:** verifying an email or resetting a password (422 `identity.invalid_link`: sign in to find out; a reset spends the link before it hashes the new password, so a failure after that, such as a dropped connection, spends the link and a retry needs a new one, though a weak-password rejection comes first and leaves the link usable; the password is saved and every session ended in one transaction, so if the new password signs in, the reset is complete, though one that answered 500 may have left the access tokens of the sessions it ended unlisted, working until they expire, as when the database applied its commit but the answer was lost: another reset, with a new link, lists them); changing a password (a 401, since the first ended the session whose token came with it: sign in with the new password to find out, and with the old one if that fails; it too is saved in one transaction with the end of every session, and one that answered 500 may have left the same tokens unlisted: changing it again lists them); refreshing, an app's too (a reuse revokes the session, or ends the connection: refresh once at a time); exchanging an app's code (a second exchange ends the connection: ask the person again); letting an app in (another connection: list them, and disconnect the one whose code was lost); sign-up (409: sign in instead); placing an order, reordering and uploading; creating a client secret (another secret: list first, and revoke the one that was not stored). Another caller's lists may lag behind a write, and so may the writer's own once `DATABASE_READ_YOUR_WRITES_SECS` has passed, or in the other cases that [Consistency](#consistency) lists: an item missing from a list does not prove that the write failed. List again once longer than the replicas lag has passed, and only then send the write again.
- After a 500 or the timeout's 503, a write may have taken effect: the timeout does not undo what was committed.

### Consistency

- Lists may lag behind writes when they read from a replica, but not a signed-in caller's lists behind their own writes: for `DATABASE_READ_YOUR_WRITES_SECS`, 5 seconds by default, after a request of theirs that may have written, which is any but a `GET`, `HEAD`, `OPTIONS` or `TRACE`, or a GraphQL request that holds a mutation, and was not refused (4xx), their reads go to the writers. With more than one instance, that holds on every instance only when they share a cache server; without one, only on the instance that served the write. It holds after a write that ran out of time (503 `request.timeout`) too: the caller's next list shows it, if it was saved by then. It does not hold after a write whose client closed the connection before the answer, or that an instance of the previous release served during a rollout, or once the cache server has lost the caller's window: when it could not store it, or evicted it to free memory, or restarted or failed over without it ([databases](../architecture.md#databases-and-caches-per-module), [ADR 0087](../adr/0087-send-a-callers-reads-to-the-writers-after-they-write.md)).
- Access tokens this server signs stop at once when their session ends, at sign-out, from it or from another session, a reset or a change of the password or a reused refresh token, when the app that holds them is disconnected or its connection, which is a session too, ends with the user's others, when the client secret that bought them is revoked, when their service account is deleted, when their user is deleted, before the deletion answers ([ADR 0074](../adr/0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md)), and when an operator corrects their user's address, before the command ends ([ADR 0186](../adr/0186-end-the-sessions-and-links-of-a-user-whose-address-is-corrected.md)). A revoked token gets the 401 of an expired one ([ADR 0026](../adr/0026-revoke-access-tokens.md)). There are four exceptions. A token without `sid`, signed by an instance of an earlier release during the rollout, stops only when it expires or its principal is deleted. Where a cache server keeps the list, and evicts keys once its memory is full, a token whose entry it evicted works again until it expires ([KI-20](known-issues.md)). Where the server of the list restarts while a user or a service account is being deleted, a token issued after that, and before the account goes, works until the erasure's job lists the user again, or, for a service account, until it expires ([ADR 0144](../adr/0144-refuse-every-token-of-a-deleted-user-or-service-account.md#consequences)). And when the list of revoked tokens cannot be written, as while its server is down or refuses the list's script, a sign-out, of one session or of every other, a reset or a change of the password, a reused refresh token, the disconnecting of an app or the revocation of a client secret answers 500 once its change is saved, and queues a background job, whose first try after the list answers again stops its tokens, unless they have expired first ([ADR 0093](../adr/0093-list-revoked-tokens-later-when-the-list-cannot.md)); a reset or a change of the password, or a sign-out of every other session, whose list answers so slowly that it cannot list every session it ended within 5 seconds does the same, for the sessions it has not listed. A request dropped before it queues that job, as when the client disconnects, the request times out or the server's instance stops, queues none: its tokens work until they expire, unless it is repeated once the list can be written; a sign-out of every other session that is repeated before then queues the job. Once the list can be written again, signing out again, of one session or of every other, sending one of the session's refresh tokens again, disconnecting the app again, or revoking the secret again, stops them at once; until then, each answers 500 again. A reset's link works once, so repeating a password reset takes a new link; repeating a change of password takes a sign-in with the new one. During a rollout from a release before 0.2.0, a worker of that release that takes a deleted user's erasure also writes their entry over, with `SET`, which can end it before a token that a refresh issued as the account went has expired: the erasure's last pass lists the user again, but if it is held up for over an hour, as while no worker runs, such a token can work again until it expires ([ADR 0074](../adr/0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md#consequences)). A provider's tokens work until they expire ([tokens are not revoked](../guides/use-an-identity-provider.md#tokens-are-not-revoked)).
- A request with an access token that this server signed, unexpired, fails with 500 while the list of revoked tokens cannot be read, rather than let a revoked token in. A token that is forged, expired, or claims a life over an hour gets its 401 without asking the list, and a provider's token never asks it. Requests without a token, signing in and refreshing among them, are not affected, except a refresh with a token revoked in the last hour, which lists its session again and fails with 500 too.
- The counts of attempts live where the list does: on the identity module's cache server, or in its database without one. While that cannot be reached, signing in, signing up, changing a password, asking for a reset or verification link, asking which app wants in, letting one in and asking for a token as a service account fail with 500, the token endpoint's in OAuth's form, `server_error`, rather than go unlimited ([ADR 0038](../adr/0038-limit-attempts.md)). Every instance counts them together ([ADR 0232](../adr/0232-count-attempts-in-postgres-and-in-each-process-without-a-cache-server.md)).
- The counts of requests, once a project sets a limit on them, live on the cache server too: while it cannot be reached, every request that a limit counts fails with 500, anonymous ones too ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)). Without a cache server, each instance counts in its own memory, and a caller gets each limit once per instance ([KI-96](known-issues.md)); so it does behind an identity provider, even where the instances share the server. There, none fails with it.
- After a restart, failover or restore of the Redis that keeps the list, or of the Postgres that does without one, every access token issued before gets one 401, and the client refreshes: the token it buys then works. For that, the first answers after it, a 401 or a new token, may come a second later, or up to 5 where the instances' clocks differ ([ADR 0099](../adr/0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md), [ADR 0231](../adr/0231-keep-the-list-of-revoked-tokens-in-postgres-without-a-cache-server.md)). While that Redis refuses to write, as it may just after a failover, a client can get one such 401 from each instance.
- Sign-up is not one transaction: if it fails after creating the user, a repeat gets 409, and a password reset repairs the account ([sign_up.rs](../../modules/identity/application/src/sign_up.rs)).
- Deleting a user answers once their account is gone, and the access tokens this server signed for them are refused from then on, on every instance. Only a request that one of these server-signed tokens let in before may still run, within `APP_REQUEST_TIMEOUT_SECS` ([ADR 0074](../adr/0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md)), but for the rollout above. A provider's tokens still let new requests in until they expire. The rest of their data goes when the erasure job runs, normally within seconds, and what requests that were still running wrote, two minutes later with the default timeouts ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)). Until then, admins can still read it. Behind an identity provider, a token of theirs that is still good gets 409 `users.erasure_pending`, once the erasure's first pass has removed its link, until the erasure has ended, and for the longest a request or a try of a job may run, and a minute, after, two minutes with the default timeouts, and no account is made meanwhile; after, it makes the account again, with the same id, empty, and no pass of that erasure, nor a files job that one queued, changes it, but for a pass that a release before #279 queued, a files job of such a release where [ADR 0142](../adr/0142-delete-by-an-old-files-job-only-what-was-created-until-it-was-queued.md#consequences) says so, and a try that runs past its own timeout; nor is it empty where, during a rollout from such a release, a last pass that its worker queued ended the erasure early ([ADR 0094](../adr/0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md#consequences)). Before the first pass, it names the account that is gone. So delete them at the provider first, and here once their last token has expired ([guide](../guides/use-an-identity-provider.md#delete-a-user)).
- Role, policy and rollout changes apply from the next request. Emails may arrive twice ([notifications](../architecture.md#notifications)).
- Where a company's own provider signs people in through your identity provider, and still would, block them at yours before you delete them here, instead of deleting them there: they would come back as a new user ([guide](../guides/use-an-identity-provider.md#when-someone-leaves-a-company)).

## Errors and recovery

[Architecture: errors](../architecture.md#errors) gives the formats, and how kinds map to statuses and GraphQL codes ([ADR 0006](../adr/0006-one-error-model.md), [error.rs](../../shared/web/src/error.rs)). For a client:

- Branch on `code` or `extensions.reason`, never on the message, which may change.
- GraphQL errors come in a 200 response, without `WWW-Authenticate`. Those raised before any resolver runs (parsing, validation, depth, complexity) have no extensions, unless there is no room for them ([limits](#limits)). A request refused past the limits on requests is the exception: a 429, with `Retry-After`, whose error carries `extensions.code` `TOO_MANY_REQUESTS` and `retryAfter`, and no `data`. What is refused as a whole for another reason gets a problem, as over REST: a body that is too large or no GraphQL request, one for a host that the server does not answer for, one that runs out of time, one for whose mutations there is no room, before any of it runs, and one whose answer finds none once it is to be sent, though a batch in which a mutation ran keeps what it can ([limits](#limits)).
- Every error status that the server's routes and middleware give comes with a problem, but for two answers: the token endpoint's own errors, which are OAuth's, and the readiness probe's 503, as `application/json`: `{"status":"unavailable"}` when a database does not answer, and, since #44, `{"status":"stopping"}` from SIGTERM on. Since #40, an unknown path (404 `request.unknown_route`), a wrong method (405 `request.method_not_allowed`, with `Allow`) and the timeout (503 `request.timeout`) are problems too, where their bodies were empty. A wrong method at the token endpoint is not a token request, so it gets the 405 problem, not an OAuth error. Since #20, a `POST /graphql` body that is not a GraphQL request gets a 422 problem. A request that hyper, the HTTP library, cannot parse, such as one whose headers are too large, gets its own 400, 414 or 431, with no body.
- Correlation: the `x-request-id` of every response ([telemetry](../architecture.md#telemetry)).

| Error or failure | Meaning | Client action | Retry conditions |
|---|---|---|---|
| 422 `request.invalid_*`; `identity.weak_password`, `identity.same_password`; the other modules' `invalid_*`; `access.implicit_role`, `orders.unknown_customer`, `features.too_many_users`, `features.all_or_nothing` | Unreadable, or a module's validation failed; `detail` says why. `notifications` codes come only from operations that send email | Fix the request | Never unchanged |
| 422 `page.invalid_cursor`, `page.invalid_limit` | A bad cursor, both directions, or a size out of range | Start from the first page, or fix the size | Never unchanged |
| 422 `identity.invalid_link` | The emailed token is unknown, expired or used; for a reset, since #291 the link is spent as soon as the reset claims it, before the hash, so a second request bringing the same link is refused; and a reset saves no password, and is refused too, where, while it hashes, its user's erasure deletes their links, or another reset of theirs, with another link, completes first (#293). One that only the account's deletion overlaps saves its password, which the erasure then deletes | Ask for a new link | Never with that token: a reset spends the link when it claims it, so a reset that fails after the claim, or a second request bringing the same link, needs a new one. A weak-password rejection comes before the claim and leaves the link usable ([KI-29](known-issues.md)) |
| 422 `identity.wrong_password` | The password that a user gave as their current one, to change it, is not: a mistake, or a reset or another change came first ([ADR 0155](../adr/0155-let-users-change-their-own-password-by-a-default-policy.md)) | Ask the user again, or offer a reset | With another one: each try counts against its [limit](#limits) |
| 413 `request.too_large` | The body is over the limit | Send less | Never unchanged |
| 413 `files.size_required` | An upload of more than 10 MiB, within `FILES_MAX_BYTES`, does not say how large it is ([limits](#limits)) | Send its `Content-Length` | Never unchanged |
| 429 `identity.too_many_attempts` over REST; 429 `temporarily_unavailable` from `/auth/token`; over GraphQL, a 200 with an error whose `extensions.code` is `TOO_MANY_REQUESTS` | The caller's address, or the email or user it aimed at, was tried too often ([limits](#limits)) | Tell the user to wait; do not repeat at once | After `Retry-After`, or `extensions.retryAfter`, seconds |
| 429 `request.too_many_requests` over REST; 429 with an error whose `extensions.code` is `TOO_MANY_REQUESTS` and `reason` `request.too_many_requests` over GraphQL; 429 `temporarily_unavailable` from `/auth/token`, with `RateLimit-Policy` | The caller, or anonymous callers from its address, made too many requests in the window ([limits](#limits)) | Slow down; do not repeat at once | After `Retry-After`, or `extensions.retryAfter`, seconds |
| 429 `files.too_many_transfers` | The caller has as many uploads, or as many downloads, under way as one may ([limits](#limits)). Nothing of an upload was read | Send fewer at once, or this one once another has ended | After `Retry-After` seconds |
| 503 `files.at_capacity` | The process carries as many uploads, or as many downloads, as it may ([limits](#limits)). Nothing of an upload was read | Send it again, with backoff | After `Retry-After` seconds |
| 401 `jobs.webhook_refused` | Nothing shows that the webhook's sender sent this: it is not signed with a secret that is set here, or the time that was signed is more than 5 minutes off. Only this server's log says which | Compare the secret at both ends, and the clocks | Never unchanged |
| 422 `jobs.webhook_unreadable` | The sender signed what this server's module cannot read. The log has the error's code | Whoever runs this server looks at what the module expects | Never unchanged |
| 429 `jobs.too_many_large_webhooks` | The address has as many requests of more than 64 KiB to webhooks under way as one may ([limits](#limits)) | Send it again, with backoff | After `Retry-After` seconds |
| 503 `jobs.webhooks_at_capacity` | The process reads as many of those as it may ([limits](#limits)) | Send it again, with backoff | After `Retry-After` seconds |
| 429 `request.too_many_large_answers`, or, over GraphQL, a 200 with an error whose `extensions.reason` is that | The caller's answers of more than 64 KiB, or those that its mutations may have, take as much room as one caller may ([limits](#limits)) | Take the answers under way to their end, or ask for less at once | After `Retry-After` seconds, or after `extensions.retryAfter`, but of a batch only the operation with the error, since the others may have written something. Without either, a mutation before it in the operation may have: send only those that did not run |
| 503 `request.at_capacity`, or, over GraphQL, a 200 with an error whose `extensions.reason` is that | The process has no room for one more answer of more than 64 KiB, or for those that the mutations of the request may have ([limits](#limits)). Without `Retry-After`: it, or the caller, has none for the answer to a request that may have written something. Without `extensions.retryAfter`: a mutation before it in the operation may have written something | With `Retry-After`: send it again, with backoff. With `extensions.retryAfter`: the same, but of a batch only the operation with the error, since the others may have written something. Without either: check what is saved first | After that many seconds, if it says so |
| 413 `graphql.answer_too_large`, or a 200 with an error whose `extensions.reason` is that | The answers to the GraphQL request would take more than they may ([limits](#limits)). Nothing of the request ran, or, with an error, the field at its `path` wrote nothing | Ask for fewer operations or fields, or shorter pages, at once | Never unchanged |
| A 200 with an error whose `extensions.reason` is `graphql.answer_left_out` | The mutation at the error's `path` ran, and what it wrote is saved, but its answer is too large, or found no room, as `extensions.cause` says ([limits](#limits)) | Read what it wrote with a query, for less at once. A mutation that says something only once, such as `createClientSecret`, always gets its answer in a request of its own that asks for each field once | Never: it would write twice |
| 401 `authentication.required` | No token, or a refused one. A change of the password gets it too, and changes nothing, once the session that asks for it has ended, or `identity.wrong_password` where a reset or another change ended it | Refresh, or get a new token from the provider, and repeat once; then sign in | With a new token |
| 401 `identity.invalid_credentials`, `identity.invalid_refresh_token` | A wrong address or password; a refresh token unknown, expired, revoked or used, or an app's | Ask the user again; for a refresh token, sign in | With other input |
| 422 `identity.invalid_app_request`, `identity.invalid_target`, `identity.unreadable_app`; 403 `identity.app_not_allowed` | The app asked in a way that this server refuses, such as without PKCE; it asked for a part of the API that there is not; its document could not be read, or is no use; or its host is not one that `AUTH_CONNECTED_APPS` names. `detail` says why | On a page of your own, show `detail`, and send the browser nowhere. The app, or whoever runs the server, has to change something | Only of `identity.unreadable_app`, whose host may have been down |
| 403 `authorization.denied` | No policy allows it, or one denies it; `detail` names the action and resource | Do not repeat; an admin can change the caller's roles | After that |
| 403 `identity.email_required`, `identity.email_unverified` | The provider's token has no address, or an unconfirmed one | Confirm it at the provider; get a new token | With a new token |
| 404 `<module>.not_found`, `access.unknown_*`, `identity.unknown_*`, `features.unknown_feature` | Absent, or hidden from the caller | Treat it as absent | After it is created |
| 404 `request.unknown_route` | No route has the path | Fix the path | Never unchanged |
| 421 `request.unknown_host` | The server answers for the hosts that `APP_ALLOWED_HOSTS` lists, and the request names another, or a proxy in front sent another | Use the address that the API was published at. Where that is the one refused, whoever runs the server lists it, or has the proxy pass it on | After that |
| 400 `request.invalid_host` | The server answers for listed hosts alone, and the request names none, several, or what is no host | Send one `Host` header, as HTTP clients do by themselves | Never unchanged |
| 405 `request.method_not_allowed` | The route does not take the method; `Allow` lists those it takes | Use one of them | Never unchanged |
| 404 `feature.unavailable` | Off for the caller | Hide what needs it; `GET /api/v1/features/enabled` lists what is on | After an admin turns it on |
| 404 `identity.provider_managed` | A provider keeps the accounts | Use the provider | Never |
| 404 `identity.connected_apps_off` | This server lets no app into an account | Do without; whoever runs it can set `AUTH_CONNECTED_APPS` | After that |
| 409 `users.email_taken` | Another user has the address | Sign in, or reset the password | Never unchanged |
| 409 `users.erasure_pending` | Behind an identity provider, with any route but the probes, counted against the caller's address where requests are limited, and past that [limit](#limits) answered with 429 instead: the token's identity had an account here that was deleted, and the erasure of its data goes on, or ended less than the longest a request or a try of a job may run, and a minute, ago. No account is made meanwhile ([ADR 0094](../adr/0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md)) | Tell the user that their account is being deleted. Do not repeat at once | With the same token, a few minutes after the deletion: about four with the default timeouts, two for the erasure's last pass and two after it. Longer while a pass is tried again, or waits as a dead job for an admin ([RB-05](runbook.md#rb-05-handle-dead-jobs)). The request that succeeds then makes the account again, empty |
| 409 `users.id_of_service_account` | The user to delete has the id of a service account, or of one that is gone while nobody can read the user's address. So somebody added the one or the other to the database, and deleting the user would take from the program what it may do | Have an operator put that right ([RB-12](runbook.md#rb-12-find-someone-or-correct-their-address-or-name)) | After that |
| 409 `identity.service_account_name_taken` | Another service account has the name | Choose another name, or use that one | Never unchanged |
| 409 `identity.too_many_client_secrets` | Two secrets already work | Revoke one that is not in use, then create the next | After a revocation |
| 409 `identity.account_exists` | A password reset for the address took effect while its sign-up still ran. The reset's password stands, and the session that the sign-up may have begun is revoked | Sign in with the reset's password, or reset it again | Never unchanged: a repeat gets `users.email_taken` |
| 400 or 401 from `/auth/token`: `invalid_request`, `unsupported_grant_type`, `invalid_scope`, `invalid_target`, `invalid_client` | OAuth's errors ([service accounts](#service-accounts)) | Fix the request; for `invalid_client`, check the stored secret and alert a person | Never unchanged |
| 400 `unsupported_grant_type` from `/auth/token`, to an app that got tokens there before | Letting apps in is off, for its person or for everyone ([connected apps](#connected-apps)) | Keep the refresh token | Later: it works once letting apps in is on again, until it expires |
| 400 `invalid_grant` from `/auth/token` | An app's code or refresh token gets it nothing: it is too old, was used before, or its connection has ended ([connected apps](#connected-apps)) | Drop the tokens, and ask the person again, on the page | Never with that code or token |
| 409 `orders.already_cancelled`, `access.built_in_*`, `access.policy_in_use` | The state forbids the change | Read it. Detach a policy before deleting it; built-ins cannot change | After the state changes |
| 409 `access.changed_concurrently` | Another request created, changed or deleted a role, a policy or a group of the same name at the same moment | Try again: a `PUT` then updates it, and a `DELETE` finds it gone, or takes it away | At once |
| 409 `orders.changed_concurrently` | Other requests changed the order while this one tried twice to cancel it. A cancel that loses a race tries once more by itself, so this is rare | Read the order, and cancel it again if it is still placed | At once |
| 409 `features.changed_concurrently` | The rollout was set again after the answer whose `version` the change sent as `expectedVersion`: by another admin, by the erasure of a deleted user, or by this same change, sent before | Read the feature again, and decide again on what it holds now. Nothing tries again by itself | With the new `version` |
| 500 `internal`, or `server_error` from `/auth/token`; 503 `request.timeout` | A bug or an outage, logged with its cause; or the timeout. The limited identity flows also answer 500 while their counts cannot be had, and so does every counted request while the counts of requests cannot be had | Repeat a read with backoff; check before repeating a write | With backoff |

`identity.invalid_token` (401) never reaches clients, and nor do `identity.invalid_client` and `identity.invalid_grant`: the token endpoint answers OAuth's `invalid_client` and `invalid_grant` in their place.

## Examples

Values in angle brackets stand for real ones; other headers are left out. [Requests and fields](#requests-and-fields) covers optional and nullable fields.

**A REST success: `POST /api/v1/auth/sign-in` with an email address and a password.**

```http
HTTP/1.1 200 OK
Content-Type: application/json
Cache-Control: no-store
x-request-id: <UUID>

{ "accessToken": "<JWT>", "tokenType": "Bearer", "expiresIn": 900,
  "refreshToken": "<refresh token>", "userId": "<UUID>", "emailVerified": true }
```

**A problem-details error: `GET /api/v1/users/me` with an expired access token.**

```http
HTTP/1.1 401 Unauthorized
Content-Type: application/problem+json
WWW-Authenticate: Bearer error="invalid_token"

{ "type": "about:blank", "title": "Unauthorized", "status": 401,
  "detail": "sign in to do this", "code": "authentication.required" }
```

**A limit: `POST /api/v1/auth/sign-in` at an email tried 10 times in its current 15-minute window.**

```http
HTTP/1.1 429 Too Many Requests
Content-Type: application/problem+json
Retry-After: <seconds>

{ "type": "about:blank", "title": "Too Many Requests", "status": 429,
  "detail": "too many attempts: wait, then try again", "code": "identity.too_many_attempts" }
```

**An OAuth error: `POST /api/v1/auth/token` with a revoked client secret.**

```http
HTTP/1.1 401 Unauthorized
Content-Type: application/json
Cache-Control: no-store
WWW-Authenticate: Basic realm="bento"

{ "error": "invalid_client",
  "error_description": "the client id or the client secret is wrong, or the secret has expired or was revoked" }
```

**A GraphQL error: `mutation($id: UUID!) { cancelOrder(id: $id) { id status } }` on a cancelled order.**

```http
HTTP/1.1 200 OK
Content-Type: application/graphql-response+json

{ "data": null,
  "errors": [{ "message": "order is already cancelled", "locations": [{ "line": 1, "column": 24 }],
    "path": ["cancelOrder"], "extensions": { "code": "CONFLICT", "reason": "orders.already_cancelled" } }] }
```

## Change and verification

- **Breaking changes and migration steps:** defined by [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md) since 2026-12-06. Before it, commits `fa6fde5`, `895ffb2`, `c1d90b4` and `d82afe6` were marked as breaking; all but `895ffb2` explain the change in a `BREAKING CHANGE:` footer. REST stayed at `/api/v1`. None of them reached a client: nothing had been released.
- **Consumer notification and acceptance:** [CHANGELOG.md](../../CHANGELOG.md) lists every change to the HTTP surface, breaking ones marked, with the replacement named ([ADR 0037](../adr/0037-what-the-api-promises-its-clients.md)). Each project records its consumers and how they accept a change.
- **Contract testing and compatibility checks:** a snapshot test ([schema.rs](../../server/tests/api/schema.rs)) fails when the generated SDL differs from `server/schema.graphql`, and reviewers judge compatibility ([testing](../testing.md)). The 60 API tests ([server/tests/api/](../../server/tests/api/)) drive the real router with in-memory adapters. For REST, [openapi.rs](../../server/tests/api/openapi.rs) fails when the generated document differs from `server/openapi.json`, and checks it against the routes: every operation it lists is a route, an order's body has `OrderDto`'s properties, and the token endpoint, the problems and every `limit` are as it says. Since #67's second pull request, the "REST compatibility" job fails a pull request, or a push to `main`, whose `server/openapi.json` breaks a client of the base's, by oasdiff's level ERR, unless [`server/openapi-breaking.md`](../../server/openapi-breaking.md) declares the break, with its date and replacement ([ADR 0090](../adr/0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md)). It does not catch every break that ADR 0037 defines, such as a deprecated route removed too soon, though `server/openapi-levels.txt` makes an optional field removed from a response, and a request's parameter or field removed without deprecation, fail: reviewers still read the diff of `server/openapi.json`. It is a required check since 2026-12-23. There are no consumer-driven contract tests. Evidence: CI run 47364609118 passed all four jobs on `c615b15`, on 2026-12-04, with 60 of 60 API tests, the snapshot test among them ([test report](test-report.md)). Runs for this document: NOT RUN.
- **Monitoring and ownership:** each request is a span named after its route, timed in `http.server.request.duration` ([observability.rs](../../framework/src/observability.rs)); GraphQL failures answer 200, so they are not error statuses there: each operation has a span and a duration of its own, with the code of its error ([graphql_telemetry.rs](../../framework/src/graphql_telemetry.rs)). Internal errors are logged at `ERROR`, and sent to Sentry when `SENTRY_DSN` is set. No alert ships with Bento ([observability plan](observability-plan.md)). The Maintainer owns this contract, and each project its deployments ([runbook](runbook.md)).

### Findings

Checked against `c615b15`:

- `POST /graphql` had no body or batch limit ([KI-10](known-issues.md)). #20 fixes it.
- GraphQL sessions lack the `no-store` that REST's `tokens` sets ([rest.rs](../../modules/identity/api/src/rest.rs#L51)): see `sign_up`, `sign_in` and `refresh_session` ([graphql.rs](../../modules/identity/api/src/graphql.rs), lines 27, 38 and 49; [KI-17](known-issues.md)). #24 fixes it: every `/graphql` answer is `no-store`.
- [actor.rs](../../shared/web/src/actor.rs#L13-L14) says that an invalid token gets a 401; [auth.rs](../../framework/src/auth.rs) makes the caller anonymous ([DEBT-09](tech-debt.md)). #1 corrects it: a missing or invalid token yields `Actor::anonymous`.
- [architecture.md](../architecture.md) line 348 left the download's `Cache-Control` out. Lines 430 and 492 promised problem details for malformed requests and `no-store` on token responses, both true over REST only. #16 corrects all three.
- The invalid role name message ([error.rs](../../modules/access/domain/src/error.rs#L6)) omits the limit of 63 that [role.rs](../../modules/access/domain/src/role.rs#L22) enforces ([DEBT-09](tech-debt.md)). #110 fixes it, and the same gap in the group name message.
- [ADR 0006](../adr/0006-one-error-model.md) lists six error kinds; the [kernel's error.rs](../../shared/kernel/src/error.rs) has eight, with `TooLarge` and `TooManyRequests` ([DEBT-09](tech-debt.md)). The ADR stays as written: its header records both, added by ADRs 0011 and 0038.
- `totalCents`, `expiresIn` (`i64`) and `sizeBytes` (`u64`) are GraphQL `Int`, 32 bits by the specification ([orders](../../modules/orders/api/src/dto.rs#L45), [files](../../modules/files/api/src/dto.rs#L30), [identity](../../modules/identity/api/src/dto.rs#L108) `dto.rs`). Decided on 2026-12-05, in the [PRD](prd.md#open-questions-and-decision): keep `Int`, and never send a value it cannot hold. #39 makes it so: it refuses an order total over 2,147,483,647 cents with `orders.total_too_large`, as placing or reordering, and does not start with a `FILES_MAX_BYTES` over 2,147,483,647. `expiresIn` is at most 3,600, the longest access token. What that leaves:
  - Orders and files stored before #39 can hold more, and so can those that an instance of an earlier release stores while it runs, during the rollout or after a rollback: it takes any total, and files up to its `FILES_MAX_BYTES`, which it does not check.
  - GraphQL answers such a value with a field error at its `totalCents` or `sizeBytes`, `INTERNAL_SERVER_ERROR`, which repeating does not cure, and that order or file comes back `null`, as the specification has a failed non-null field do: the `order` or `file` asked for, its node in a page, or what `cancelOrder` returns, which the schema lets be `null` for this. The rest of the answer stands ([graphql_int](../../shared/web/src/error.rs), [nullable_int_object.rs](../../shared/web/src/nullable_int_object.rs)). It never sends a number its `Int` cannot hold. A query that does not ask for the total or the size is not affected. REST sends the value whole.
  - `cancelOrder` cancels such an order all the same, since it stores the cancellation before it answers. Asked for `totalCents`, it answers a `null` `cancelOrder`, with the field error at `cancelOrder.totalCents`; asked only for other fields, such as `id`, it answers the order. Either way, asking again fails with `orders.already_cancelled`.
  - The null covers every selection of the order or file under one response key: selected twice, through fragments, or as `nodes` or `edges` twice in a page, it is null wherever one of its selections asks for the total or size. async-graphql 7.2.1 resolves each selection on its own and would keep the object from another, so `web::NullableIntPropagation` sets each such path to null once the answer is built. A selection under an alias of its own is answered apart: with `meta: order(id: $id) { id }` beside `priced: order(id: $id) { id totalCents }`, only `priced` is null.
  - So the guarantee holds for every order and file once none holds more. Once no instance of an earlier release runs, a project counts them with `SELECT count(*) FROM orders.orders WHERE total_cents > 2147483647` and `SELECT count(*) FROM files.files WHERE size_bytes > 2147483647`, and corrects each, an order against the amount it should hold and a file by replacing or removing it with its content, never by changing the number alone. It counts again after a rollback to an earlier release. Nothing in the database stops a larger value yet.

## Completion check

- [x] Schema and prose agree, with an identified authoritative contract: `server/schema.graphql` for GraphQL; for REST, the routers and wire types, at `c615b15`.
- [x] Authorization, errors, retries, and compatibility are documented. The compatibility policy is [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md).
- [ ] Consumer impacts and contract verification are recorded. Verification is; the consumers are unknown.
