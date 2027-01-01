# 0005. PostgreSQL with sqlx, one schema per module

- Status: accepted
- Date: 2026-12-04
- Extended by [0012](0012-module-resources.md): a module may have a database of its own, and reads may go to a replica
- Amended by [0027](0027-merged-means-on-the-default-branch.md): a migration is append-only once it is on the default branch
- Amended by [0028](0028-uuid-primary-keys.md): every table's primary key is made of UUIDs
- Amended by [0055](0055-a-build-script-watches-the-migrations.md): each module with migrations has a build script that watches them, and the architecture check asks for it
- Amended by [0088](0088-keep-what-a-migration-creates-in-its-modules-schema.md): what a migration creates besides tables, such as a function, a type or a view, is in the module's schema too, no body that it writes names another module's schema, and `cargo xtask migrations` checks both
- Amended by [0220](0220-keep-each-tenants-rows-apart.md): each table says whose rows it holds, and once tenants are on, Postgres hides a tenant's from everybody else

## Context

Modules must own their data ([0001](0001-modular-monolith.md)). Running one database server per module is heavy for a monolith. One shared namespace invites cross-module joins, and puts every module's migrations into one history table where versions collide. We also want builds and most tests to need no database.

## Decision

- **PostgreSQL** with **sqlx 0.9**.
- **One Postgres schema per module.** All of a module's tables live in its schema. Its migration history lives there too (`<module>._sqlx_migrations`), configured in `infrastructure/sqlx.toml` (sqlx 0.9's `create-schemas` and `table-name`).
- No cross-module joins or foreign keys. Modules refer to each other's data by id only.
- Migrations are SQL files in `infrastructure/migrations/`, named `<UTC timestamp>_<description>.sql`, embedded with `sqlx::migrate!` and run in `server::migrators()` order, at startup or with `bento migrate`. They are append-only.
- **Runtime-checked queries** (`sqlx::query_as` with `FromRow`), not the compile-time `query!` macros, so building needs neither a database nor prepared query metadata. The Postgres adapter tests (`#[sqlx::test]`, run in CI) cover the SQL instead.
- The architecture check verifies migration names and each module's `sqlx.toml`.

## Consequences

- A module's data can be moved to its own database later by moving one schema.
- Migration versions never collide across modules, and each module's history can be read on its own.
- SQL errors surface in tests rather than at compile time. Keep the Postgres tests next to the adapters.
- Each module repeats a little configuration (`sqlx.toml`, `build.rs`).
