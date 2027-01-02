# Let people connect apps to their account

An app that acts for a person, such as an AI assistant, needs that person's yes, and a token of its own. This guide turns on the page where people give both: they see who asks, sign in with their email address and password, and connect the app, or don't. It is OAuth 2.1's authorization code grant ([ADR 0165](../adr/0165-let-people-connect-apps-on-a-page-of-this-server.md)).

**No part of the API takes an app's token yet.** MCP is to be the first (#422). Until it is there, every app that asks is refused with `identity.invalid_target`, whatever you set, so there is no use in turning this on in production.

This needs the server to keep its own accounts. Behind an identity provider (`AUTH_PROVIDER=oidc`), people let apps in on the provider's own pages, and the server does not start with `AUTH_CONNECTED_APPS`. A program that calls the API for itself, rather than for a person, signs in as a [service account](call-the-api-from-another-service.md) instead.

## How it works

```mermaid
sequenceDiagram
    participant A as App
    participant P as Person's browser
    participant S as API (bento)
    A->>S: GET /.well-known/oauth-authorization-server
    A->>P: opens /oauth/authorize?client_id=…
    P->>S: who asks, and for what?
    S->>A: GET the document at client_id
    S-->>P: "Connect claude.ai to your account?"
    P->>S: yes, with email and password
    S-->>P: go back to the app, with this code
    P->>A: the code
    A->>S: POST /api/v1/auth/token, the code and its PKCE secret
    S-->>A: access_token for 15 minutes, refresh_token
```

- **An app is the address of a document that it publishes**, such as `https://claude.ai/oauth/claude-code-client-metadata` ([OAuth Client ID Metadata Documents](https://datatracker.ietf.org/doc/html/draft-ietf-oauth-client-id-metadata-document-03)). HTTPS proves which host that is on, and nothing else about the app is proved. Nobody registers it here.
- **It asks for one part of the API**, by its address, and its token opens that part alone. REST and GraphQL refuse it.
- **There, it is the person.** The policies decide what it may do, as they do for the person, at each call.
- **It stays connected** until the person ends it, or for as long as it asks for a new token at least every 30 days (`AUTH_REFRESH_TOKEN_TTL_SECS`).

## 1. Turn it on

It takes two settings and a feature. The settings say which apps may ask:

```sh
APP_PUBLIC_URL=https://api.example.com
AUTH_CONNECTED_APPS=claude.ai,chatgpt.com
```

- **`APP_PUBLIC_URL`** is the address at which browsers and apps reach this server, without a path. Behind a proxy, it is the proxy's. It has to be `https`, unless it is on this machine, as `http://localhost:8080` is.
- **`AUTH_CONNECTED_APPS`** names the hosts whose apps may ask. A host is matched exactly: `claude.ai` lets in nothing from `www.claude.ai`. Name one only if you trust everybody who can publish a file there, since each can ask your users in that host's name. `*` lets in the apps of any host.

Two things around the server have to fit:

- **What is in front of it** passes on `/oauth/authorize` and `/.well-known/oauth-authorization-server` too, not `/api` and `/graphql` alone. Where `APP_ALLOWED_HOSTS` lists the hosts that the server answers for, have it list that of `APP_PUBLIC_URL`, or the one that the proxy sends in its place. The page then opens under no other name.
- **The server itself reaches those hosts**, over HTTPS, port 443. It uses no proxy that the environment names, and it reads from public addresses alone, so that no app can have it call into your network.

Restart the server. Then turn on the feature `identity:ConnectedApps`, which is off, as [every feature](../architecture.md#feature-flags) is until an admin turns it on:

```sh
bento set-rollout identity:ConnectedApps '{"everyone": true}'
```

`PUT /api/v1/features/identity:ConnectedApps`, with an admin's token, does the same. Either prints the feature as it then is, and applies from the next request, with no restart. To begin with a few people, or with a share of them, give their ids or the share instead ([rollouts](../architecture.md#rollouts)): then anyone can open the page, and only they can connect an app on it.

Ask the server what an app asks it first:

```sh
curl -s https://api.example.com/.well-known/oauth-authorization-server
# {"issuer":"https://api.example.com","authorization_endpoint":"https://api.example.com/oauth/authorize","token_endpoint":"https://api.example.com/api/v1/auth/token",…}
```

A 404 `identity.connected_apps_off` says that `AUTH_CONNECTED_APPS` is not set, and a 404 `feature.unavailable` that the feature is on for nobody.

## 2. What people see

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/connect-app-dark.png">
    <img src="../assets/connect-app-light.png" width="460" alt="The page: Connect claude.ai to your account? It says what the app could do and where the browser goes next, warns that any program on this computer can say that it is claude.ai, and asks for the email address and the password.">
  </picture>
</p>

- The page names the app by its host, and the name that the app gives itself as just that.
- It warns when the browser goes back to a program on the person's own computer, as it does for a command-line tool, since any program there can say that it is that app.
- It asks for the password each time, even from someone who is signed in to your web app. Wrong passwords count with those at signing in (`AUTH_LIMIT_SIGN_IN_*`).
- Whatever is wrong with a request, the browser stays on the page, which says what it is.

## 3. Show your own page instead

The page calls two routes, which a page of yours can call too. Have your proxy answer `/oauth/authorize`, where apps send people, with your page, and leave `/api` to this server, so that both are at one address.

Pass on the query that the app opened the page with, as it is. First ask who it is:

```sh
curl -s "https://api.example.com/api/v1/auth/authorize?$QUERY"
```

```json
{
  "host": "claude.ai",
  "name": "Claude Code",
  "resource": "https://api.example.com/mcp",
  "returnsTo": "localhost:3118",
  "returnsToThisComputer": true,
  "declineUrl": "http://localhost:3118/callback?error=access_denied&state=xyz&iss=https%3A%2F%2Fapi.example.com"
}
```

If the person says no, send the browser to `declineUrl`. If they say yes, send their answer, and then the browser to `returnUrl`:

```sh
curl -s "https://api.example.com/api/v1/auth/authorize?$QUERY" -H 'Content-Type: application/json' \
  -d '{"email": "ada@example.com", "password": "correct horse battery staple"}'
# {"returnUrl":"http://localhost:3118/callback?code=…&state=xyz&iss=https%3A%2F%2Fapi.example.com"}
```

A page of yours is where people type their password, so it has to do what the server's does:

- **Name the app by `host`**, never by `name` alone: an app can call itself anything, even a sentence that sounds like yours. So put `name` on a line of its own, below words that say whose it is. Show both as text, never as HTML.
- **Warn when `returnsToThisComputer` is `true`.**
- **On any error, stay on the page** and show it. Never send the browser on to an address from the query.
- **Let nobody frame it**, with `Content-Security-Policy: frame-ancestors 'none'`, run no script of anybody else's on it, and send `Referrer-Policy: no-referrer`.

## 4. See and disconnect apps

People do so for themselves, with their own access token. Your web app can show them the list:

```sh
curl -s https://api.example.com/api/v1/auth/connected-apps -H "Authorization: Bearer $TOKEN"
# {"items":[{"id":"01a2b02d-…","userId":"01a2b02d-…","host":"claude.ai","name":"Claude Code","resource":"https://api.example.com/mcp","returnsTo":"localhost:3118","connectedAt":"2026-12-26T02:28:38.206904Z","lastUsedAt":"2026-12-26T02:28:38.224004Z","expiresAt":"2027-01-25T02:28:38.224004Z"}],"nextCursor":null,"previousCursor":null}
curl -s -X DELETE https://api.example.com/api/v1/auth/connected-apps/$ID -H "Authorization: Bearer $TOKEN"
# HTTP 204
```

`lastUsedAt` is when the app last got a token. Over GraphQL, the fields are `connectedApps` and `disconnectApp`. An admin does the same for anyone, with `?userId=<id>`: `AdministratorAccess` allows it.

| What happens | The app |
| --- | --- |
| The person disconnects it, signs out of every other session, or changes or resets their password; or an admin deletes the person | is out at once, with the access token that it has |
| The person signs out of their own session | stays |
| Its code, or a refresh token that it has used, comes back | is out at once, since someone else may hold a copy, and the log says so in a `WARN` |
| It asks for no token in 30 days (`AUTH_REFRESH_TOKEN_TTL_SECS`) | is out |

Each time that someone connects or disconnects an app is recorded, with who and when, but not which app ([changes are recorded](../architecture.md#what-they-may-do)).

## 5. Take it away again

- **Every app, at once.** Turn the feature off, with no restart: `bento set-rollout identity:ConnectedApps '{}'`. The page answers 404, no app gets a token, and those that they have are refused. No connection ends: people still see their apps on their list, and can disconnect them, and once the feature is on again the rest go on, unless their 30 days ran out.
- **One host.** Take it out of `AUTH_CONNECTED_APPS`, and restart. The same then holds for its apps, until you name it again.
- **New ones only.** The policy `IdentityConnectedApps`, which every signed-in user holds, allows people to connect apps, list them and disconnect them. Leave it, so that they can still see what they have, and deny the first, for everyone or for a group ([how](change-the-default-policies.md)):

  ```json
  {"Statement": {"Effect": "Deny", "Action": "identity:ConnectApp", "Resource": "*"}}
  ```

## When an app cannot be connected

The page shows the reason, and the code for whoever makes the app:

| Code | Means | Do |
| --- | --- | --- |
| `identity.app_not_allowed` (403) | `AUTH_CONNECTED_APPS` does not name the app's host | Name it, if you trust it |
| `identity.invalid_target` (422) | The app asks for a part of the API that takes no tokens of apps | Give the app the address that this server gives that part |
| `identity.unreadable_app` (422) | The server could not read the app's document, or it does not say what it must | Read the reason on the page. If it could not be fetched, look for `an app's document could not be fetched` in the log, with `RUST_LOG=info,identity_infrastructure=debug` |
| `identity.invalid_app_request` (422) | The app did not ask as it must: without PKCE (`S256`), with a `scope`, or with a `redirect_uri` that its document does not list | The app's maker has to change it. An app that can only register itself (dynamic client registration) does not work with this server |
| `feature.unavailable` (404) | The feature `identity:ConnectedApps` is off, or, once the person has typed their password, off for them | [Turn it on](#1-turn-it-on), for them too |
| `authorization.denied` (403) | A policy says that the person may not | [See which](change-the-default-policies.md#see-what-applies) |
| `identity.too_many_attempts` (429) | The address opened the page more than `AUTH_LIMIT_CONNECT_APP_PER_ADDRESS` times, 50 in 15 minutes by default, or the limits on signing in are used up | Wait as many seconds as `Retry-After` says. Behind a proxy, set `APP_CLIENT_IP_HEADER`, or everyone shares one address |

At the token endpoint, an app gets OAuth's errors: `invalid_grant` for a code or a refresh token that is of no use, and it has to ask the person again; `invalid_client` once its host is no longer named; and `unsupported_grant_type` where no app is let in at all, or none for now, while the feature is off: its token works again later, so it should keep it.

## What this cannot do for you

- **It cannot tell people whom to trust.** Whoever says yes gives the app all that they may do in that part of the API.
- **It cannot make an app careful.** An app has to check that the `state` that comes back is the one it sent, and keep its tokens to itself.

## Test it

End to end, as `server/tests/api/connected_apps.rs` does: a person says yes, the app exchanges its code, and each way of ending the connection puts it out.
