# 0013. Release features behind flags that are off until an admin turns them on

- Status: accepted
- Date: 2026-12-04
- Amended by [0128](0128-set-a-rollout-from-the-command-line-never-from-configuration.md): `bento set-rollout` sets a rollout too, as the system
- Amended by [0165](0165-let-people-connect-apps-on-a-page-of-this-server.md): the port also says whether a feature is on for anyone, and `identity:ConnectedApps` is meant to stay
- Amended by [0171](0171-keep-the-flag-of-an-optional-part.md): the flag of an optional part stays, and its declaration says so, or that it is on for everyone or for no one; and work that waits in a queue asks again at its turn, with a question of the port that fails when it cannot tell
- Amended by [0221](0221-give-each-tenant-policies-of-its-own.md): rollouts are the deployment's, and no tenant's admin sees or changes them
- Amended by [0227](0227-take-webhooks-from-other-systems.md): a declaration can also keep a feature out of the list of what is on for a caller, as each webhook's does; and a webhook asks with that question too, since its sender can send again

## Context

Code is merged long before it is ready for everyone. Releasing it should not need a deploy, and withdrawing it should not need a revert. A feature should reach a few users first, then a share of them, then everyone, and be switched off at once when something goes wrong. The template had nothing for this. What was asked: rules and standards for feature flags, with every feature off by default.

Alternatives:

- **A setting per feature, from the environment.** Changing it takes a deploy or a restart, it applies to every user at once, and every instance must agree.
- **A flag service** (LaunchDarkly, Unleash, flagd, ConfigCat). Every project started from the template would depend on a vendor or on another server. The port keeps that door open: an adapter can implement `FeatureFlags` over their SDK, or over OpenFeature.
- **Policies.** A policy could allow `orders:Reorder` to a role, but "who may do this" and "is this released" are different questions. Mixing them makes every release a policy change, and a share of users does not fit a policy.
- **Flags checked in handlers or middleware.** REST and GraphQL could then disagree, and the command line and the worker would skip them. Use cases are where every caller meets.
- **A default per feature, in code.** A feature that is on by default reaches everyone on deploy, which is what flags exist to prevent. With one default, off, there is nothing to get wrong.
- **A percentage drawn per request.** A user would see the feature come and go. Hashing the user with the feature gives each user a stable answer, and each feature its own share of users.
- **Rollouts cached in each instance.** Faster, but a feature turned off would stay on until the cache expired, and off must be immediate.

## Decision

- **`kernel::Feature`**, a name and a description, and **`kernel::FeatureFlags`**, the port use cases ask: `is_on(actor, feature)`, and `require(actor, feature)`, which answers `feature.unavailable` (404) when the feature is off for the caller. Modules depend on this port, never on the features module. `kernel::testing::FakeFeatures` stands in for it in tests.
- **Modules declare their features** in `domain/src/features.rs` (`FEATURES`), named `<module>:<PascalCase>`. `server::feature_catalog()` collects them, and a duplicate or malformed name stops the server from starting.
- **A use case behind a feature asks first**, before it authorizes, so that a caller it is off for cannot learn anything through it. It still authorizes: flags are not permissions.
- **The features module** keeps one rollout per feature in `features.rollouts`: `everyone`; `percent`, from 0 to 100, which includes a user when the first 8 bytes of SHA-256(`<feature>/<user id>`), modulo 100, are below it; and `users`, at most 1000. Each rollout records when it was set and by whom. The module's `RolloutFlags` implements `FeatureFlags`.
- **Off is the default and the fallback**: for a feature that was never set, for one that no module declares, and for one whose rollout cannot be read, which is logged.
- **Each check reads the rollout from the writer**, so a change applies from the next request.
- **Admins set rollouts** with `PUT /api/v1/features/{name}` or `updateFeature` (`features:UpdateFeature`), and see them with `GET /api/v1/features` or `features` (`features:ListFeatures`). Any caller can ask which features are on for them, with `GET /api/v1/features/enabled` or `enabledFeatures` (`features:ListEnabledFeatures`). The built-in policies are `FeaturesSelfService` (attached to `authenticated` and `anonymous`), `FeaturesReadOnlyAccess` (`support`) and `FeaturesFullAccess` (no role).
- **The example** is `orders:Reorder`: `POST /api/v1/orders/{id}/reorder` and the `reorder` mutation exist only for the callers it is on for.

## Consequences

- Releasing, widening and withdrawing a feature are API calls, not deploys, and they apply at once on every instance.
- Each check costs one query on the writer, and a use case behind several features makes several.
- When the features database is down, every feature is off and REST requests to use cases gated by `require` get a 404 (GraphQL reports `NOT_FOUND`). By default, features shares the central database, so that outage also affects other modules that use it. `/health/ready` returns 503 when any database is down, including a separate features database configured with `FEATURES_DATABASE_URL`.
- Features are meant to be removed. Removing one is a code change that deletes its checks. Its row stays in `features.rollouts`, unused, and its name must never be declared again.
- Callers who are not signed in can only be given a feature through `everyone`: a percentage counts signed-in users.
- Flags are on or off. Targeting by more than the user (an organization, a region) and flags with values are left for later.
- The port follows the model of OpenFeature, the open standard for feature flags: a flag is evaluated for a caller, and a failure gives the default. An adapter can implement it over a flag service without changing a use case.
