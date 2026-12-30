# 0186. End the sessions and the links of a user whose address is corrected

- Status: accepted
- Date: 2026-12-30
- Amends [0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md): a correction of an address ends the person's sessions, and the links in emails that they were sent, which both stayed
- Amends [0026](0026-revoke-access-tokens.md) and [0093](0093-list-revoked-tokens-later-when-the-list-cannot.md): a correction ends sessions, and lists them as a password reset does

## Context

An operator gives somebody another address with `bento users correct <id> --email` ([ADR 0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md)): they mistyped theirs as they signed up, or no longer have the one that they used. So somebody else may read the old address. `identity` keeps sessions and links by the person's id, so a correction left both as they were. Whoever reads the old address could ask for a new password there just before, and set it with the link up to an hour later. And whoever was signed in stayed so.

The runbook therefore had the person ask for a new password at the new address, which ends both. Until they did, the account was open, and nothing told the operator when it no longer was ([KI-74](../product/known-issues.md#known-issues)).

Not taken:

- **Take the password away too.** Whoever read the old address may have set it, but most corrections mend a typing mistake, and they would keep the person out until an email reaches them. The command says when to have them set a new one.
- **Refuse every access token of the person for an hour**, as a deletion does. That stops the ones that they get as they sign in again.
- **Leave it to a job alone.** The command has to work while the job queue is down, and to say whether the sessions have ended.
- **Keep with each link the address that it went to.** `identity` would hold addresses, which it would have to encrypt, and the sessions would still go on.

## Decision

**With another address, every session of the person ends, and so does every link in an email that they were sent**, the ones that confirm an address included. What a connected app has is a session, so it ends too. The password, the roles, and whether the address is confirmed, stay. Another name ends nothing.

1. `users` saves the address, and records the correction.
2. Then it asks `identity`, through its port `UserSessions` and identity's contract `SessionsAndLinks`. `identity` deletes the links and ends the sessions in one transaction, under the user's lock, which a sign-in and a new password take too.
3. `identity` puts the sessions on the list of revoked access tokens. Where the list refuses, a job does it later ([ADR 0093](0093-list-revoked-tokens-later-when-the-list-cannot.md)).

**The address comes first, and a request that is under way looks at it again once it has stored what it makes**, since that may be too late for the second step to find:

- An email with a link goes to the address that the person has once the link is stored. The other way round, one could go to the old address after the links had been deleted.
- Whoever signs in, lets an app in or changes the password gets no session if the address is another one by then: it ends, and they are refused as with a wrong password.

**If the second or the third step fails, or there is no time left for them, the command fails**, and says that the sessions and the links may still work. The same correction, made once more, ends them.

## Consequences

- Once the command says so, nothing that went to the old address works any more. The person signs in again on each of their devices, and lets their apps in again.
- **A password that somebody set through the old address before the correction still works.** `identity` cannot tell who used a link. The person can: the password that they know no longer signs them in. So where that may be, they ask for a new one at the new address.
- **Without a cache server** (`CACHE_URL`), each process has its own list of revoked tokens ([KI-20](../product/known-issues.md#known-issues)), and the command is a process of its own. So an access token that somebody already has works until it expires, after 15 minutes by default, or until they try to renew it, which the server refuses.
- A change of password that is refused since the address was corrected meanwhile has changed the password all the same. The person signs in with the new one.
- Whoever is deleted while they sign in, let an app in or change their password gets no session either. They got one before, whose tokens were refused.
- A sign-in, a change of password and the letting in of an app each take one more query, by id, and a sign-up takes two.
- Behind an identity provider, sessions and links are the provider's, and the command says so. An operator corrects the address there too, and ends the sessions there.
- An email with a link that waits to be sent still goes to the old address, and its link no longer works.
- A user who is deleted while a link is made for them gets no email with it.
- For a project's own code: `UserSessions` and `OneTimeTokenRepository` have a new method each, `end_with_links` and `delete_all_and_end_sessions`.
