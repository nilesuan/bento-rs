# 0033. Authorize before returning or changing anything, and let identity's own flows prove who is calling instead

- Status: accepted
- Date: 2026-12-06
- Amends [0009](0009-access-module.md)
- Amended by [0038](0038-limit-attempts.md): signing up, signing in, asking for a reset and the token endpoint take the actor, for its address, and they and resending a verification link limit how often they are tried, still without asking the authorizer. Refreshing, signing out, verifying an address and completing a reset still take no actor, and are not limited
- Amended by [0080](0080-check-that-use-cases-authorize.md): `cargo xtask architecture` checks that each use case that takes the actor asks its authorizer, or names its exception in an `// authorization: <reason>` comment; the implementations of the kernel's `Authorizer` and `FeatureFlags` ports are exceptions too
- Amended by [0131](0131-sign-out-of-every-other-session-with-the-refresh-token-of-the-one-to-keep.md): signing out of every other session takes no actor either: its refresh token proves whose sessions they are, and names the one to keep
- Amended by [0155](0155-let-users-change-their-own-password-by-a-default-policy.md): changing one's password while signed in takes the actor and asks the authorizer, besides the current password
- Amended by [0165](0165-let-people-connect-apps-on-a-page-of-this-server.md): letting an app into one's account takes an email address and a password, then asks the authorizer about the person they show; looking up which app asks takes the actor for its address alone, and the app's exchange of its code and of its refresh tokens takes none

## Context

[ADR 0009](0009-access-module.md) decided that every use case that reads or changes data takes `&Actor` first and "asks the authorizer before anything else", and AGENTS.md's rule 13 said the same. The review of #1 found two kinds of use case that do not, by design:

- **Use cases whose policies test the resource.** `GetOrder` and `CancelOrder` load the order first, because the built-in policies test its facts, such as its customer and status (`on_order`). They return or change nothing before the authorizer answers, and a caller who may not see the order gets the same 404 whether or not it exists. The rule, and the module the guides say to copy, disagreed.
- **Identity's own flows.** Sign-up, sign-in, refreshing and ending a session, verifying an address, and asking for and finishing a password reset take no actor and ask no authorizer. Each proves who the caller is from what it sends: a password, a refresh token, a link's single-use token. Before they run, the caller is anonymous, or holds a token these flows replace. Resending a verification link acts on the caller's own address, so it takes the actor and needs a person (`actor.require_user()`), with no policy. The token endpoint for service accounts proves a client secret the same way.

So do the use cases that no request reaches: those behind a module's contract, which only a bridge calls with what another module's use case already authorized (the users directory, the notifications outbox), and those the system runs (delivering email, running jobs, installing built-ins, authenticating a token).

The options for identity's flows were:

1. give identity actions (`identity:SignIn`) and a built-in policy on `anonymous` and `authenticated` that allows them, so that admins could restrict them, such as by address;
2. write the exception into the rule.

The first lets a policy lock everyone out of signing in, admins included, and it limits the wrong thing: guessing passwords is stopped by limiting requests per address, in front of the service, which the template leaves to each project ([KI-02](../product/known-issues.md)). A `Deny` with `NotIpAddress` on these actions would still let anyone try passwords from an allowed network.

## Decision

- **A use case asks before it returns or changes anything.** Only a feature check ([rule 15](../../AGENTS.md#rules)) may come first, and loading the resource when its policies test its facts; nothing else is done with what was loaded until the authorizer answers. `authorize_or_hide` keeps a missing resource and a hidden one alike.
- **Identity's flows that prove who the caller is take no actor**: sign-up, sign-in, refresh, sign-out, verifying an address, the password reset, and the token endpoint. Policies do not govern them. The template does not limit how often they are called: each project must, at a proxy or gateway in front of the service, before it is exposed ([KI-02](../product/known-issues.md)).
- **Resending a verification link takes the actor, and needs a person** (`actor.require_user()`), but asks no authorizer: it acts only on the caller's own address.
- **Use cases that no request reaches take no actor either**: those behind a module's contract, called by a bridge for a use case that authorized, and those the system runs.
- Everything else follows ADR 0009.

## Consequences

- The rule now matches the code that the guides tell people to copy, and a reviewer can tell an exception from a forgotten check: the exception is a flow that proves identity, a contract, or the system.
- Admins cannot restrict signing in by policy, for example to an office network. A project that needs that does it at the proxy, or adds identity actions under a new ADR.
- A new public flow in another module is not an exception: it asks, with a policy on `anonymous`, `authenticated` and `service`, as `features:ListEnabledFeatures` does.
