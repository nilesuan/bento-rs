# 0100. Give a role by the user's id, never by an address

- Status: accepted
- Date: 2026-12-23
- Amends [0009](0009-access-module.md)
- Amended by [0127](0127-refuse-invisible-characters-in-email-addresses.md): sign-up no longer accepts characters that are invisible; one that an earlier release stored is still printed by its number
- Amended by [0183](0183-list-who-may-be-an-admin-in-the-settings.md): where `ACCESS_ADMINS` lists who may be an admin, `bento grant-role` refuses anybody else a role with an admin's power

## Context

[ADR 0009](0009-access-module.md) makes the first admin from the command line: `bento grant-role <email> admin` found the user with the address, and gave them the role.

An address does not say whose account it is. With built-in accounts, the default, anyone can sign up with any address and use the account at once: sign-up emails a link that confirms the address, and nothing waits for it. So whoever signed up first with an address that an operator then promoted got the role, `admin` included ([GHSA-95h5-w62p-6qjw]). So did whoever called first with it, behind an identity provider whose tokens do not prove that an address is the caller's. The runbook asked the person to show first that the account was theirs ([RB-02](../product/runbook.md#rb-02-give-the-first-admin-a-role)), but the command checked nothing, and the other documents that gave it did not say so.

The operator knows a person, and the command needs an account. Only the person can say which account is theirs, from a session of their own.

Alternatives:

- **Refuse an address that is not confirmed.** A confirmed address does not say whose account it is either. The link that sign-up emails confirms the account it was made for: an owner who opens it confirms the account of whoever signed up with their address.
- **Print when the account was made and its address confirmed, and let the operator judge.** The operator has nothing to compare the times with. It would also need new contracts from `users` and `identity`.
- **Take the person's access token.** It proves whose account it is, but hands the operator a secret that acts as the person, and leaves it in a shell's history. Behind an identity provider the command would also need the provider's keys, while it must run when the provider is down ([ADR 0053](0053-reach-only-the-services-a-command-uses.md)).
- **Have the person accept the role from their session, with a one-time code.** It proves as much as an id that the person hands over, and costs a route, a table and an expiry, for something that a deployment does once or twice.

## Decision

- **The command takes the user's id: `bento grant-role <user-id> <role>`.** The person reads it with their own token, from `GET /api/v1/users/me`, and gives it to the operator in person, or over a channel where the operator knows that it is them. The API's routes that give a role take an id already.
- **It refuses an address** as it reads its arguments, before it reads its configuration or reaches anything, with an error that says where the id comes from. It never looks the address up, so the error does not name the user who has it: that id would be passed on as the person's. Nor does an error quote an argument that is not an id or the name of a role, which a log may keep: it could be the person's access token, by mistake.
- **It prints the address of the user who got the role**, so that an id that is another user's shows. Sign-up accepts characters that are invisible, or that look like others, so each one that is not plain ASCII is printed by its number, as `\u{200b}`. The address proves nothing more: it is what the account says. The command asks for no confirmation before it gives the role, since it also runs where nobody can answer, such as a container without a terminal: RB-02 says how to take a role back.
- **Someone whose address was taken takes the account back first**, with the password reset that is emailed to the address. It ends every session of the account, and its access tokens on every instance that shares the list of revoked tokens ([ADR 0026](0026-revoke-access-tokens.md)). Then they sign in, and read the id. Behind an identity provider, which has the passwords, there is no reset here: someone whose own call works gets the role first, and frees the address as an admin, as the [guide](../guides/use-an-identity-provider.md#users-and-their-identities) says.

## Consequences

- A script that passes an address stops working, and says why. It passes the id instead.
- Making the first admin takes one more request, by the person.
- The command cannot tell where an id comes from. An operator who looks it up by address, in the database or in `GET /api/v1/users`, or takes it from someone they cannot identify, can still give the role to the wrong user. So can an admin who gives one through the API that way.
- The id shows that the person signs in to the account, not that nobody else does. Behind an identity provider, someone else does too where the person's identity was linked to an account that another one had made: the [guide](../guides/use-an-identity-provider.md#users-and-their-identities) says when to link one.
- Roles given by address before this need a check: the [runbook](../product/runbook.md#cybersecurity-procedure-selection) says how.
- [ADR 0043](0043-only-confirmed-provider-addresses.md) stands. It gave this command as one reason to refuse a provider's unconfirmed addresses. The other holds: someone who takes an address that is not theirs keeps its owner out, with `users.email_taken`.

[GHSA-95h5-w62p-6qjw]: https://github.com/nilesuan/bento-rs/security/advisories/GHSA-95h5-w62p-6qjw
