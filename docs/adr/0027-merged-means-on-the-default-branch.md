# 0027. A migration is merged once it is on the default branch: until then, a pull request may rewrite it

- Status: accepted
- Date: 2026-12-05
- Amends [0005](0005-postgres-schema-per-module.md)
- Amended by [0126](0126-a-modules-migrations-go-with-the-module.md): a module's migrations go with the whole module

## Context

Migrations are append-only ([ADR 0005](0005-postgres-schema-per-module.md), [rule 10](../../AGENTS.md#rules)). sqlx records a checksum of each migration it runs, and a server refuses to start when an applied migration has changed since. `cargo xtask migrations` enforces the rule, but the rule never said what "merged" meant, and the check gave two answers:
- run locally, it compares a branch with where it left `origin/main`;
- in CI, it compared a pull request with the branch it targets (`--base HEAD^1`).

For a pull request on `main` the two agree. For a stack of pull requests, each based on the one below it, they do not. CI counted every migration in the pull requests below as merged, though no release had run one. A stack could then correct a migration that one of its own pull requests added only with a second migration, and every project made from the template would copy both.

That happened when every primary key became a UUID ([ADR 0028](0028-uuid-primary-keys.md)). The access, identity and features migrations keyed tables by names and hashes, and all of them were in pull requests not yet on `main`.

## Decision

- **A migration is merged once it is on the default branch, `main`, which releases are built from.** From then on it never changes, and is never renamed or deleted.
- **Until then it may change**, in the pull request that adds it or in one stacked on that one. Any database that ran an earlier version, such as a developer's, must have that module's schema reset, since a server refuses a migration that changed after it ran.
- **CI compares each pull request with where it left the default branch**, as the check does locally: `cargo xtask migrations --base origin/<default branch>`, with the whole history fetched. A migration that a pull request lower in the stack adds counts as new, so the rules for new migrations apply to it. The check also reads the default branch as it is now: a migration that a lower pull request brought there after this one left it, squashed or rebased, so that the fork predates it, is merged. A copy that differs from it is refused as an edit, and the same copy is no change.
- **A stack whose pull requests rewrite each other's migrations is merged together.** Either merge from the top down, each into the one below it and the last into `main`, or merge them all at once. Once the lowest is on `main`, its migrations are merged, and the check refuses changes to them in the pull requests above it.

## Consequences

- A stack can correct a migration it added before anything runs it, without leaving a second one behind for every project.
- Releases must be built from the default branch. A release built from a pull request's branch may run a migration that later changes. A project that releases from another branch passes that branch as `--base`.
- Developers whose databases ran the earlier versions must reset those schemas. A pull request that rewrites a migration says so.
- The Migrations job fetches the repository's whole history, so it starts a little more slowly in a large repository.
