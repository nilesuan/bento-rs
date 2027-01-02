# Use an identity provider

By default this server keeps the accounts: people sign up and sign in with a password, and it signs their tokens ([ADR 0008](../adr/0008-identity-module.md)). With `AUTH_PROVIDER=oidc`, an identity provider keeps them instead: Firebase Authentication, Auth0, Amazon Cognito, Microsoft Entra ID, Okta, Keycloak, or any other that signs its tokens with a key it publishes, as OpenID Connect providers do. Moving from one provider to another is a change of configuration, not of code ([ADR 0015](../adr/0015-identity-providers.md)). It is also how to get [single sign-on](#single-sign-on-sso).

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
- **The API checks the token without calling the provider each time**: the signature against the provider's published keys, which it caches; the issuer, exactly; the audience, which says the token is for this API; and the expiry. Tokens must be signed with a private key whose public half the provider publishes (RS256, RS384, RS512, PS256, PS384 or PS512, ES256, ES384, or EdDSA on Ed25519), never with a shared secret, and must name the key (`kid`). An RSA key needs 2048 bits or more, and an Ed25519 key must be 32 bytes long, a point on the curve, and not of small order.
- **The first call of a new user creates their user** from the token's email address and name, and links it to their identity at the provider: its issuer and the token's subject. From then on the link finds them. Everyone whom the provider gives a token for this API comes in that way, unless you [let in only some of them](#let-in-only-some-of-the-providers-people).
- **They are users like any other.** Roles, policies, feature rollouts and the ownership of orders and files work as before, and `bento grant-role` gives them roles.
- **The provider owns the account flows.** Sign-up, sign-in, refresh, sign-out, of one session or of every other, email verification, changing or resetting a password, and [letting apps into an account](let-people-connect-apps.md) answer 404 with the code `identity.provider_managed`, over REST and GraphQL. The server does not start with `AUTH_CONNECTED_APPS` set.

## Configure

| Variable | Default | |
| --- | --- | --- |
| `AUTH_PROVIDER` | `builtin` | `oidc` to let an identity provider keep the accounts |
| `AUTH_OIDC_ISSUER` | required | The provider, exactly as its tokens' `iss` says, trailing slash included. Its discovery document is `<issuer>/.well-known/openid-configuration` |
| `AUTH_OIDC_AUDIENCE` | required | This API, as the provider knows it: what the token's audience must hold |
| `AUTH_OIDC_AUDIENCE_CLAIM` | `aud` | The claim that holds the audience, a string or a list |
| `AUTH_OIDC_SUBJECT_CLAIM` | `sub` | The claim that names the user: one that never changes and is never given to someone else |
| `AUTH_OIDC_EMAIL_CLAIM` | `email` | The user's email address |
| `AUTH_OIDC_EMAIL_VERIFIED_CLAIM` | `email_verified` | Whether the provider has confirmed the address: `true` or `false`, a boolean or a string |
| `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED` | `false` | `true` says the provider confirms every address it sends, so a token without the claim above counts as confirmed. Leave it `false` unless the provider's own documentation says so: see [Users and their identities](#users-and-their-identities) |
| `AUTH_OIDC_NAME_CLAIM` | `name` | The user's name. Without one, the user is named after their address (`ada` for `ada@example.com`) |
| `AUTH_OIDC_JWKS_URL` | from discovery | Where the keys are, for a provider without a discovery document |
| `AUTH_OIDC_REQUIRED_CLAIM` | everyone comes in | A claim and the value that lets people in, such as `cognito:groups=employees`, where the provider has other people too: see [Let in only some of the provider's people](#let-in-only-some-of-the-providers-people). Blank stops the start |

`AUTH_JWT_SECRET`, `AUTH_JWT_PREVIOUS_SECRETS`, `AUTH_JWT_ISSUER`, `AUTH_ATTEMPTS_KEY` and the token lifetimes are not used: the provider decides how long its tokens last. `APP_ENCRYPTION_KEY` is needed all the same, to sign each user's link to their identity, and for the names and addresses that are copied here and the emails that your modules send ([encrypt sensitive data](encrypt-sensitive-data.md)).

`bento serve` reads the discovery document and the keys as it starts. It does not start if it cannot, or if the document names an issuer other than `AUTH_OIDC_ISSUER`. `bento work` and the one-off commands, such as `grant-role`, check no token, and start without reaching the provider. With `AUTH_OIDC_JWKS_URL` set, it reads no discovery document, so nothing checks the issuer at startup: a wrong one starts, then refuses every token. The provider's URLs must use `https`; plain `http` is accepted only for `localhost`, such as a Keycloak in `docker compose`.

## Providers

Send the token that names your API as its audience and carries the user's email address, and whether the provider has confirmed it: an ID token for some providers, an access token for others. A new user whose token does not say that the address is confirmed is refused with `identity.email_unverified`. What follows says, for each provider, what its own documentation says about that claim.

### Firebase Authentication

```sh
AUTH_PROVIDER=oidc
AUTH_OIDC_ISSUER=https://securetoken.google.com/<project-id>
AUTH_OIDC_AUDIENCE=<project-id>
```

Clients send the user's ID token (`await auth.currentUser.getIdToken()` on the web), which the SDKs renew every hour. It carries `email`, `email_verified`, and `name` when the user has a display name. Anonymous users, and users who sign in with a phone number, have no email address and are refused (`identity.email_required`). Firebase documents these claims in [Verify ID tokens](https://firebase.google.com/docs/auth/admin/verify-id-tokens) and the [`DecodedIdToken` reference](https://firebase.google.com/docs/reference/admin/node/firebase-admin.auth.decodedidtoken).

`email_verified` is "`true` if the user has verified they have access to the `email` address", and "some providers automatically verify email addresses they own" ([Firebase Security Rules and Authentication](https://firebase.google.com/docs/rules/rules-and-auth)). A user who signed up with a password and has not verified their address yet is refused (`identity.email_unverified`) until they have, and their client has a new ID token (`getIdToken(true)`).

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

- Keep the `email_verified` claim: without it, every new user is refused (`identity.email_unverified`). For a database connection, Auth0 sets `email_verified` when the user follows the link in its verification email; for a social or enterprise connection, but for Entra ID and AD FS ([below](#bring-in-a-companys-own-provider)), it takes the value the identity provider returns, and `false` when the provider returns none ([Verified email usage](https://auth0.com/docs/manage-users/user-accounts/user-profiles/verified-email-usage)).
- Auth0's subject names the connection as well as the user (`auth0|65f0…`, `google-oauth2|1098…`), so one person who signs in with a password and with Google is two identities, unless you link them in Auth0.
- An access token for an API lasts a day by default. Shorten it in the API's settings: see [Tokens are not revoked](#tokens-are-not-revoked).

### Amazon Cognito

```sh
AUTH_PROVIDER=oidc
AUTH_OIDC_ISSUER=https://cognito-idp.<region>.amazonaws.com/<user-pool-id>
AUTH_OIDC_AUDIENCE=<app-client-id>
```

With these settings, clients send the ID token. It carries `email`, `email_verified`, and `name` when the user pool has that attribute ([the ID token](https://docs.aws.amazon.com/cognito/latest/developerguide/amazon-cognito-user-pools-using-the-id-token.html)). A user whose address is not verified yet is refused until it is. For users who sign in through another identity provider, Cognito says that "by default, mapped email addresses are unverified": map that provider's `email_verified` attribute to the user pool's ([attribute mapping](https://docs.aws.amazon.com/cognito/latest/developerguide/cognito-user-pools-specifying-attribute-mapping.html)), or their first call is refused.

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
- Add the `email` [optional claim](https://learn.microsoft.com/en-us/entra/identity-platform/optional-claims-reference) to access tokens, under **Token configuration**. Users without an address in the directory are refused (`identity.email_required`).
- Entra ID sends no `email_verified`, so with these settings alone every new user is refused (`identity.email_unverified`). Microsoft says of the `email` claim that it "isn't guaranteed to be correct, and is mutable over time - never use it for authorization or to save data for a user" (same page).
- Microsoft documents an optional claim, `xms_edov`: a "boolean value indicating whether the user's email domain owner has been verified", returned only with the `email` claim. It says that the address's domain belongs to an owner who has proved it, such as a domain your tenant's administrator has verified, not that the user has proved the address is theirs. That is enough only where your tenant's administrators give each address to the person who holds it, and take it back from an account whose holder leaves or changes. Otherwise someone's first call can make a user with an address that another person holds in the tenant: that person is then refused, with `users.email_taken`, and an admin who looks for them by address finds whoever made that user. Where it is enough, add `xms_edov` to access tokens beside `email`, and set `AUTH_OIDC_EMAIL_VERIFIED_CLAIM=xms_edov`; where it is not, do not use `xms_edov`. Leave `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED` at `false`, its default, with this claim: `true` would count a token without `xms_edov` as confirmed, and the claim would no longer keep out an address whose domain is not verified. With `false`, such a token is refused, as one that says `false` is. Read the claim's notes in the reference first: they list which kinds of account have a verified domain. This guide has not checked it against a real tenant.
- Microsoft does not say that Entra ID confirms the addresses it sends, so leave `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED` at `false`, its default. Where your tenant gives the guarantee above, `xms_edov` is the claim to name: it vouches for each token's address on its own, where `true` would count every address the tenant sends as confirmed.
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
- Okta's ID tokens carry `email_verified`, "true if the user's email address (Okta primary email) has been verified", with the `email` scope ([OpenID Connect API](https://developer.okta.com/docs/reference/api/oidc/)). Its access tokens do not, and the user properties that a custom claim can read (`user.id`, `user.status`, `user.profile.$profile_property`, `user.displayName`, `user.locale`, `user.username`, `user.fullName`, `user.realmId`) include none that says so ([Expression Language](https://developer.okta.com/docs/reference/okta-expression-language-in-identity-engine/)). So with access tokens every new user is refused (`identity.email_unverified`), unless you set `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true`. Okta's documentation does not say that every primary email is verified: set it only if your organization's own process makes sure that each user's address is theirs.

### Keycloak

```sh
AUTH_PROVIDER=oidc
AUTH_OIDC_ISSUER=https://<host>/realms/<realm>
AUTH_OIDC_AUDIENCE=<your API's client ID>
```

Keycloak's access tokens carry `email`, `email_verified` and `name`, through the `email` and `profile` client scopes that clients get by default. A user whose **Email verified** is off is refused (`identity.email_unverified`): turn on **Verify email** in the realm's login settings, or mark the address verified when you create the user. Their audience is not your API until you add it, with an audience mapper on the client that users sign in through: in its **Client scopes** tab, open its dedicated scope, then **Add mapper > By configuration > Audience**, and choose the API's client as the included client audience. Before Keycloak 17 the issuer was `https://<host>/auth/realms/<realm>`.

### Others

Any provider that signs JWTs with a published public key works the same way: set the issuer and the audience, and name its claims if they differ. Sign in with Google, for example, is `AUTH_OIDC_ISSUER=https://accounts.google.com`, with your OAuth client ID as the audience and the ID token sent; ask for the `email` scope, and its `email_verified` is "true if the user's email address has been verified; otherwise false" ([OpenID Connect](https://developers.google.com/identity/openid-connect/openid-connect)). For a provider without a discovery document, set `AUTH_OIDC_JWKS_URL` to where its keys are.

Whichever the provider, find the claim that says whether it has confirmed the address, and name it with `AUTH_OIDC_EMAIL_VERIFIED_CLAIM`. Set `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true` only for a provider that sends no such claim, and whose own documentation says it confirms every address it sends.

## Let in only some of the provider's people

Whoever gets a token for this API comes in, and [their first call makes their account](#users-and-their-identities). Where the provider serves other apps too, that can be too many people: an internal tool is for the company's own, say, and its customers sign in at the same provider. The audience does not keep them out. It says which app a token is for, not who may use that app: at Amazon Cognito, "[users in a shared user pool can sign in to any app client](https://docs.aws.amazon.com/cognito/latest/developerguide/application-client-based-multi-tenancy.html)".

**Have the provider keep the others out, if it can.** Then nobody else has a token for this API at all:

- give those who may come in a user pool, a tenant or a realm of their own;
- or, at Entra ID, turn on [**Assignment required**](https://learn.microsoft.com/en-us/entra/identity-platform/howto-restrict-your-app-to-a-set-of-users) for the API and assign the people or groups who may come in. It gives nobody else an access token, but for Global Administrators, whom it does not hold back.

**Otherwise, name a claim of its tokens, and the value that lets people in** ([ADR 0230](../adr/0230-let-in-only-tokens-with-a-given-claim.md)):

```sh
AUTH_OIDC_REQUIRED_CLAIM=cognito:groups=employees
```

- **The claim is what stands before the first `=`, and the value what follows.** A token lets its user in if the claim is that value, or a list that holds it, letter for letter: `Employees` is another value, and so is `employees-of-a-customer`. A boolean counts as the word, so `https://example.com/employee=true` lets in `true` and `"true"`. A number or an object never lets anyone in. Only a claim at the top of the token is read, not one inside another, such as Firebase's `firebase.tenant`.
- **Everyone else gets 403 `identity.account_not_allowed`**, at every call but the health probes, and no account. It is not a 401, which an app answers with a new token, and that one would be refused too. An account from before opens nothing either: someone whom you take out of the group at the provider is refused with their next token. To stop them before the one that they have expires, give them [the policy that denies everything](#when-someone-leaves-a-company).
- **Look at the log once after you set it.** Each time a server starts, it says who may come in: `only people whose token has this claim, with this value, may come in`, with the two, or `everyone with a good token may come in`. Nothing else shows that the variable's name is misspelled. Both lines are at `INFO`, which a `RUST_LOG` such as `warn` leaves out. A blank value, or one without a claim, an `=` or a value, stops the start, and so does one that is not UTF-8.
- **When nobody comes in, the log says why:** a `WARN` names the claim, and says whether the token had no such claim, or had it with another value, but not which. It comes once every 5 seconds at most for each of the two.
- **Accounts that others made before stay**, and open nothing any more. An admin can [delete them](#delete-a-user).

Do not use the audience for this. `AUTH_OIDC_AUDIENCE_CLAIM=tenant` with `AUTH_OIDC_AUDIENCE=employees` lets in the employees alone too. But then nothing checks which app a token is for, so whoever gets hold of a token that an employee has for any other app of the provider, such as that app itself, can use this API as that employee.

### Which claim to name

**One that people cannot set themselves.** Bento cannot tell, and whoever can write the value into their own profile comes in. What the providers' own pages say, read on 2027-01-02:

| Provider | Use | Not |
| --- | --- | --- |
| Cognito | A group: `cognito:groups=employees`. ID tokens and access tokens both [hold the groups](https://docs.aws.amazon.com/cognito/latest/developerguide/cognito-user-pools-user-groups.html), and adding someone to one takes AWS credentials | A custom attribute, such as `custom:tenant`. Unless an app client says which attributes it may write, [people can change their own](https://docs.aws.amazon.com/cognito/latest/developerguide/user-pool-settings-attributes.html) through it, and what they write through one client is in the tokens of all |
| Auth0 | [`org_id`](https://auth0.com/docs/manage-users/organizations/using-tokens), which the token has when they sign in through an organization; or a claim that a post-login Action sets, as [above](#auth0), from [`app_metadata`](https://auth0.com/docs/manage-users/user-accounts/metadata), which people cannot edit | One that comes from `user_metadata`, which they can |
| Entra ID | An [app role](https://learn.microsoft.com/en-us/entra/identity-platform/howto-add-app-roles-in-apps) of the API, which you assign to people or groups: `roles=Employee` | |
| Okta | A [groups claim](https://developer.okta.com/docs/guides/customize-tokens-groups-claim/main/) that you add to the authorization server, in the access token: `groups=employees` | One that comes from an attribute that [people may edit](https://help.okta.com/en-us/content/topics/users-groups-profiles/usgp-user-edit-attributes.htm) |
| Keycloak | A group, which a **Group Membership** mapper puts in a claim: `groups=/employees`, or `groups=employees` with the mapper's **Full group path** off. Or a role, with a **User Realm Role** mapper and a claim of its own, such as `roles`: Keycloak's `realm_access` has the roles inside it, where they are not read | One that comes from an [attribute](https://www.keycloak.org/docs/latest/server_admin/index.html#user-profile) that people may edit |
| Firebase | A [custom claim](https://firebase.google.com/docs/auth/admin/custom-claims), which only a server with the Admin SDK can set: `employee=true` | |
| Google | [`hd`](https://developers.google.com/identity/openid-connect/openid-connect), the domain of the Google Workspace or Cloud organization that the account belongs to: `hd=example.com` | |

What this says of Keycloak was tried on 2027-01-02, with Keycloak 26.8.4 and two people of one realm, an employee and a customer. With the group or the role, the employee came in and the customer did not. And with an attribute that the realm let people edit, the customer wrote `employees` there, and came in. What this says of the others was not tried.

### One Cognito user pool for employees and customers

Say a company's customers sign in at the pool already, and only its employees may use a tool that is built on Bento:

1. **Give the tool an app client of its own** in the pool. Its ID is the audience, so that a token for another app is refused, with a 401.
2. **Make a group for the employees**, and add each of them:

   ```sh
   aws cognito-idp create-group --user-pool-id <user-pool-id> --group-name employees
   aws cognito-idp admin-add-user-to-group --user-pool-id <user-pool-id> --username <username> --group-name employees
   ```

   Where they come in through the company's own provider, they have a group already: Cognito makes one for each identity provider of the pool, `<user-pool-id>_<its name>`, such as `us-east-1_EXAMPLE_MYSSO`, and adds the people who come through it. Name that one in the next step. It does not add [linked users](https://docs.aws.amazon.com/cognito/latest/developerguide/cognito-user-pools-identity-federation-consolidate-users.html), so add those yourself.
3. **Set the variables**, and restart every instance:

   ```sh
   AUTH_PROVIDER=oidc
   AUTH_OIDC_ISSUER=https://cognito-idp.<region>.amazonaws.com/<user-pool-id>
   AUTH_OIDC_AUDIENCE=<the ID of the tool's app client>
   AUTH_OIDC_REQUIRED_CLAIM=cognito:groups=employees
   ```

   To have clients send access tokens instead of ID tokens, do what [Amazon Cognito](#amazon-cognito) says: both hold the groups.
4. **Look in the log** of each instance for `only people whose token has this claim, with this value, may come in`. It is at `INFO`.
5. **Try it as both.** Sign in to the tool as an employee, then as a customer, and call `GET /api/v1/users/me` with each token: the employee gets a 200, and the customer a 403 `identity.account_not_allowed`. Whoever joined the group only after they signed in has to sign in again.
6. **When an employee leaves**, take them out of the group, and end their sessions:

   ```sh
   aws cognito-idp admin-remove-user-from-group --user-pool-id <user-pool-id> --username <username> --group-name employees
   aws cognito-idp admin-user-global-sign-out --user-pool-id <user-pool-id> --username <username>
   ```

   The second revokes their refresh tokens, since AWS's pages do not say whether a token that Cognito renews has the groups of that moment. Nor do they say whether someone who comes in through the company's own provider once more is put back into the group that Cognito made for it, so have that provider sign them in no more. The token that they have already still lets them in until it expires, after an hour by default: to stop them at once, [give them the policy](#when-someone-leaves-a-company) first.

These steps come from AWS's pages, read on 2027-01-02, and were not tried at AWS. What the server does with such tokens has [its tests](#test).

## Single sign-on (SSO)

With `AUTH_PROVIDER=oidc`, single sign-on is set up at the provider, and needs no setting here beyond those above. People sign in there, and each of your apps sends the API the token it gets. The API checks that token. It does not look at how the person signed in: with a password, with Google, or through their company's own provider.

- **For one company**, the provider can be the company's own, such as its Entra ID tenant, its Okta organization or its Keycloak. Its people use the account they already have. A provider that speaks only SAML has to be brought in, as below.
- **For several companies, or a company beside other people**, it is a provider of yours that sends each company's people to sign in at the company's own. This server accepts the tokens of one issuer, so everyone comes through that provider, and has an identity there.

How long someone stays signed in, and which of your apps share it, is up to the provider. Cognito's sign-in pages remember people for [an hour](https://docs.aws.amazon.com/cognito/latest/developerguide/cognito-user-pools-managed-login.html). Firebase keeps a web app's session [for that app's domain only](https://firebase.google.com/docs/auth/web/auth-state-persistence), so an app on another domain asks again. With the settings above, all of your apps can call the API. With Cognito they share one app client, which is the audience there.

### Bring in a company's own provider

Each of the six can sign people in through another provider, over SAML or OpenID Connect. What that needs differs, and so does whether the company's people arrive with a confirmed address. Without one, each of them is refused at their first call: with `identity.email_unverified`, or with `identity.email_required` when the token has no address at all.

| Provider | What it needs | Which of their addresses arrive confirmed |
| --- | --- | --- |
| Firebase | A project upgraded to Firebase Authentication with Identity Platform, for [SAML](https://firebase.google.com/docs/auth/web/saml) and for [OpenID Connect](https://firebase.google.com/docs/auth) | Firebase does not say: look at a token's `email_verified` first. A [blocking function](https://firebase.google.com/docs/auth/extend-with-blocking-functions), which needs the same upgrade, can set it. Over SAML, a token has an address only if the company's provider sends it as the [`NameID`](https://firebase.google.com/docs/auth/web/saml) |
| Auth0 | An [enterprise connection](https://auth0.com/docs/authenticate/enterprise-connections), which depends on your Auth0 plan | Those that the company's provider says are confirmed, and none when it does not say ([Auth0](#auth0)). For Entra ID and AD FS, all or none, as the connection's [Email Verification](https://auth0.com/docs/authenticate/identity-providers/enterprise-identity-providers/azuread-adfs-email-verification) setting says; in an older tenant, all of them, whatever it says, until the tenant's **Default to Email Verification setting for Azure AD/ADFS connections** is on. With the tenant's **Enable email verification flow during login for Azure AD and ADFS connections** on, Auth0 asks each person whose address arrives unconfirmed to confirm it, once, with a code that it emails them at their first sign-in; not someone for whom Entra ID sends no `email` claim. A connection with **Use Common Endpoint** on takes people from any Entra ID tenant, so Auth0 says to have it always set `email_verified` to `false` |
| Cognito | An [identity provider](https://docs.aws.amazon.com/cognito/latest/developerguide/cognito-user-pools-identity-federation.html) in the user pool, on [any feature plan](https://docs.aws.amazon.com/cognito/latest/developerguide/cognito-sign-in-feature-plans.html): Lite, Essentials or Plus | None, until you map the attribute of the company's provider that says so ([Amazon Cognito](#amazon-cognito)) |
| Entra ID | An [external tenant](https://learn.microsoft.com/en-us/entra/external-id/customers/concept-authentication-methods-customers), which takes another Entra ID tenant, or a custom provider over OpenID Connect, SAML or WS-Federation. Its [issuer](https://learn.microsoft.com/en-us/entra/external-id/customers/migrate-from-cognito-to-external-id) is `https://<tenant-id>.ciamlogin.com/<tenant-id>/v2.0`. The same page gives its discovery document under the tenant's name, `https://<tenant-name>.ciamlogin.com/<tenant-id>/v2.0/.well-known/openid-configuration`, while this server looks for one under the issuer. If it finds no keys there, set `AUTH_OIDC_JWKS_URL` to that document's `jwks_uri` | Those that `xms_edov` says are ([Microsoft Entra ID](#microsoft-entra-id)). It never says so of people who come over SAML or WS-Federation, whose accounts "do not have verified domains" ([optional claims](https://learn.microsoft.com/en-us/entra/identity-platform/optional-claims-reference)). For other companies' people, look at a token first: the claim is about domains that your own tenant's administrator has verified |
| Okta | An [identity provider](https://developer.okta.com/docs/concepts/identity-providers/) in your Okta organization, which Okta calls inbound federation | None: its access tokens do not say, so these people are refused, as Okta's own are ([Okta](#okta)). `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true` would let them in, but it vouches for everyone who signs in through Okta: set it only if every company you bring in makes sure, as your own organization has to, that each address is its user's |
| Keycloak | An identity provider in the realm: [identity brokering](https://www.keycloak.org/docs/latest/server_admin/index.html#identity_broker) | None, by default. With the realm's **Verify email** on, Keycloak asks each person to confirm theirs, once, by email. With the identity provider's **Trust Email** on, it counts them without asking: over SAML all of them, and over OpenID Connect all but those that the company's provider says are not confirmed. So where that provider does not say, as Entra ID does not, all of them count |

- **To take a company's word for its addresses is to trust its administrators**, who can give an account any address, someone else's included. Trust Email does that, and so do a mapped claim, a blocking function and a connection's setting. Someone who gets a user here with an address that is not theirs keeps its owner out, with `users.email_taken` ([ADR 0043](../adr/0043-only-confirmed-provider-addresses.md)). So do it only for a company whose administrators give each account the address of the person who uses it, and no other. Otherwise, have your provider ask each person to confirm theirs, as Keycloak can, and Auth0 for Entra ID and AD FS. `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true` cannot be set for one company: it takes the word of all of them, and of every other way to sign in at your provider.
- **One person who comes in two ways**, such as with Google and through their company, may have two identities at the provider, as at Auth0. If both have the same address, the second is refused here, with `users.email_taken`, until the two are linked, here or at the provider, as [Users and their identities](#users-and-their-identities) says. If not, it is a second user. A provider that links them because their addresses match trusts each company further still: whoever sends someone's address signs in as them.
- **What a company's people may do here** is decided by this API's policies. Apart from the one claim that may [let them in](#let-in-only-some-of-the-providers-people), it reads neither their groups and roles at the company nor which company they come from, and keeps no company's data apart from another's ([Not included](#not-included)).

### When someone leaves a company

The API does not hear of it. To shut them out:

1. **Stop them here at once**, with a policy that denies everything, on each user they have here. A deny wins over all that their roles and groups allow, from their next request, whatever token they hold ([What they may do](../architecture.md#what-they-may-do)). Taking away their roles is not enough: they keep what every signed-in user may do.

   Find those users in the identity module's database, by the person's identities at the provider. Do not go by address: someone who comes in two ways may be two users, and an address here may be an old one.

   ```sql
   SELECT user_id, issuer, subject FROM identity.external_identities
   WHERE user_id IN (
     SELECT user_id FROM identity.external_identities
     WHERE issuer = '<AUTH_OIDC_ISSUER>' AND subject IN ('<one of their subjects>', '<another>')
   );
   ```

   - Give it each of their subjects that you know of. A subject is their ID at the provider, as the claim that `AUTH_OIDC_SUBJECT_CLAIM` names gives it: with the settings above, `oid` for Entra ID, `uid` for Okta, and `sub` for the others. With any other ID of theirs, the query finds nobody, though they have a user here.
   - It lists every identity that leads to those users, so perhaps one that you did not know of: block that one too, in step 2. One of another issuer, such as a former provider's, lets nobody in any more.
   - Where people may also come as themselves, not for their company, an account is theirs to keep only if nothing of the company's has ever led to it: not its identity, linked here or at the provider, nor its address or phone number, nor a Google or Microsoft account that it gave them. Leave such an account, and its identities, out of these steps. Take away only the roles, groups and policies that it has for the company, and read what it changed, as below.
   - Any other account of theirs, or one that you are not sure of, goes through the steps: the company could still sign in to it, such as with a password reset. They start again with a new identity at the provider, under another address, and so with a new account here. No call of this API moves what is theirs to it, so do that by hand before step 3.

   ```sh
   # Once, with an admin's token: the policy.
   curl -X PUT localhost:8080/api/v1/policies/DenyEverything -H "authorization: Bearer $TOKEN" \
     -H "content-type: application/json" \
     -d '{"document": {"Statement": {"Effect": "Deny", "Action": "*", "Resource": "*"}}}'
   # For each user_id above, and never your own: it stops an admin too.
   LEAVER_ID=<the user_id>
   curl -X PUT "localhost:8080/api/v1/users/$LEAVER_ID/policies/DenyEverything" -H "authorization: Bearer $TOKEN"
   ```

   Their calls are then refused, with 403 `authorization.denied`, or with a 404 where the API hides what a caller may not see, such as `users.not_found` for their own profile and `orders.not_found` for their own order. For the wrong person, or for one who comes back, `DELETE /api/v1/users/{id}/policies/DenyEverything` undoes it; after step 2, unblock their identities at the provider too. An admin who gave it to themselves needs another admin for that: where there is none, `bento grant-role` makes one ([The first admin](#the-first-admin)).

   An identity that the query does not find has no user here yet, but a token it already has can still make one, which may do what every signed-in user may. So run the query again as soon as step 2 is done, and again until that token has expired, which takes as long as your provider lets a token live, a day by default at Auth0, and give each user it finds the policy.

   If they could change who may do what here, as an admin can, read what they changed too: `GET /api/v1/audit/changes?actor=<user_id>&limit=100`, then each next page with `&after=<nextCursor>`. Their changes stay until you undo them, such as a role they gave another account, or a policy they widened. If one of them let someone else change who may do what, read what that account changed, the same way. Where its record names no `principalId`, as for a widened policy, read every change since then instead, without `actor`.

2. **Block each of their identities at the provider in `AUTH_OIDC_ISSUER`**: the one that comes through their company, and any other, such as one with Google, or one that the query listed, but none of an account that they keep. Where blocking does not end its sessions and refresh tokens there, end those too. Where that provider is not the company's own, do so even if the company has removed them: the company's provider no longer signs them in, but yours may go on renewing the tokens of a sign-in it already has. While the company's provider would still sign them in, block them rather than delete them, or yours lets them in again.

   Where yours takes changes from a company's directory, over SCIM, the company can do this itself for the identity that comes through it, but not for the others: when it deactivates someone, Auth0's [inbound SCIM](https://auth0.com/docs/authenticate/protocols/scim/configure-inbound-scim) blocks that identity, ends its sessions and revokes its refresh tokens.

3. **Delete their users here**, if what they own should go too, once the last token they were given has expired ([Delete a user](#delete-a-user)). Nothing undoes this step, and it takes away the policy of step 1 as well. So while the company's provider would still sign them in, leave their identities blocked at the provider, rather than delete them there first. As long as a user is here, its address stays taken: the next person to whom the company gives it is refused here, with `users.email_taken`.

What this section says of Keycloak was tried on 2026-12-23, with Keycloak 26.8.4 and a second realm in the company's place, and so were the three steps above, for someone with two users here, and a third identity that only the query named, and steps 1 and 2 for someone whose own account the company's identity led to as well. Once the company had disabled the first person, Keycloak went on renewing their token, and this server took it, until they had the policy of step 1: then the same token was refused. What this section says of the other providers comes from their own pages, and was not tried.

## Users and their identities

- **A user is their identity at the provider**: the issuer and the subject, never the email address. Linking by address would let anyone who controls that address somewhere else take the account. So a second identity with an address that is already taken, such as the same person signing in through another connection, is refused with `users.email_taken` (409). Link the identities here (see [Bring existing users along](#bring-existing-users-along)), or in the provider, as most allow. There, keep the subject of the identity that has its user here: Auth0, for one, keeps that of the [primary identity](https://auth0.com/docs/manage-users/user-accounts/user-account-linking). With the other subject, neither way in finds the user. An account that another identity made is the person's only if they can call the API with that identity too, which keeps its way in once theirs is linked. When the account is someone else's, an admin deletes that user, which frees the address ([Delete a user](#delete-a-user)).
- **A new user needs a confirmed email address**, or the call is refused: with `identity.email_required` (403) when the token has no address, and with `identity.email_unverified` (403) unless the token says that the provider has confirmed it. A token without the claim counts as unconfirmed, as does one whose claim is `null`, and so does a claim that is neither a boolean nor the string `true` or `false`: an address that nobody confirmed could be anyone's, and whoever has it here keeps its owner out, with `users.email_taken` ([ADR 0043](../adr/0043-only-confirmed-provider-addresses.md)). The server logs a WARN, with the issuer, each time it refuses a token for want of the claim. For a provider that leaves the claim out, but confirms every address it sends, set `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true`: a token without the claim, or whose claim is `null`, then counts as confirmed, and one that says `false`, or anything else but `true`, is still refused. Set it only when the provider's documentation says so, since it lets in whatever address the token carries. The check runs once, when the user is made: a user who exists keeps working.
- **A link counts only as this server signed it** ([ADR 0182](../adr/0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)), so nobody signs in as someone else by changing `identity.external_identities`. At a user's first call, the server signs a link to the account with the ID that it makes for them, and to no other that the database finds: that call then fails with an internal error, whose log names both. A link that was changed counts as none, and the user's next call makes their own again, with the same ID. One that you had added yourself is not made again: that call is refused with `users.email_taken` until you [link them anew](#bring-existing-users-along).
- **The address and the name are copied once**, when the user is created. Changes at the provider do not reach the users module, and users deleted there stay here until an admin deletes them here too ([Delete a user](#delete-a-user)).
- **The user's ID comes from their identity**: a UUID made from the issuer and the subject. A new user's first calls, even simultaneous ones, make one user.
- **The provider's scopes, groups and roles are not read**, but for the claim that [lets people in](#let-in-only-some-of-the-providers-people), if you name one. What a caller may do is decided by this API's policies ([ADR 0009](../adr/0009-access-module.md)): give roles with `bento grant-role` or `PUT /api/v1/users/{id}/roles/{role}`.

## The first admin

Call the API once with your token, which makes your user and answers with its `id`, then give that id the admin role:

```sh
curl -s localhost:8080/api/v1/users/me -H "authorization: Bearer $TOKEN"
USER_ID=<the id>
cargo run -p server -- grant-role "$USER_ID" admin
```

When it is for someone else, they read their id the same way, with their own token, and give it to you in person, or over a channel where you know that it is them. `grant-role` refuses an address, which does not say whose account it is ([ADR 0100](../adr/0100-give-a-role-by-the-users-id-never-by-an-address.md)).

`grant-role` checks no token, so it runs while the provider is down, and so do `attach-policy` and `detach-policy`, which repair access after a lockout.

## Bring existing users along

Users who already exist, from `AUTH_PROVIDER=builtin` or from another provider, have no link to their new identity: their first call would be refused with `users.email_taken`. So import them into the provider, and link each identity to its user before switching. A link that you add with SQL counts once Bento has signed it ([ADR 0182](../adr/0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)):

1. Run the new release's `bento migrate`, still with the old `AUTH_PROVIDER`, so that `identity.external_identities` exists. Data from a release before 0.5.0 is [encrypted and signed](encrypt-sensitive-data.md#2-bring-a-database-that-was-used-without-encryption) first, until every instance runs without `APP_ENCRYPTION`.
2. Still without that setting, run [`bento keys check identity`](encrypt-sensitive-data.md#5-find-what-does-not-count), which changes nothing. It names each session, link, secret and password's hash that something other than the server put into the database or changed there, and ends with exit code 1 if there is one. [Find out how it came there](../product/runbook.md#cybersecurity-procedure-selection), and delete it, until the check names none. So far, such a row has let nobody in. Step 5 cannot tell it from your links: it would sign it too, and from then on it would count for good.
3. Set `APP_ENCRYPTION=both`, and restart every instance. Until step 6, what nobody signed counts too, as before release 0.5.0. So whoever can write to the database can let themselves in, and step 5 signs that as well: take these steps in one go.
4. Add the links:

   ```sql
   INSERT INTO identity.external_identities (id, issuer, subject, user_id, linked_at)
   VALUES (uuidv7(), 'https://securetoken.google.com/my-project', '<their subject at the provider>', '<their id here>', now());
   ```

5. Run `bento keys rotate identity`, also with `APP_ENCRYPTION=both`. It signs what this module has there as it is, whoever wrote it, and leaves the other modules' rows alone.
6. Unset `APP_ENCRYPTION`, set `AUTH_PROVIDER=oidc` with [its settings](#configure), and restart every instance. One that finds a link without a signature does not start: go back to step 5.

`uuidv7()` is Postgres 18's: the link's own key ([ADR 0028](../adr/0028-uuid-primary-keys.md)). Most providers can import users in bulk and report the subject that each one gets. Some let you choose it: in Firebase, the UID can be the user's ID here.

`GET /api/v1/users` lists everyone's id, address and name to an admin, a page at a time, for the import and for this. The table `users.users` shows neither an address nor a name, since both are encrypted there.

Passwords are stored as Argon2id hashes in `identity.credentials`, encrypted. Between steps 5 and 6, `password_hash` there holds each of them readable too, for a provider that can import them. Whether one can varies; if it cannot, users set a new password at the provider.

Going back to `builtin` works the other way round: the users are still here, and those without a password set one with a password reset (`POST /api/v1/auth/request-password-reset`). Correct their addresses before you switch. An address is copied from the provider once, when the user is created, so one that changed at the provider is stale here, and whoever holds the old address could set the account's password with a reset. Compare what `GET /api/v1/users` lists with the provider's export, and correct each address that differs, with [`bento users correct <id> --email`](../product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name).

## Tokens are not revoked

The API checks a provider's token by itself, so the token keeps working until it expires, even after its user has signed out or been blocked at the provider. The tokens this server signs are different: their sessions can be ended, which stops them at once ([ADR 0026](../adr/0026-revoke-access-tokens.md)). Keep tokens short-lived, an hour or less, as Firebase's and Cognito's are by default. Roles and policies, by contrast, apply from the next request, so a policy that denies everything stops someone before their token expires ([When someone leaves a company](#when-someone-leaves-a-company)).

## Delete a user

Delete them at the provider first, then here, with `DELETE /api/v1/users/{id}` or the `deleteUser` mutation, once the last token the provider gave them has expired ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)). Where a company's own provider would still sign them in, through yours, block them at yours instead of deleting them there. Deleted there, they would come back and make a new user here, and nothing below prevents that ([When someone leaves a company](#when-someone-leaves-a-company)).

The order matters because this server cannot stop the provider's tokens. Deleting a user here deletes their account, and a job then erases what every module holds about them, their link to the provider included: at once, and again once the requests that were running have ended, two minutes later with the default timeouts. A token of theirs that is still good after that is a first call again, under the same ID, since the ID comes from their identity. Until the erasure has finished, that call is refused with 409 `users.erasure_pending`, and no account is made: a pass of the erasure still to run erases by that ID. The erasure has ended when its latest last pass has succeeded, after its first pass, normally two minutes after the first pass with the default timeouts. The call is still refused for as long after as a try of a pass that began before may run, the longest a request or a try of a job may, and a minute: two more minutes with the default timeouts. Then the call makes the account again, empty, and no pass of the old erasure, however late it runs, changes it, nor does a job of the files module that one queued, which deletes only the files made until its pass. The exceptions are a pass that a release before #279 queued, which erases by ID as it did, a files job of such a release where [ADR 0142](../adr/0142-delete-by-an-old-files-job-only-what-was-created-until-it-was-queued.md#consequences) says so, and a try that runs past its own timeout, as in a process frozen past it ([ADR 0094](../adr/0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md#consequences)). Nobody has to check that every pass has run: the refusal is the check. While a pass waits as a dead job, the ID stays refused until an admin retries it, as [RB-05](../product/runbook.md#rb-05-handle-dead-jobs) says. During a rollout from a release before #279, where instances of both run at once, it can stay refused after the erasure, until an admin releases it as that procedure's step 6 says; and a last pass that a worker of that release queued can end the erasure early, which leaves the new account what a request still running wrote after that pass ran ([ADR 0094](../adr/0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md#consequences)).

Deleted or blocked at the provider first, with their sessions ended there too, they get no new token. A request that checked their last token just before it expired may still be running when you delete them, and write for them: the erasure's last pass, which runs once that request has ended, erases what it wrote. After that, nothing brings them back but their identity signing in again, unblocked or enrolled again, which makes a new, empty account under the same ID. If a token of theirs did, because it had not expired when the erasure finished, delete them here again.

## Keys and outages

- The keys are refetched when they are an hour old, and when a token names a key the API has not seen, at most once a minute, so the provider can rotate its keys without warning. A key that the provider withdraws stops working once the keys are refetched, even where those left are all for encryption, or cannot be read here. Only keys that may check signatures count: not one whose `use` is `enc`, whose `alg` is for encryption, whose `key_ops` leaves out `verify`, or whose curve is X25519 or X448. Where none of those can be read, as for an algorithm or a curve that the server does not take, such as ES512 or P-521, it keeps only the old keys that the provider still publishes, the same public key, written the same way, under the same `kid`. In 0.3.0 and earlier, publish a new key for signatures that the server can read as you withdraw the old one ([KI-48](../product/known-issues.md#known-issues)).
- If the provider cannot be reached, the API keeps the keys it has. `bento serve` does not start without them, though: an instance without keys would take requests, and refuse each signed-in one that a running instance can serve. The commands that check no token, `bento work` and those that change access, start without them. A token that names a key it does not have then gets a 500, not a 401: the provider may have rotated to that key. So does one while none of the provider's keys for signatures can be read. A token for an algorithm that the server does not take, or that names no key, is refused either way. A provider that publishes no key for signatures, an empty key set or keys for encryption alone, has withdrawn every key, and every token is refused until it publishes one.
- An RSA key shorter than the 2048 bits that [RFC 7518](https://www.rfc-editor.org/rfc/rfc7518#section-3.3) requires is not used, nor an Ed25519 key whose `x` is not the 32 bytes that [RFC 8032](https://www.rfc-editor.org/rfc/rfc8032#section-5.1.5) gives it, is not a point on the curve, or is one of small order, for which anyone can make a signature: a token that names one is refused, and each time the keys are fetched, the log says, for each such key, `the identity provider publishes an RSA key shorter than 2048 bits`, `an Ed25519 key that is not 32 bytes long`, `an Ed25519 key that is not a point on the curve`, or `an Ed25519 key of small order, for which anyone can make a signature`. `bento serve` does not start if the provider publishes no other key. In 0.3.0 and earlier, a token that names an Ed25519 key shorter than that ends its request without an answer, and logs a panic, whoever sends it, and anyone can sign a token that a key of small order takes: have the provider publish neither.
- The server needs outbound HTTPS to the provider. The Docker image has the CA certificates.
- Expiry is checked against the server's clock: keep it in sync.

## What callers see

| Response | When |
| --- | --- |
| The caller is anonymous; a route that needs a user answers 401 with `WWW-Authenticate: Bearer error="invalid_token"` | The token's signature, issuer, audience or expiry is wrong, or it names no user |
| 403 `identity.email_required` | A new user's token is good but has no email address. The caller is not made anonymous: the request is refused whatever its route, account flows included, and counts against the caller's address where requests are limited |
| 403 `identity.email_unverified` | A new user's token does not say that the provider has confirmed the address: it says `false`, or, unless `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true`, nothing. As above, whatever the route |
| 403 `identity.account_not_allowed` | The token is good, but does not have the claim that `AUTH_OIDC_REQUIRED_CLAIM` asks for, or not with that value ([who may come in](#let-in-only-some-of-the-providers-people)). As above, whatever the route, and so for someone who has an account |
| 422 `users.invalid_email` | A new user's address is not one that this server takes: it is not `local@domain.tld`, or it holds a character that does not show, such as a zero-width space ([ADR 0127](../adr/0127-refuse-invisible-characters-in-email-addresses.md)). As above, whatever the route |
| 500 `internal` | The token names a key the API does not have, and the API cannot tell whether the provider signs with it: the provider's keys cannot be fetched, an outage at the provider or on the way to it, or none of those that it publishes for signatures can be read here, as when it withdraws a key and publishes only keys for signatures that the API cannot read. The log says which |
| 409 `users.email_taken` | Another user has the address |
| 409 `users.erasure_pending` | The token's identity had an account that was deleted, and its erasure has not finished, or finished only moments ago: try again in a few minutes. Refused whatever the route, as `identity.email_required` is, and counted against the caller's address where requests are limited: past that limit, 429 instead |
| 404 `identity.provider_managed` | An account flow: sign-up, sign-in, refresh, sign-out, email verification, changing or resetting a password, letting an app in, listing the apps or disconnecting one |

## Test

End-to-end tests start the app against `identity_infrastructure::testing::FakeProvider` (the crate's `testing` feature), a provider on 127.0.0.1 that publishes a discovery document and keys and signs tokens: `TestApp::with_provider(&provider)`, then send `provider.token("ada")`. See `server/tests/api/provider.rs`.

What [Single sign-on](#single-sign-on-sso) says of this server has its tests:

- there, one issuer and one audience in `tokens_it_did_not_sign_for_this_api_are_refused`, confirmed addresses in `an_account_needs_a_confirmed_email_address`, roles given here in `its_users_are_users_like_any_other`, and no signing up or in here in `the_account_flows_are_the_providers`;
- in `server/tests/api/access.rs`, a deny that wins at once in `policies_admins_write_apply_at_once_and_a_deny_wins`, and a policy on one user in `a_policy_attached_to_a_user_applies_to_them_alone`;
- in `server/tests/api/erasure.rs`, a token that is still good after its user was deleted here in `behind_a_provider_a_live_token_brings_a_deleted_user_back_empty`;
- in `modules/access/application/src/grants.rs`, the policy that goes with its user in `an_erased_user_loses_their_roles_groups_and_policies`;
- in `modules/identity/application/src/provider.rs`, a second identity with a taken address in `an_email_another_account_has_is_refused_until_resolved`.

What [Let in only some of the provider's people](#let-in-only-some-of-the-providers-people) says of this server has its tests too:

- in `server/tests/api/provider.rs`, over REST and GraphQL, who comes in and who gets no account in `only_those_whose_token_has_the_required_claim_come_in_and_get_an_account`, the next token of someone who left the group in `whoever_is_taken_out_of_the_required_group_is_refused_with_their_next_token`, and a token for another app in `the_required_claim_lets_in_no_token_for_another_api`;
- in `server/tests/commands.rs`, a blank value and half a one in `a_required_claim_that_is_blank_or_half_a_one_stops_a_command_with_an_error`, and the two lines of the log in `behind_an_identity_provider_serve_logs_who_may_come_in_and_few_of_the_refusals`.

The query and the commands of [When someone leaves a company](#when-someone-leaves-a-company) have none: they were run by hand, as that section says.

## Not included

- More than one provider or issuer at a time, Entra ID's `common` and `organizations` endpoints among them, or a provider and passwords together. One provider can bring in many: see [Single sign-on](#single-sign-on-sso).
- Single sign-on without a provider. This server is not an OpenID Connect client or a SAML service provider: it sends nobody to another provider to sign in.
- More than one claim or value that lets people in, a pattern, and a claim inside another one: a group at the provider gathers whoever may come in.
- Companies as tenants. The API does not read which company someone comes from, and does not keep one company's data apart from another's.
- A company's directory making and removing users here, over SCIM, and its groups giving them roles here.
- Signing someone out everywhere at once, such as through OpenID Connect's [Back-Channel Logout](https://openid.net/specs/openid-connect-backchannel-1_0.html), and a limit here on how long a provider's token may last.
- Tokens that name no user, such as machine-to-machine (client credentials) tokens. They are refused only because they carry no email address: the API cannot tell them from a user's token otherwise. Don't add an email claim to them at the provider (with a mapper, a hook or an action), or each client becomes a user. This server's own service accounts are unavailable behind a provider too, so programs cannot call the API yet ([call the API from another service](call-the-api-from-another-service.md#behind-an-identity-provider)).
- Copying profile changes from the provider, and removing users whom the provider deleted: an admin deletes them here too.
