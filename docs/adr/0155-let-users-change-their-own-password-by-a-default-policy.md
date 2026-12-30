# 0155. Let signed-in users change their own password, by a default policy that an admin can take away

- Status: accepted
- Date: 2026-12-26
- Amends [0033](0033-who-authorizes.md) and [0038](0038-limit-attempts.md): a flow of the identity module that asks the authorizer, and is limited
- Amends [0026](0026-revoke-access-tokens.md) and [0093](0093-list-revoked-tokens-later-when-the-list-cannot.md): it ends sessions, and lists them as a password reset does
- Amends [0074](0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md): it begins a session, as of just before it checked the account
- Amends [0133](0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md) and [0137](0137-log-refused-attempts-once-every-5-seconds-for-each-flow.md): a wrong current password is logged as a refused sign-in is, and its flow's refused attempts as the other flows' are
- Amended by [0186](0186-end-the-sessions-and-links-of-a-user-whose-address-is-corrected.md): a change is made only while the session that asked for it goes on, and the use case is told which one that is

## Context

The maintainer asked for sane default policies, that let users change their own password, set up their own second factor and do whatever else is usual, and that whoever runs a project can override, a tenant's admins included.

Most of that is there. Each module ships policies for what users do with their own things, attached to `authenticated` ([ADR 0009](0009-access-module.md)). Set beside the API's routes on 2026-12-26, one thing that users expect to do for themselves was missing and could be built at once: changing their password. The only way was a reset, which emails a link, and is for someone who has forgotten it. A second factor, an email address that changes (#65) and tenants (#88) are not built, so there is nothing yet for a policy to allow.

**Whether a policy decides.** [ADR 0033](0033-who-authorizes.md) keeps policies out of the flows that prove who is calling. Here the caller has a token, so there is someone to ask about.

1. Ask nothing, as sending a new verification link does. Then nobody can take it away, such as from an account that several people share.
2. Ask, and ship a policy that allows it.

**Which policy.** `IdentitySelfService` is for service accounts, and attached to `service`. A start attaches a policy only as it creates it, or the role ([ADR 0122](0122-read-a-built-in-again-when-another-server-wrote-it-first.md)): so what users may do, added to that one, would reach nobody in a project that upgrades.

**What becomes of the user's sessions.** People change a password when someone else may know it, so whoever signed in with the old one must be out.

1. End every session but the one that asks. The use case cannot tell which that is: a `kernel::Actor` holds a principal and an address ([ADR 0131](0131-sign-out-of-every-other-session-with-the-refresh-token-of-the-one-to-keep.md)). The client could send its refresh token too, but then a copy of that token would stay good.
2. End them all, and have the user sign in again.
3. End them all, and answer with a new session.

## Decision

- **`ChangePassword` changes the password of the user who calls**: `POST /api/v1/auth/change-password`, and `changePassword`, guarded by `web::Costly`. It takes the current password and the new one, and names no user, since that is the actor. It asks for `identity:ChangePassword` on `urn:bento::users:user/<id>`.
- **`IdentityUserSelfService`, a new built-in policy, allows it to every user on themselves**, attached to `authenticated`. An admin overrides it as any other default: they detach it, attach it or a policy of their own to whom they choose, or attach a `Deny` ([guide](../guides/change-the-default-policies.md)). What else users come to manage about how they sign in, such as a second factor, goes into this policy, and so reaches whoever holds it by then.
- **It takes the current password**, since a token alone does not show that its user is the one who calls. A wrong one is a 422, `identity.wrong_password`. A 401 would say that the token is no good: a client would refresh it, and send the same password again.
- **The new password must not be the current one**: that is a 422, `identity.same_password`, and no attempt. Otherwise a password manager that fills both fields would have the user believe that whoever knows the password is out.
- **Attempts are limited**, before a password is checked, as at signing in: 50 from an address and 10 at a user in a window (`AUTH_LIMIT_PASSWORD_CHANGE_PER_ADDRESS`, `AUTH_LIMIT_PASSWORD_CHANGE_PER_USER`), counted apart from the sign-ins. A refusal logs a `WARN` with its reason, once every 5 seconds at most for each, and never whose it was.
- **Every session of the user ends, the caller's too, and the answer is a new one.** Their reset links go as well. So every copy of a token, and every link that is still about, stops working, and the user stays signed in where they are.
- **One transaction does it all**, `OneTimeTokenRepository::change_password`: the new hash, the links, the sessions, and the first refresh token of the new one. It writes only while the hash that the current password matched is still stored, under the user's lock. So of a change and a reset at once, the first to complete sets the password, and the other one writes nothing; and a change brings back no password that the user's erasure deleted. A sign-in may have hashed the same password again meanwhile: then the change writes once more, against that hash.
- **The access tokens of the sessions that ended are listed as a reset lists them.** Where the list cannot be written, or not in time, a job lists them later, and the call answers 500 though the password has changed.
- **A deleted user begins no session.** Their account goes at once, and their password only once a worker erases their data, so the use case looks for the account too, and refuses as it does a wrong password. It reads the time first, and issues the new tokens as of then, as signing in and refreshing do: the deletion's entry on the list of revoked tokens then outlasts them, however long the request runs ([ADR 0074](0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md)).
- **It has no feature flag** ([rule 15](../../AGENTS.md#rules)). It is meant for everyone from the start, and detaching the policy switches it off without a deploy.

## Consequences

- An upgrade gives it to every user at the first start, by attaching the new policy to `authenticated`, also in a project where an admin has detached the other defaults. Whoever wants it otherwise detaches it then.
- Where every limit on attempts was turned off, the two new ones are on until they are set to `0` too: the server counts attempts again, and does not start where its cache server refuses the script that counts them ([ADR 0096](0096-pause-the-cache-only-when-its-server-does-not-answer.md)).
- **Who holds a copy of an access token cannot change the password**, but gets guesses at it: 10 in a window, besides the 10 at signing in. They can also use up the user's, who then waits for the window to end, or resets the password.
- **Neither a `Deny` nor a detached policy stops a reset**, which asks no authorizer: whoever reads the user's email can still set a new password.
- A user's other devices sign in again. The one in hand must keep the new tokens, or it is signed out too.
- A client that gets no answer, or a 500, cannot tell whether the password changed. It tries the new one, by signing in. If that works, a session that nobody received stays until it expires, and nobody holds its tokens.
- A request that is dropped after its transaction and before it has listed the sessions, as when its client disconnects, leaves their access tokens working until they expire, as a reset's does ([ADR 0093](0093-list-revoked-tokens-later-when-the-list-cannot.md)).
- Nobody is told: the user gets no email, as after a reset, and it leaves no record, as what users do to their own data leaves none ([ADR 0054](0054-record-what-someone-does-to-another-users-data.md)).
- A service account has no password, and gets a 403 whatever its policies allow. Behind an identity provider, the call answers 404 `identity.provider_managed`, and the policy allows nothing that exists.
- A project with its own `OneTimeTokenRepository` adds `change_password`, and one that builds `AttemptLimits` by hand sets its `password_change`.
