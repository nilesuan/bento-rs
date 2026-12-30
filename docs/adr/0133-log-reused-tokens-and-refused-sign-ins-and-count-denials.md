# 0133. Log a refresh token used twice and a refused sign-in, and count denials, never saying whose

- Status: accepted
- Date: 2026-12-24
- Amends [0017](0017-observability.md): a refresh token used twice, a refused sign-in and a denial are recorded
- Amends [0071](0071-ask-about-each-item-a-list-returns.md): `PolicyAuthorizer` decides a whole page with one read of the policies in `first_denied`, which `authorize_each` asks, no longer in an `authorize_each` of its own
- Amends [0080](0080-check-that-use-cases-authorize.md): so `PolicyAuthorizer` names its exception for `decide` and `first_denied`
- Amended by [0137](0137-log-refused-attempts-once-every-5-seconds-for-each-flow.md): of the events that its last consequence leaves as they were, `too many attempts: refused` is now logged once every 5 seconds at most for each flow
- Amended by [0155](0155-let-users-change-their-own-password-by-a-default-policy.md): a change of password that is refused for the current one logs a `WARN` as a refused sign-in does, with the flow `password_change`
- Amended by [0165](0165-let-people-connect-apps-on-a-page-of-this-server.md): a wrong password where a person lets an app in logs the `WARN` of a refused sign-in, with the flow `connect_app`, so the three events every 5 seconds are three for each flow that logs them; a refresh token of an app's that comes back logs a reused token's, with `app_refresh`, and its code one of its own, with `app_code`

## Context

Three things tell of someone who tries what they may not, and the server recorded none of them:

- **A refresh token used twice.** Each works once, so one that comes back was copied, and its session ends ([ADR 0008](0008-identity-module.md)). The caller got the same 401 as for an expired token, and nothing told the two apart.
- **A refused sign-in.** It was a 401 of its route. Over GraphQL, `api.graphql.operation.duration` counts it by its code, but an operation counts by one of its errors, so someone who guesses could hide a wrong password behind another field that fails.
- **A denial.** A 401 or a 403 counts by its route, not by the action that was denied. The 404 that hides what someone else owns counts as any other 404 does.

#61 asks for each to be recorded, without an address, an account's id, a token or where the caller is: whatever is logged or measured goes to every backend, where people read it who may not read the accounts.

All three have a caution in common: **whoever calls decides how often there is one.** If each wrote a line, a flood would fill the log, and hide what it says of anything else. Some refusals already have a limit of their own ([ADR 0038](0038-limit-attempts.md), [ADR 0084](0084-limit-requests-to-every-route.md)), but those can be off, and a caller with many addresses gets past them.

Alternatives for what is recorded:

1. **An event for each, with who and from where**, as an audit log keeps. It is what an investigation wants most. It also puts personal data in every backend, and lets any caller write as much of it as they like.
2. **A counter for each, and no event.** Nobody can flood it. But a counter leads to no request: whoever sees that a token was used twice could not find the one that brought it.
3. **An event where each one matters or can be kept rare, and a counter for the rest.**

Alternatives for where denials are counted:

1. **In `Authorizer::decide`**, around the one that answers. It also counts questions that refuse nothing, such as whether a caller who may not cancel an order may read it, asked only to choose between a 403 and a 404 ([what they may do](../architecture.md#what-they-may-do)).
2. **In each method that refuses, of a wrapper in `server`.** The wrapper would repeat what those methods do, which error to answer included, and a method added later would count nothing.
3. **In a method of the port that the ones that refuse call**, which does nothing unless an implementation says what.

## Decision

- **A refresh token used twice logs one `WARN` for its session**: `a refresh token was used twice, so its session must end: someone may have a copy of it`, with the `flow` that it came to, `refresh`, `sign_out` or `sign_out_others`, and the `reason`: it had been used before, or another request used it at the same moment.
  - A sign-out with a used token succeeds as before, and logs too: where a thief refreshes first, and the user then signs out, that token is the only sign.
  - `RefreshTokenRepository::revoke_session` now says whether its call ended the session, and only that call logs. So a session logs once, however many of its used tokens come back, at once or later, and a token whose session a sign-out ended first logs nothing.
  - While the store fails, each try logs: the session may have ended though the answer was lost, and no later call would say so. An `internal error` follows each, as for any 500.
  - It has no quiet period. Each costs its caller a session, which takes a sign-in or a sign-up to begin, and the limits on attempts hold those unless they are off. And a quiet period would let a thief hide one theft behind reuses of their own.
- **A refused sign-in logs a `WARN`, once every 5 seconds at most for each reason**, in each process: `a sign-in was refused; refusals for this reason in the next 5s are not logged`, with the `flow`, `sign_in`, and the `reason`: no account signs in with the email, the password is wrong, or it was replaced, or its account erased, while it was checked. The caller still gets one error for all three, and an unknown email still takes as long as a wrong password. The limits on requests keep as quiet ([ADR 0084](0084-limit-requests-to-every-route.md)).
- **A refused sign-in has no counter of its own.** `http.server.request.duration` counts them over REST and `api.graphql.operation.duration` over GraphQL, as before. The event shows one that hides behind another field's error.
- **Any new event that whoever calls can cause as often as they like is kept as rare**, and its message says so ([conventions](../conventions.md#logging)).
- **Each denial is counted, and logs nothing**: `access.denials`, by `access.action`, such as `orders:CancelOrder`, and `access.caller`, the kind of caller: `anonymous`, `user` or `service_account`.
  - Once, whatever the caller is told: a 401, a 403, or the 404 that hides what someone else owns. A page of a list that is refused counts once, for the first item denied.
  - What does not exist counts as what someone else owns does. A use case asks the policies the same about both, so that its caller cannot tell them apart, and the policies that let users have their own things allow neither. So a stale link counts too, and so does someone who guesses ids, who mostly meets what does not exist.
  - The kind of caller is there because an access token that expired makes its caller anonymous, so each client is denied now and then, until it refreshes. Without it, those would hide a user who tries one door after another.
  - Not counted: a question that only chooses the error; a request that nobody could decide, as while the policies cannot be read, which is a 500; a feature that is off; and what is refused without asking the policies, as `Actor::require_user` refuses a service account or an anonymous caller where a person is needed.
- **`Authorizer::record_denial(actor, request)`** is that method of the port. `authorize`, `authorize_each`, `authorize_or_hide` and `authorize_or_hide_unless_readable` call it once for the request that they refuse. It does nothing by default.
- **`server` counts, for every module.** It wraps `PolicyAuthorizer` in `CountedAuthorizer` and hands that to all of them, the access module included, whose own use cases ask it too. So `AccessUseCases::new` takes the authorizer, where it made one for itself.
- **`Authorizer::first_denied(actor, requests)`** is what an implementation gives to decide a whole page at once, in place of `authorize_each`, which now asks it, records and answers. Its default decides each request in turn.

#61 proposed the events and the counter. Logging a sign-out's used token, limiting the second event, and the kind of caller are this record's.

## Consequences

- A project can alert on a refresh token used twice, and find its request by the trace or the `request_id` that the event is logged in. It is no proof of theft: a client that refreshes twice at once, that signs out while it refreshes, or that lost the answer to a refresh and sends the old token again, causes one too.
- That there is no event does not prove that there was no theft. A thief who signs out ends the session first, and the user's token that comes back then logs nothing. Nor does a sign-out that read its token just before a refresh used it. Nor does a request that is dropped after its session has ended and before it logs, as when its client disconnects, and no later one logs in its place.
- However many sign-ins are refused, their events are at most three every 5 seconds from each process. One event says that there were some, never how many: the metrics say that.
- Its `reason` tells who reads the log whether an email has an account, if they know which sign-in it is of, such as one that they sent themselves. A caller who cannot read the log learns nothing new.
- `access.denials` has at most three series for each action in each process: 162 for the template's 54 actions, and far fewer in practice, since a series exists only once someone was denied.
- None of the three says who was refused, or from where. That takes the proxy's logs, matched by time or by `x-request-id`. Another event, which this decision did not add, may name the user of a token used twice: while the list of revoked access tokens cannot be written, `a revocation could not be listed…` has their id, and the same `request_id` ([ADR 0093](0093-list-revoked-tokens-later-when-the-list-cannot.md)). A project that must know keeps an audit log of its own, whose store it protects as it does the accounts.
- Behind an identity provider, this server signs nobody in and issues no refresh token: only the denials are left. The provider's own logs have the rest.
- An `Authorizer` that a project wrote with `decide` alone needs no change. One with an `authorize_each` of its own gives `first_denied` in its place: `kernel::denied`, which such a method returned, is no longer public, since each method that makes that error also has to record the denial.
- Not changed: older events that whoever calls can cause still log each time. Among them are `too many attempts: refused`, past a limit on attempts, which a flood can repeat (#380); `client credentials refused`, with the client id that was sent, within that limit; `the request failed`, for a request that runs out of time, as when its client sends the body slowly; and, of a request, that its good token has no account, that its provider does not say whether a new user's address is confirmed, and that its address header holds no address.
