//! `cargo xtask new-migration <module> <description>`: starts a module's
//! next migration, in a file named by the current time, with what
//! `cargo xtask migrations` asks each migration to start with.
//!
//! What the migration changes is for whoever fills it in
//! (`docs/guides/change-the-database-schema.md`): no SQL is guessed from its
//! description.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use time::UtcDateTime;

use crate::{
    architecture::{entries, file_name, is_migration_description},
    documents::linked,
    migrations,
};

/// How a migration starts. One that changes no existing table waits for no
/// lock, and the timeout costs it nothing.
const IN_A_TRANSACTION: &str = "\
-- Replace this comment with what the migration changes, and why. Write its
-- statements below, as docs/guides/change-the-database-schema.md says.
SET LOCAL lock_timeout = '5s';
";

/// How one starts that runs outside a transaction. It holds one statement,
/// so none comes before it. sqlx looks for the first line, to the byte.
const OUTSIDE_A_TRANSACTION: &str = "\
-- no-transaction
-- Replace this comment with what the migration changes, and why. Write its
-- one statement below, such as CREATE INDEX CONCURRENTLY, as
-- docs/guides/change-the-database-schema.md says.
";

/// Writes the start of a migration of `module`, and returns its path from
/// the workspace root. What it refuses, it refuses before it writes.
pub fn write(
    root: &Path,
    module: &str,
    description: &str,
    now: UtcDateTime,
    no_transaction: bool,
) -> Result<PathBuf, String> {
    let modules = migrations::modules(root)?;
    if !modules.iter().any(|known| known == module) {
        return Err(migrations::no_module(module, &modules));
    }
    let folder = Path::new("modules")
        .join(module)
        .join("infrastructure/migrations");
    if !root.join(&folder).is_dir() {
        return Err(format!(
            "the module `{module}` keeps no data: it has no {}. Its first migration also needs a \
             `sqlx.toml`, a `build.rs` and a place in the module's `Manifest`: follow \
             \"Own the data\" and \"Wire it into the server\" in docs/guides/add-a-module.md.",
            folder.display()
        ));
    }
    if !is_migration_description(description) {
        return Err(format!(
            "a migration's description holds only lower-case letters, digits and `_`, such as \
             `add_phone`, and this one is `{description}`"
        ));
    }
    let version = version(now);
    // sqlx keeps a module's history by version, whatever the description.
    let taken = entries(&root.join(&folder))?
        .iter()
        .map(|path| file_name(path))
        .find(|name| name.starts_with(&version));
    if let Some(taken) = taken {
        return Err(format!(
            "{} has the version of this second, and each of a module's migrations needs its own: \
             run the command again",
            folder.join(taken).display()
        ));
    }
    let path = folder.join(format!("{version}_{description}.sql"));
    let start = if no_transaction {
        OUTSIDE_A_TRANSACTION
    } else {
        IN_A_TRANSACTION
    };
    // Never over a file that another run has written since.
    fs::File::create_new(root.join(&path))
        .and_then(|mut file| file.write_all(linked(root, start).as_bytes()))
        .map_err(|err| format!("could not write {}: {err}", path.display()))?;
    Ok(path)
}

/// The version of a migration made at `now`, as `date -u +%Y%m%d%H%M%S`
/// writes it.
pub(crate) fn version(now: UtcDateTime) -> String {
    format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Fixture, architecture::is_migration_file_name};

    /// 2027-01-01T12:00:00Z.
    const NOON: i64 = 1_798_804_800;

    const MIGRATIONS: &str = "modules/users/infrastructure/migrations";

    fn at(timestamp: i64) -> UtcDateTime {
        UtcDateTime::from_unix_timestamp(timestamp).expect("a time")
    }

    /// `users`, which has a migration, and `audit`, which keeps no data.
    fn workspace() -> Fixture {
        let root = Fixture::new();
        root.write(
            &format!("{MIGRATIONS}/20261204000001_create_users.sql"),
            "CREATE TABLE users.users (id uuid PRIMARY KEY);\n",
        );
        root.write("modules/audit/infrastructure/src/lib.rs", "");
        root
    }

    fn read(root: &Fixture, path: &Path) -> String {
        fs::read_to_string(root.0.join(path)).expect("the migration")
    }

    /// The migrations that the workspace holds, as `cargo xtask migrations`
    /// lists them.
    fn held(root: &Fixture) -> Vec<String> {
        migrations::all(&root.0)
            .expect("the migrations")
            .iter()
            .map(|migration| file_name(&migration.path))
            .collect()
    }

    /// What `cargo xtask migrations` says of the migration at `path`.
    fn findings(root: &Fixture, path: &Path) -> Vec<migrations::Finding> {
        let modules = migrations::modules(&root.0).expect("the modules");
        migrations::lint("users", &modules, &read(root, path))
    }

    /// That `write` refuses `module` and `description`, and writes nothing.
    fn refused(module: &str, description: &str) -> String {
        let root = workspace();
        let message = write(&root.0, module, description, at(NOON), false).unwrap_err();
        assert_eq!(held(&root), ["20261204000001_create_users.sql"]);
        assert!(
            !root
                .0
                .join("modules/audit/infrastructure/migrations")
                .exists()
        );
        message
    }

    #[test]
    fn writes_a_migration_that_the_checks_accept() {
        let root = workspace();
        let path = write(&root.0, "users", "add_phone", at(NOON), false).expect("a migration");
        assert_eq!(
            path,
            Path::new(MIGRATIONS).join("20270101120000_add_phone.sql")
        );
        assert!(is_migration_file_name(&file_name(&path)));
        assert_eq!(findings(&root, &path), []);
        // Filled in, it may lock an existing table: the timeout comes first.
        let filled_in = read(&root, &path) + "ALTER TABLE users.users ADD COLUMN phone text;\n";
        root.write(&path.to_string_lossy(), &filled_in);
        assert_eq!(findings(&root, &path), []);
    }

    #[test]
    fn writes_one_that_runs_outside_a_transaction() {
        let root = workspace();
        let path = write(&root.0, "users", "index_names", at(NOON), true).expect("a migration");
        let text = read(&root, &path);
        assert_eq!(text.lines().next(), Some("-- no-transaction"));
        assert_eq!(findings(&root, &path), []);
        // Filled in, it holds that one statement.
        let filled_in = text + "CREATE INDEX CONCURRENTLY users_name_idx ON users.users (name);\n";
        root.write(&path.to_string_lossy(), &filled_in);
        assert_eq!(findings(&root, &path), []);
    }

    #[test]
    fn the_version_is_the_time_to_the_second_in_two_digits_each() {
        assert_eq!(version(at(NOON)), "20270101120000");
        // 2027-02-03T04:05:06Z.
        assert_eq!(version(at(1_801_627_506)), "20270203040506");
    }

    #[test]
    fn refuses_a_module_that_does_not_exist_and_lists_those_that_do() {
        let message = refused("invoices", "add_phone");
        assert!(message.contains("`invoices`"), "{message}");
        assert!(message.contains("audit, users"), "{message}");
        // A path to one is no name.
        refused("../modules/users", "add_phone");
        refused("", "add_phone");

        let none = Fixture::new();
        let message = write(&none.0, "invoices", "add_phone", at(NOON), false).unwrap_err();
        assert!(
            message.contains("`invoices`. There is none yet."),
            "{message}"
        );
    }

    /// A project that takes Bento as packages has no guide beside it.
    #[test]
    fn names_the_guide_where_it_can_be_read() {
        const GUIDE: &str = "docs/guides/change-the-database-schema.md";
        let root = workspace();
        for no_transaction in [false, true] {
            let version = NOON + i64::from(no_transaction);
            let path = write(&root.0, "users", "add_phone", at(version), no_transaction)
                .expect("a migration");
            let text = read(&root, &path);
            assert!(text.contains("https://") && text.contains(GUIDE), "{text}");
            assert_eq!(findings(&root, &path), [], "a comment stays one");
        }

        root.write(GUIDE, "# Ours\n");
        let path = write(&root.0, "users", "add_name", at(NOON + 2), false).expect("a migration");
        let text = read(&root, &path);
        assert!(text.contains(&format!(" {GUIDE}")), "{text}");
    }

    #[test]
    fn refuses_a_module_that_keeps_no_data_and_names_the_guide() {
        let message = refused("audit", "add_phone");
        assert!(message.contains("docs/guides/add-a-module.md"), "{message}");
    }

    #[test]
    fn refuses_a_description_that_the_architecture_check_would() {
        for description in [
            "",
            "Add_phone",
            "add-phone",
            "add phone",
            "add_phone.down",
            "../add_phone",
            "téléphone",
        ] {
            let message = refused("users", description);
            assert!(message.contains(&format!("`{description}`")), "{message}");
            assert!(
                message.contains("lower-case letters, digits and `_`, such as `add_phone`"),
                "{message}"
            );
        }
    }

    #[test]
    fn refuses_a_second_one_in_the_same_second_and_leaves_the_first() {
        let root = workspace();
        let first = write(&root.0, "users", "add_phone", at(NOON), false).expect("a migration");
        root.write(&first.to_string_lossy(), "-- filled in\n");
        for description in ["add_phone", "add_address"] {
            let message = write(&root.0, "users", description, at(NOON), true).unwrap_err();
            assert!(message.contains(&*first.to_string_lossy()), "{message}");
            assert_eq!(read(&root, &first), "-- filled in\n");
            assert_eq!(held(&root).len(), 2);
        }
        // A second later, the next version is free.
        write(&root.0, "users", "add_address", at(NOON + 1), false).expect("a migration");
        assert_eq!(held(&root).len(), 3);
    }
}
