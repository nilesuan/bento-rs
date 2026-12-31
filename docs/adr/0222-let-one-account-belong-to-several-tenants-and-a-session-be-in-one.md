# 0222. Let one account belong to several tenants, and a session be in one

- Status: proposed
- Date: 2026-12-31
- Amends [0008](0008-identity-module.md): a session is in a tenant or in none, and its tokens say which
- Amends [0015](0015-identity-providers.md): behind an identity provider, a claim that a setting names says which tenant a caller is in
- Amends [0025](0025-service-accounts.md): a service account is a tenant's or the deployment's
- Amends [0026](0026-revoke-access-tokens.md): the list of what is revoked holds tenants too
- Related: [0220](0220-keep-each-tenants-rows-apart-in-one-database.md) and [0221](0221-give-each-tenant-policies-of-its-own-under-the-deployments.md)

## Context

A person may work for one customer of a deployment and advise another ([#88](https://github.com/nilesuan/bento-rs/issues/88)). Either they have an account in each tenant, with a password for each, or one account that belongs to several. An address has one account today, and everything that proves who somebody is hangs on that: links to an address, a password's limits, an identity provider's user.

## Decision

### Accounts and members

**A person has one account, by their address, which is the deployment's.** A new module, `tenants`, keeps the tenants, who belongs to each, and invitations. A tenant's admin sees its members, with their names and addresses, and takes them out. They never change an account, its password or its address, and cannot delete it, since it may belong to other tenants too. Nothing tells them where else somebody belongs.

**Whoever is taken out is out at once**: their sessions in that tenant end, access tokens included, as those of a signed-out session do. What they made there stays, and stays the tenant's. That they were there stays on record, by id, until their account is erased: it says where their data has to be erased.

### Sessions

**A session is in one tenant, or in none.** Its refresh token's row holds which, signed with the rest, and its access tokens name it in a claim, `tenant`. A session in none has no such claim, which is what every token looks like today.

- **Signing in may name a tenant.** Without a name, somebody who belongs to one tenant is in that one. Somebody who belongs to several is in none, and the answer lists theirs to choose from. A tenant that they do not belong to is refused like one that does not exist.
- **Going to another tenant gives new tokens**, and ends the session that asked, so that one session is never in two. Nobody signs in again for it.
- **A request never says which tenant it is for.** That comes from the token alone, as who is calling does.
- **A system admin may enter a tenant that they do not belong to**, by `tenants:EnterTenant`. The tenant's records say so, for its admin to see. They then hold nothing of the tenant's, and reach what the deployment's policies let them, if any names tenants' things ([ADR 0221](0221-give-each-tenant-policies-of-its-own-under-the-deployments.md)).
- **An app that a person let in** is in the tenant that they were in.
- **A service account** is made in a tenant, by its admin, or in the deployment. Its tokens name its own, and it has no other.

### Invitations

An invitation goes to an address and says the roles there. It works once, for 7 days, or up to 30 (`TENANTS_INVITATION_DAYS`), and only for an account with that address confirmed. Whoever has no account signs up first, with the same address. The answer to whoever invites is the same whether or not the address has an account. Invitations are limited, as everything that sends an email on request is, and the email goes through the outbox.

**A tenant is created with the address of its first admin**, who gets such an invitation, with the role `admin` in that tenant and nowhere else. System admins create tenants. A policy that allows `tenants:CreateTenant` lets others do so, for a product that organizations sign up to by themselves.

`bento create-tenant` does the same for an operator, also before there is any admin.

### Suspended and deleted

**A suspended tenant lets nobody in, and loses nothing.** Its tokens stop at once: the list of what is revoked holds the tenant, until every access token from before has expired. Signing in, refreshing and going there answer 403 `tenants.suspended`. Its jobs wait. Resuming undoes it.

**A deleted one is suspended, and erased after 30 days** (`TENANTS_ERASE_AFTER_DAYS`), as [ADR 0220](0220-keep-each-tenants-rows-apart-in-one-database.md#erasing) says. Until then a system admin can bring it back. Its people keep their accounts.

### Behind an identity provider

`AUTH_OIDC_TENANT_CLAIM` names the claim that says which tenant a caller is in, such as Auth0's `org_id` or Entra ID's `tid`. Each tenant holds what the provider calls it. The provider then decides who belongs, and there are no invitations. While tenants are on, a token without the claim, or with one that no tenant holds, is refused.

### Limits

Attempts at signing in are counted as today, by address and by account, across tenants. A guess in one tenant is a guess at the account.

## Not taken

- **An account for each tenant.** People have a password and a second factor for each, and an address has to be unique within a tenant and not in the deployment. A company's own provider can still decide who its people are ([#466](https://github.com/nilesuan/bento-rs/issues/466)).
- **The tenant in the path or in a header.** A client could then name any, and each route would have to compare it with the token.
- **The members and roles of a tenant in the token.** They would hold until it expires, 15 minutes after somebody was taken out.
- **A check at each request that the caller still belongs.** It takes a query more each time, for what the list of revoked tokens already tells.

## Consequences

- Without tenants, no token, answer or table looks different to a client. With them, signing in answers with the tenant and the list, in fields of their own.
- A person in several tenants signs in once, and chooses.
- An app that shows two tenants side by side needs two sessions.
- A tenant's admin cannot reset a password for somebody. That person uses the link that an email brings, or a system admin helps, on record.
- The list of who was in which tenant is personal data, which goes with the account. [Privacy](../product/privacy.md) lists it.
- **Suspending a tenant ends tokens, and stops no request that is under way.**
- Closing the gap between removal and the last request rests on the list in Redis, with the limits that [ADR 0026](0026-revoke-access-tokens.md) gives.
