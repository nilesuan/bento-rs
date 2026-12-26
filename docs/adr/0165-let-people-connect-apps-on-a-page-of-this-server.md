# 0165. Let people connect apps to their account on a page of this server, as sessions that open one part of the API

- Status: accepted
- Date: 2026-12-26
- Amends [0013](0013-feature-flags.md): the port also says whether a feature is on for anyone, for a step before its caller has signed in; and a feature may stay for good, to stop a part of the server at once
- Amends [0025](0025-service-accounts.md): the token endpoint takes two more grants, for apps, and a `resource` with every grant
- Amends [0026](0026-revoke-access-tokens.md) and [0093](0093-list-revoked-tokens-later-when-the-list-cannot.md): an app's connection is a session, which its person can end by itself, and whose access tokens are listed as a sign-out's are
- Amends [0033](0033-who-authorizes.md): the flow in which a person lets an app in asks the authorizer, once their password has shown who they are
- Amends [0038](0038-limit-attempts.md) and [0137](0137-log-refused-attempts-once-every-5-seconds-for-each-flow.md): looking up which app asks is limited, and its refusals are logged as the other flows' are
- Amends [0039](0039-delete-rows-past-their-retention-period.md): what is known of an app is deleted as its last refresh token is
- Amends [0041](0041-record-changes-to-who-may-do-what.md): letting an app in, and disconnecting it, are recorded
- Amends [0074](0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md): an app's tokens are dated as those of a refresh are
- Amends [0133](0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md): a wrong password on the page is logged as a refused sign-in is, and a code that comes back as a refresh token that does

## Context

AI apps are to call the API over MCP (#422), and never without a token. The maintainer asked for what gives a person's app one first (#429). [MCP's authorization](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/index.md) is OAuth 2.1's code flow: the app opens a page of the server's in the person's browser, they sign in and let it in there, and the app exchanges the code that it is sent for tokens. Behind an identity provider, that page is the provider's. With its own accounts, Bento had none: its token endpoint took service accounts alone ([ADR 0025](0025-service-accounts.md)).

**Whose page it is.**

1. The project's web app's. Then a project without one has none, and each project writes by itself the page where a mistake costs the most.
2. The server's. [Pages are left out by design](../architecture.md#left-out-by-design), since they bring a template engine and cookies.

**How the server knows an app.**

1. An admin registers each. Nobody can connect an app that an admin has not heard of, nor a new version of one.
2. Apps register themselves ([RFC 7591](https://www.rfc-editor.org/rfc/rfc7591)), under any name, and anyone can fill the table. MCP has deprecated it.
3. An app is known by the address of [a document that it publishes](https://datatracker.ietf.org/doc/html/draft-ietf-oauth-client-id-metadata-document-03). HTTPS then proves its host, and nothing is registered.

**What its tokens open.**

1. All that the person may do. An assistant that reads what strangers write could then be talked into anything that its person may do.
2. What scopes say. Policies decide here what someone may do, and scopes would be a second answer to the same question.
3. The one part of the API that the app asked for.

**What a connection is.** A grant of its own is one more thing that a password reset, a deletion and each later flow of the kind must remember to end.

**What turns it on.** The maintainer asked for optional parts of a module to be off by default, and to be turned on and off while the server runs.

1. A setting. To stop every app, someone then has to restart every instance, perhaps in the middle of an incident.
2. A [feature flag](../architecture.md#feature-flags). It holds no list, and somebody has to name the hosts whose apps are trusted. It is also asked for a caller, and the page opens before there is one.

## Decision

- **The page is this server's, `GET /oauth/authorize`, and one fixed file.** It is the same whatever its query says, and its script asks the API what to show, and shows it as text alone. So it needs no templates and no cookies. Its Content Security Policy names its one script and its one style by their hashes, and forbids frames and everything else. It sends the browser on only once the person has pressed a button, and never for a request that the server refused.
- **It calls two routes that a project's own page can call too**, `GET` and `POST /api/v1/auth/authorize`, with the app's query: one says who asks and for what, the other takes the answer.
- **The answer takes the person's email address and password, each time**, whoever is signed in. With an access token alone, whoever has stolen one could turn 15 minutes into a connection that lasts. The attempt counts with those at signing in, so that the page is no way around their limits.
- **An app is the address of its document.** The page names it by the host, which is what is proved, and shows the name that it gives itself as just that. Only the apps on the hosts that `AUTH_CONNECTED_APPS` names may ask, or any with `*`. This server reads the document over HTTPS, at a public address alone, which it checks once it has resolved the name; it follows no redirect, reads 5 KB at most, and gives up after 5 seconds. What tells a public address is [proved](../guides/prove-a-function.md).
- **A connection is a session of the person's.** The code is the first refresh token of its chain, which works for 60 seconds, for that app, with the secret that the app kept (PKCE, `S256` alone). So whatever ends the person's sessions ends it: a reset or a change of the password, signing out everywhere else, deleting the user, and a token that comes back after its use. People also list their connections, and disconnect one.
- **An app's access token opens the one part of the API that it asked for**, by its address: its `resource` ([RFC 8707](https://www.rfc-editor.org/rfc/rfc8707)), which the token names as its `aud`. REST and GraphQL take no token with an `aud`, nor does a release from before this one. A part of the API that takes them asks `Authenticate::for_resource`, which takes no other token.
- **It acts as the person.** Each use case asks what they may do, at each call, and the app has no permissions of its own.
- **`IdentityConnectedApps`, a new built-in policy, allows every user to connect apps to their own account, and to list and disconnect them.** It is apart from `IdentityUserSelfService`, so that an admin can take it away and leave people the rest.
- **It takes both a setting and a feature.** The setting, `AUTH_CONNECTED_APPS`, names the hosts, and needs `APP_PUBLIC_URL`, the address that clients reach this server at. The feature, `identity:ConnectedApps`, is off, like every feature, until an admin turns it on, for everyone or for some. Without the setting, behind a provider, and while the feature is on for nobody, the page and what leads to it answer 404.
- **Every step asks the feature.** The page, the document that leads to it and the look at the app's request come before anyone has signed in, so they ask a new question of the port, `is_on_for_anyone`. Letting an app in, each token that it gets and each call that it makes ask for the person.
- **Turning the feature off stops every app at once, and ends no connection.** An app's code or refresh token is refused and not used up, so that the app goes on once the feature is on again. The token endpoint answers `unsupported_grant_type`, since at `invalid_grant` apps throw their tokens away. People can list and disconnect their apps all the while. So this feature is not one to delete once it is on for everyone: it stays for as long as the page does.
- **Connecting and disconnecting are recorded** in `identity.changes`, by the connection's id, never by which app it was.

## Consequences

- **Whoever names a host trusts all that is published there.** Someone who can put a JSON file on `claude.ai` can ask people as `claude.ai`. So `*` suits a server whose people know what they are doing.
- **The page cannot stop a person from letting in what they should not.** It says who asks, where the person goes next, and, where that is a program on their own computer, that any program there can say it is that app.
- An app must check the `state` that it sent, or that the code is for the person who began: one that does not can be made to connect someone's account to somebody else's. That is the app's to do.
- The server itself must reach the apps' hosts, over HTTPS. It uses no proxy that the environment names, since that would resolve the name in its place, and could reach what this server must not.
- A proxy that passes on only `/api` and `/graphql` must pass on `/oauth/authorize` and `/.well-known/oauth-authorization-server` too.
- The token endpoint does not limit an app's grants by address, as it does service accounts': a code or a refresh token cannot be guessed, and one app calls for many people from a few addresses. `APP_RATE_LIMIT_PER_ADDRESS`, where it is set, counts them all the same.
- An app that refreshes twice at once, or loses the answer to a refresh, loses its connection, as any client loses its session. Its person connects it again.
- Each call with an app's token costs a query, on the writer, for the feature. A person's own token, and a service account's, still cost none. While the features module's database is down, every feature is off, so every app is refused, and goes on afterwards.
- A connection that the feature stops still ends by itself, when its last refresh token expires, 30 days after its last use by default.
- Another host still takes a restart. #446 is to have an admin name them while the server runs.
- Detaching the policy stops new connections, not those that are there. Taking a host out of the setting stops its apps' tokens as the server restarts, and people still see those apps, and disconnect them.
- **No part of the API takes an app's token yet**, so every app that asks is told so (`identity.invalid_target`), whatever the settings say. #422 is to add the first: until it does, there is nothing to turn the feature on for.
- Left out: signing in to other sites with an account here (OpenID Connect), scopes, apps that register themselves, and an email that says an app was connected.
- A project's own `IdentityPorts` and `IdentityStores` get `connected_apps` and `app_documents`, the ports `features` too, its `AccessClaims` `resource` and `app`, and its `FeatureFlags` `is_on_for_anyone`; the [changelog](../../CHANGELOG.md) lists the rest.
