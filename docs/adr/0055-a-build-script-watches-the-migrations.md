# 0055. Give each module with migrations a build script that watches them

- Status: accepted
- Date: 2026-12-09
- Amends [0005](0005-postgres-schema-per-module.md)

## Context

[ADR 0005](0005-postgres-schema-per-module.md) embeds each module's migrations in the binary with `sqlx::migrate!`, and lists among its consequences that each module repeats `sqlx.toml` and `build.rs`. It never said what the build script is for, and the architecture check it describes verifies migration names and `sqlx.toml` only.

The build script is what makes Cargo see a new migration. `sqlx::migrate!` reads the migrations directory as it expands, and `sqlx.toml` for the table that keeps the history and the schemas to create. It has the compiler watch each migration that exists, through `include_str!`, but not the directory. sqlx 0.9.1's documentation of the macro says: "The only solution on stable Rust right now is to create a Cargo build script in your project and have it print `cargo:rerun-if-changed=migrations`". Nothing watches `sqlx.toml`, which sqlx reads with `std::fs::read_to_string`. So without a build script, a build after a migration is added, or after `sqlx.toml` alone changes, finds the crate fresh, and the binary and the Postgres tests run with what the last build embedded.

The jobs module had no build script, and the features module had none until #4. The other modules had the same six lines, copied from one another, which nothing asked for, so a module written without them went unnoticed. On `main` at `b50df3f`, with an empty migration added to jobs, `cargo build -v -p jobs-infrastructure` reported the crate `Fresh`, and the compiled crate embedded three of the four migrations (#107).

CI and the image were not affected: they compile the workspace's own crates afresh each time, since CI's cache leaves them out and the Dockerfile touches every file before it builds. Incremental builds, by people and agents, were.

The alternatives were:
- copying the script to jobs alone, which would leave the next module written without one to go unnoticed again;
- having the macro watch the directory, which sqlx does only under an unstable `cfg` that needs nightly Rust.

## Decision

- **Each module whose infrastructure crate has `migrations/` has a build script, `infrastructure/build.rs`, that prints `cargo::rerun-if-changed=migrations` and `cargo::rerun-if-changed=sqlx.toml`.** Cargo's older form of each, `cargo:` with one colon, counts too. [`modules/users/infrastructure/build.rs`](../../modules/users/infrastructure/build.rs) is the one to copy.
- **The architecture check asks for it.** `check_migrations`, in [`xtask/src/architecture.rs`](../../xtask/src/architecture.rs), refuses a module with migrations whose build script is missing or does not print both lines, and says what to copy. It reads the script as Rust's tokens, so a line commented out does not count, and it counts a line only when a `println!` prints it, written out whole in its string.

## Consequences

- A build compiles a module's infrastructure crate again when a migration is added or `sqlx.toml` changes, in every module.
- A module with migrations and no build script fails `cargo test` and `cargo xtask architecture`. A module copied from `modules/orders`, as [the guide](../guides/add-a-module.md) has it, brings the script along.
- A script that prints the lines another way, such as through a helper or with a format argument, is refused, though Cargo would read them. The script to copy is six lines, so the check asks for its form rather than run it.
- Once a build script prints `rerun-if-changed`, Cargo runs it again only for the paths it names. A module that needs its script for more, such as generating code, names those paths besides these two.
