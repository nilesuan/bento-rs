# 0043. Use only the addresses a provider says it has confirmed, unless the operator vouches for every address it sends

- Status: accepted
- Date: 2026-12-06
- Amends [0015](0015-identity-providers.md)

## Context

Behind an identity provider (`AUTH_PROVIDER=oidc`), a user's first call makes their user here from their token's email address ([ADR 0015](0015-identity-providers.md)). ADR 0015 refused an address whose `email_verified` claim is `false`, and trusted one whose token says nothing about it, since some providers leave the claim out.

A provider that leaves the claim out does not always confirm addresses. Microsoft Entra ID, for one, sends no `email_verified`, and documents its `email` claim as unverified by default. Where someone can put an address that is not theirs in their token, they get a user with it: the owner of the address is refused later with `users.email_taken`, and `bento grant-role <email>`, which finds users by address, can give a role to the wrong person ([KI-13](../product/known-issues.md)). The server cannot tell, from a token that says nothing, which kind of provider it is talking to. Only the operator can.

Alternatives:

- **Keep trusting a token that says nothing.** Safe only with providers that confirm every address, and the server cannot check that.
- **Refuse a token that says nothing, with no way round it.** Safe, but it shuts out a provider whose addresses are all confirmed, and that never sends the claim.
- **Refuse it by default, and let the operator vouch for the provider.** Safe by default; the operator, who knows the provider, takes the decision, in configuration, where it can be reviewed.

## Decision

- **A new user's address must be confirmed.** A token whose email verified claim (`AUTH_OIDC_EMAIL_VERIFIED_CLAIM`, `email_verified` by default) is missing counts as unconfirmed, and is refused as `false` is: `identity.email_unverified` (403). The server logs a WARN that names the issuer and the two settings, since the caller cannot fix it.
- **`AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true`** says the provider confirms every address it puts in a token: a token without the claim then counts as confirmed. It is `false` by default. A token that says `false` is refused either way, and so is a claim that cannot be read as `true` or `false`. A claim that is `null` counts as no claim, since OpenID Connect has a provider leave out a claim it does not return rather than send it as `null` (Core 1.0, 5.3.2).
- **The rule is the use case's.** `ProviderSignIn` in identity's application layer decides, from `ProviderSettings`, which `server` builds from the configuration. The adapter, `OidcTokens`, still reports what the token says, and `None` when it says nothing.
- **The guide says, for each provider, what its own documentation says** about the claim, and which setting follows. It never claims more.

## Consequences

- A deployment whose provider leaves the claim out refuses its new users until the operator adds the claim at the provider (a custom claim or a mapper), points `AUTH_OIDC_EMAIL_VERIFIED_CLAIM` at a claim the provider does send, or sets `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true`. Users already linked to an identity are not affected: the check runs only when a user is made.
- Setting `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true` for a provider that does not confirm addresses brings back the exposure that KI-13 describes. The guide says where it is safe.
- The setting is one more thing to review in a deployment's configuration, next to the claims it names.
