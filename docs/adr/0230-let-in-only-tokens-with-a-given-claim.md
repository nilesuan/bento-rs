# 0230. Let in only tokens with a given claim, behind an identity provider

- Status: accepted
- Date: 2027-01-02
- Amends [0015](0015-identity-providers.md): where a setting names a claim and its value, a good token without them lets nobody in

## Context

Behind an identity provider, whoever gets a token for this API comes in, and their first call makes their account ([ADR 0015](0015-identity-providers.md)). On 2026-12-30, for #527, a token that said `"tenant": "customers"` got an account on a running server, and what every signed-in user may do.

That is too many people where the provider serves other apps too: a tool for a company's own people, whose customers sign in at the same provider. The audience says which app a token is for, not who may use that app. At Amazon Cognito, "[users in a shared user pool can sign in to any app client](https://docs.aws.amazon.com/cognito/latest/developerguide/application-client-based-multi-tenancy.html)", so an app client of its own keeps no customer out of the tool.

**Who keeps the others out.**

1. The provider: with a user pool, a tenant or a realm of their own for those who may come in, or by giving nobody else a token, as Entra ID does with [Assignment required](https://learn.microsoft.com/en-us/entra/identity-platform/howto-restrict-your-app-to-a-set-of-users). That needs nothing of Bento. But not every provider can refuse by itself, and people who move to another pool are new people there.
2. Bento, with the settings that it has: `AUTH_OIDC_AUDIENCE_CLAIM=tenant` and `AUTH_OIDC_AUDIENCE=employees`. It works, and then nothing checks which app a token is for. In a trial, an employee's token for another app of the provider got in as well.
3. Bento, by a claim that a setting names, beside the audience.
4. A policy that denies. Policies cannot see a token's claims (#90), and everyone would still get an account.

**What a refusal is.** An app answers a 401 with a new token. That one says the same, so the app would go on for ever.

## Decision

- **`AUTH_OIDC_REQUIRED_CLAIM=tenant=employees` names a claim and the value that lets people in**, split at its first `=`. It is one variable, so that neither half gets lost, as Kubernetes' [`--oidc-required-claim`](https://kubernetes.io/docs/reference/access-authn-authz/authentication/#configuring-the-api-server) is. Unset, the default, everyone with a good token comes in, as before.
- **The claim has to be the value, or a list that holds it, letter for letter.** A boolean counts as its word, `true` or `false`, since some providers send one and some the word. In a list, only strings count. A number, an object and `null` let nobody in. Spaces around the setting's two halves do not count, as in other settings. The comparison is a function of the domain with a proved contract ([required_claim.rs](../../modules/identity/domain/src/required_claim.rs), [ADR 0091](0091-prove-what-tests-cannot-cover-with-verus.md)): a token gets in if and only if one of the texts in its claim is the value.
- **It is asked at every call, once the token has passed every other check, and before its account is looked for** (`ProviderSignIn::user_id`, which every API goes through). So a token for another app is still a 401, a refusal asks the database nothing and makes no account, and an account from before opens nothing either.
- **The answer is 403 `identity.account_not_allowed`**, on every route but the health probes, as for a token without an address. It names neither the claim nor the value. It counts against the caller's address, where requests are limited.
- **A blank value, or half of one, stops the start**, and the error names the setting. For most settings, blank means not set. Here a value that somebody forgot would let everyone in. For the same reason a value that is not UTF-8 stops it, whichever setting it is: until now, such a setting counted as not set.
- **The log says at each start who may come in**, at `INFO`: everyone with a good token, or only those with the claim and the value, which it names. Bento cannot notice a variable whose name is misspelled, and this line shows it, unless `RUST_LOG` leaves `INFO` out.
- **A refusal logs a `WARN`**, with the claim and whether the token had none or had another value, never which: once every 5 seconds at most for each of the two, since whoever has an account at the provider decides how many come ([ADR 0133](0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md)). The `INFO` line that each other good token without an account gets is left out for these.
- **No feature flag.** A flag that cannot be read counts as off ([ADR 0171](0171-keep-the-flag-of-an-optional-part.md)), which here would let everyone in.
- **One claim, with one value.** A group at the provider already gathers whoever may come in.

## Consequences

- Nothing changes until a deployment names a claim.
- **The setting is only as good as the claim.** In a trial with Keycloak 26.8.4 on 2027-01-02, a customer wrote `employees` into an attribute of their own, which the realm let people edit and put into its tokens, and came in. Bento cannot tell such a claim from one that only an administrator sets. So the [guide](../guides/use-an-identity-provider.md#which-claim-to-name) says for each provider which one to name, and which not.
- Whoever is taken out of the group is refused with their next token. The one that they have still lets them in until it expires, as it does for all that a provider changes. A policy that denies everything stops them at once.
- Accounts that others made before stay until an admin deletes them.
- A claim inside another is not read, such as Firebase's `firebase.tenant`, or the roles that Keycloak puts in `realm_access`. The provider has to put it at the top of the token.
- This says who comes in at all. In which tenant a caller is comes from another claim, once tenants are on ([ADR 0222](0222-let-one-account-belong-to-several-tenants.md)). What they may do is for policies, which still see no claim.
