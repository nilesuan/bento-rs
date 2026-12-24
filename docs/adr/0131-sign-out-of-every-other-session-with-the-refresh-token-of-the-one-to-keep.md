# 0131. Sign out of every other session with the refresh token of the one to keep

- Status: accepted
- Date: 2026-12-24
- Amends [0026](0026-revoke-access-tokens.md), [0033](0033-who-authorizes.md), [0038](0038-limit-attempts.md) and [0093](0093-list-revoked-tokens-later-when-the-list-cannot.md)

## Context

A session left open on a shared or lost device lasts until it goes unused for `AUTH_REFRESH_TOKEN_TTL_SECS`, 30 days by default. Signing out ends one session: the one whose refresh token the client sends. So its user could end it from another device only with a password reset, which emails a link, changes the password and signs out the device in hand too (#238).

What names the session to keep:

- **The actor cannot.** `kernel::Actor` holds a principal and an address. A session is identity's own idea, which no other module needs.
- **The access token could**, by its `sid`. But a handler sees only the actor that the token made, and the token goes with every request.
- **The refresh token does**, and proves whose sessions they are. Refreshing and signing out take it already.

Whether to ask for the password too, as Laravel Rust does (#238): whoever holds a copy of a refresh token could then not end the user's other sessions. But they can do everything else that the user can, until a reset, and all that this adds is that the user must sign in again. Asking would hash the password on each call, and so need limits on attempts of its own ([ADR 0038](0038-limit-attempts.md)), which a thief could use up to keep the user from it.

## Decision

- **`SignOutOtherSessions` takes a refresh token and ends every other session of its user**: `POST /api/v1/auth/sign-out-others` (204), and `signOutOtherSessions(refreshToken: String!): Boolean!`. It asks for no password. Like refreshing and signing out, it takes no actor, asks no authorizer and is not limited: the token proves who is calling and cannot be guessed, and nothing is hashed or emailed.
- **An HTTP request makes the call once, over GraphQL too.** Its field is guarded by `web::Costly`, as those that hash a password or send an email are: a call may list many sessions, and a GraphQL request could otherwise ask for it 50 times, ten at once.
- **The token must be one that could refresh its session.** Signing out takes any token of a session, since it can end only that session. Here a token ends other sessions, so one that is unknown, expired or used, or whose session or account is gone, is refused with `identity.invalid_refresh_token`, and ends none of them. A used one ends its own session, as at a refresh, since someone has a copy of it.
- **The token is not spent.** A client that got no answer sends it again. Spending it would have the call return new tokens, and a client that lost that answer would lose the session it meant to keep.
- **The store checks that the session to keep goes on, under the user's lock.** `RefreshTokenRepository::revoke_others(user_id, keep, at, issued_since)` answers `None`, having changed nothing, unless `keep` is a session of that user that has not ended. Without that, two devices that signed each other out at once would both end, and a device just signed out could still end the one that did it.
- **It returns the sessions that it ended apart from those that had ended before** (`OtherSessions`). Both are listed as revoked, so that a call made again lists what an earlier one could not, as at a password reset. When the list cannot be written, or not in time, both get jobs ([ADR 0093](0093-list-revoked-tokens-later-when-the-list-cannot.md)). But one token can make this call any number of times, where a reset's link works once, so a job for sessions that had ended before is unique by them ([ADR 0086](0086-let-a-job-be-unique-by-a-key.md)): while one waits or runs, a call made again queues no other for the same sessions. They get one although the call that ended them listed them or queued its own, since that call may have been dropped before it did. On a slow list, calls made after it would each list the same first sessions until their time ran out, and never the rest.
- **`revoke_others` replaces `revoke_all`**, which nothing called any more: since #293, a reset ends the user's sessions in the transaction that saves the password.

## Consequences

- A user ends the sessions they left open elsewhere with one request, and stays signed in where they are. The others' access tokens stop at once wherever a sign-out's do ([ADR 0026](0026-revoke-access-tokens.md)).
- **A stolen refresh token can end the user's other sessions**, where it could end only its own. The user signs in again, and a password reset ends the thief's.
- A client sends its newest refresh token, and not while a refresh is under way: a token that the refresh used up ends the session that the client meant to keep, as it does at a refresh.
- A sign-in that is under way may start a session just after the others end. That one goes on.
- While the list of revoked tokens cannot be written, the call ends the other sessions, so that none can refresh, then answers 500, and a job stops their access tokens later. Made again once the list answers, it lists them at once.
- Each call lists every other session of the user that issued a token in the last hour and a minute, ended before or not: one command each, one after another, until 5 seconds have passed ([ADR 0093](0093-list-revoked-tokens-later-when-the-list-cannot.md)). So a user with many sessions can make a request cost many commands, one at a time. `APP_RATE_LIMIT_*` limits how many requests they may make ([ADR 0084](0084-limit-requests-to-every-route.md)).
- On a list so slow that those 5 seconds are not enough, the call answers 500 each time that it is made, even once a job has listed the rest, until the list is faster or those sessions have issued no token for an hour and a minute.
- While the list cannot be written, calls made again leave one job for each 100 sessions that had ended before, beside those of the calls that ended them. Once the set of those sessions changes, as when one more ends, the next call queues jobs for the new set.
- Nobody is told: the user gets no email, and nothing records the call. A user still cannot see their sessions, or end one that they choose: a refresh token does not say which device holds it.
- Behind an identity provider the sessions are the provider's, and the call answers 404 `identity.provider_managed`.
- A project with its own `RefreshTokenRepository` replaces `revoke_all` with `revoke_others`.
