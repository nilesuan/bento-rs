# 0128. Set a rollout from the command line, as the system, and never from configuration

- Status: accepted
- Date: 2026-12-23
- Amends [0013](0013-feature-flags.md)

## Context

[ADR 0013](0013-feature-flags.md) has admins set rollouts through the API, and turned down a setting for each feature. So a script, a deploy step or an operator needs an access token, and an instance that serves. Behind an identity provider, where this server has no service accounts, the token is a person's. Nobody can turn a feature off while the API is down, nor, once their token has expired, while the provider is. The maintainer asked on 2026-12-08 whether environment variables could turn a feature on (#93).

Alternatives:

- **Rollouts from configuration, or from a file, that win over the store.** Each change waits until every instance has restarted, and two instances disagree meanwhile. The list of features and `enabledFeatures` show a rollout that does not apply, nothing records who changed it ([ADR 0049](0049-record-every-admin-action.md)), and a deleted user's id stays in the settings ([ADR 0042](0042-erase-a-user-in-every-module.md)). Where configuration wins while the store cannot be read, a feature is on in doubt.
- **A switch in configuration that only turns a feature off.** Nothing in configuration turns one on, but the rest of those costs stay. With the database down, every feature is off already.
- **A file of rollouts, applied at each deploy.** It undoes what an admin set since the last one: a feature that was turned off because it went wrong comes back with the next deploy.
- **A flag service, behind the `FeatureFlags` port.** The features module's lists, records and erasure would still read its own store. That is a decision of its own, for a project that uses one.

## Decision

- **`bento set-rollout <feature> '<rollout>'`** sets one feature's rollout through `UpdateFeature`, the use case that the API calls, and prints the feature as the API answers it. The store stays the only place that says who a feature is on for, so every instance follows from the next request, and the command refuses and records what the API would.
- **The rollout is the API's own body**: `'{"percent": 10}'`, or `'{}'` for off. Options of its own would be a second form to keep in step with it. It names users by id, never by address, which does not say whose account it is ([ADR 0100](0100-give-a-role-by-the-users-id-never-by-an-address.md)). The error of a rollout that is not one says where it goes wrong, and does not repeat what was typed, which may be an address. It may carry `expectedVersion`, with the `version` that an earlier call printed, to undo no change made since ([ADR 0083](0083-refuse-a-rollout-change-made-from-a-stale-read.md)).
- **It counts as an admin turning a feature on** (rule 15), as `grant-role` counts as one giving a role. Whoever runs it holds the database's credentials, and could write the rollout without it. It acts as the system, so the record names the system.
- **It needs the databases alone**, so it runs while the identity provider or RabbitMQ is down ([ADR 0053](0053-reach-only-the-services-a-command-uses.md)). Like any command, it first checks that each database and replica in the settings answers, though it uses only the features and the access module's. Setting the rollout may take as long as a request may, and then fails with the API's `request.timeout`; starting has no such limit, as for every command. It never migrates, whatever `DATABASE_RUN_MIGRATIONS` says: whoever turns a feature off wants nothing else to change, and a deploy step that calls it starts no second migration beside `bento migrate`.
- **No setting turns a feature on or off.**

## Consequences

- A deployment turns a feature on with a step of its own once the new release serves, one call for each feature that it means to change.
- The record does not say who ran the command. A script that reaches the API, where this server keeps the accounts, can use a service account with `FeaturesFullAccess` instead: the record then has its id, and the script holds no database credentials.
- As over the API, each call replaces the whole rollout: `'{"percent": 20}'` drops the users that the last one named.
- The command prints the ids of the users that the rollout names, and a platform may keep that as a log.
