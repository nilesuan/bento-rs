//! The binary, where it encrypts what must not be readable in its database
//! (ADR 0180). Each command that wires the modules needs the root key, and
//! stops where it is missing, or is not the one that locked the modules'
//! keys, naming the setting and no value; `migrate` and `migrations` need
//! none. A database that an earlier release used comes to encryption through
//! `APP_ENCRYPTION=both` and `keys rotate --all`, and goes back through `off`
//! and the same command, and each start with `both` or `off` says so once.
//! `keys relock` puts another root key in the place of the old one, which each
//! start says is needed for as long as it is, and `keys rotate` leaves a key
//! alone once a newer release has changed the module's tables (ADR 0181).

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::panic)]
#![cfg(unix)]

#[path = "support/database.rs"]
mod database;

use std::{
    path::Path,
    process::{Command, Output},
};

use database::Database;
use sqlx::{AssertSqlSafe, Connection as _, PgConnection};

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    const ROOT_KEY: &str = "encryption-root-key-0123456789abcdef";
    const ANOTHER: &str = "encryption-another-key-0123456789abcdef";

    /// `grant-role` for a user id that nobody has, and what it says of it
    /// once it has started, with every module wired.
    const GRANT_ROLE: [&str; 3] = [
        "grant-role",
        "01a23e7c-fcbf-77c7-b536-cd57d9f17e3f",
        "admin",
    ];
    const NO_USER: &str = "no user has the id 01a23e7c-fcbf-77c7-b536-cd57d9f17e3f";

    /// The binary, run in `dir` with only these variables and `env`, so that
    /// a `.env` above `dir` changes nothing that matters.
    fn run(args: &[&str], database: &Database, dir: &Path, env: &[(&str, &str)]) -> Output {
        let files = dir.join("files");
        Command::new(env!("CARGO_BIN_EXE_bento"))
            .env_clear()
            .current_dir(dir)
            .envs([
                ("DATABASE_URL", database.url.as_str()),
                ("AUTH_JWT_SECRET", "encryption-test-only-0123456789abcdef"),
                ("MAIL_TRANSPORT", "log"),
                ("FILES_STORAGE", "local"),
                ("FILES_LOCAL_DIR", files.to_str().expect("a UTF-8 path")),
                ("JOBS_QUEUE", "postgres"),
                ("LOG_FORMAT", "json"),
            ])
            .envs(env.iter().copied())
            .args(args)
            .output()
            .expect("the binary runs")
    }

    /// A migrated database of the test's own, and a directory to run in.
    fn migrated(test: &str) -> (Database, tempfile::TempDir) {
        let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let database = Database::create(test, &admin);
        let dir = tempfile::tempdir().expect("a directory");
        // Without the root key: it encrypts nothing.
        let migrate = run(&["migrate"], &database, dir.path(), &[]);
        assert!(migrate.status.success(), "{}", stderr(&migrate));
        (database, dir)
    }

    fn stderr(output: &Output) -> String {
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    /// Runs `statement`, or fails, and says how many rows it changed or
    /// found.
    fn execute(database: &Database, statement: &str) -> u64 {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(async {
                let mut connection = PgConnection::connect(&database.url).await?;
                let statement = AssertSqlSafe(statement);
                let done = sqlx::query(statement).execute(&mut connection).await?;
                connection.close().await?;
                Ok::<_, sqlx::Error>(done.rows_affected())
            })
            .unwrap_or_else(|err| panic!("{statement}: {err}"))
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn every_command_but_the_migrations_needs_the_root_key_that_locked_the_keys() {
        let (database, dir) = migrated("root_key");
        let started = |args: &[&str], env: &[(&str, &str)]| {
            let output = run(args, &database, dir.path(), env);
            let said = stderr(&output);
            assert_eq!(output.status.code(), Some(1), "{args:?}: {said}");
            for key in [ROOT_KEY, ANOTHER] {
                assert!(!said.contains(key), "{args:?}: {said}");
            }
            said
        };
        // `serve` and `work` would run on if they started.
        let every: [&[&str]; 3] = [&GRANT_ROLE, &["serve"], &["work"]];

        let listed = run(&["migrations"], &database, dir.path(), &[]);
        assert!(listed.status.success(), "{}", stderr(&listed));
        for args in every {
            let said = started(args, &[]);
            assert!(said.contains("variable APP_ENCRYPTION_KEY"), "{said}");
            assert!(said.contains("openssl rand -base64 48"), "{said}");
        }
        let said = started(&GRANT_ROLE, &[("APP_ENCRYPTION_KEY", ROOT_KEY)]);
        assert!(said.contains(NO_USER), "{said}");
        for args in every {
            let said = started(args, &[("APP_ENCRYPTION_KEY", ANOTHER)]);
            let why = "APP_ENCRYPTION_KEY is not the key that locked version 1 of the \
                       notifications module's key";
            assert!(said.contains(why), "{said}");
        }
        let replaced = [
            ("APP_ENCRYPTION_KEY", ANOTHER),
            ("APP_ENCRYPTION_PREVIOUS_KEYS", ROOT_KEY),
        ];
        let said = started(&GRANT_ROLE, &replaced);
        assert!(said.contains(NO_USER), "{said}");
    }

    /// The release before may still serve from it, and would for longer than
    /// it was meant to beside a changed database.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_command_without_a_root_key_that_will_do_migrates_nothing() {
        let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let database = Database::create("migrates_nothing", &admin);
        let dir = tempfile::tempdir().expect("a directory");

        for (key, why) in [
            (
                "",
                "missing required environment variable APP_ENCRYPTION_KEY",
            ),
            ("short", "APP_ENCRYPTION_KEY must be at least 32 bytes long"),
        ] {
            let refused = run(
                &GRANT_ROLE,
                &database,
                dir.path(),
                &[("APP_ENCRYPTION_KEY", key)],
            );

            let said = stderr(&refused);
            assert_eq!(refused.status.code(), Some(1), "{said}");
            assert!(said.contains(why), "{said}");
            let schemas = "SELECT 1 FROM pg_namespace WHERE nspname = 'notifications'";
            assert_eq!(execute(&database, schemas), 0, "{key:?}");
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_database_from_before_comes_to_encryption_through_both_and_goes_back() {
        let (database, dir) = migrated("from_before");
        execute(
            &database,
            "INSERT INTO notifications.notifications \
                 (id, channel, recipient, subject, body, status, attempts, created_at, \
                  next_attempt_at) \
             VALUES (gen_random_uuid(), 'email', 'ada@example.com', 'Hello', 'Hi', 'pending', 0, \
                     now(), now())",
        );
        let root_key = ("APP_ENCRYPTION_KEY", ROOT_KEY);
        // What a start with `env` says, and which of the settings it warns of.
        let started = |env: &[(&str, &str)], says: &str, warns: Option<&str>| {
            let output = run(&GRANT_ROLE, &database, dir.path(), env);
            let said = stderr(&output);
            assert_eq!(output.status.code(), Some(1), "{said}");
            assert!(said.contains(says), "{says}: {said}");
            let warnings: Vec<_> = said
                .lines()
                .filter(|line| line.contains(r#""level":"WARN""#))
                .filter(|line| line.contains("APP_ENCRYPTION is"))
                .collect();
            assert_eq!(warnings.len(), usize::from(warns.is_some()), "{said}");
            for (line, value) in warnings.iter().zip(warns) {
                assert!(
                    line.contains(&format!("APP_ENCRYPTION is `{value}`")),
                    "{line}"
                );
            }
        };
        let both = [root_key, ("APP_ENCRYPTION", "both")];
        let refused = "set it to `both`";

        // What `keys rotate --all` prints with `env`.
        let rotated = |env: &[(&str, &str)]| {
            let output = run(&["keys", "rotate", "--all"], &database, dir.path(), env);
            assert!(output.status.success(), "{}", stderr(&output));
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        let waits_as = |body: &'static str| {
            let sql = format!("SELECT 1 FROM notifications.notifications WHERE {body}");
            assert_eq!(execute(&database, &sql), 1, "{body}");
        };

        started(&[root_key], refused, None);
        started(&both, NO_USER, Some("both"));
        // As long as one is left that was written before.
        started(&[root_key], refused, None);
        let said = rotated(&both);
        assert!(
            said.contains("notifications: rows encrypted or signed anew: 1\n"),
            "{said}"
        );
        waits_as("body = 'Hi' AND key_version = 2 AND encrypted_body IS NOT NULL");
        started(&[root_key], NO_USER, None);
        let said = rotated(&[root_key]);
        assert!(
            said.contains("notifications: rows encrypted or signed anew: 1\n"),
            "{said}"
        );
        waits_as("body = '' AND key_version = 3 AND encrypted_body IS NOT NULL");

        started(&both, NO_USER, Some("both"));
        let off = [("APP_ENCRYPTION", "off")];
        let off_with_the_key = [root_key, off[0]];
        started(&off_with_the_key, NO_USER, Some("off"));
        let needs_it = "APP_ENCRYPTION_KEY is not set, and version 3 of the notifications \
                        module's key";
        started(&off, needs_it, Some("off"));
        let said = rotated(&off_with_the_key);
        assert!(
            said.contains("notifications: rows made readable, or without a signature now: 1\n"),
            "{said}"
        );
        waits_as("body = 'Hi' AND key_version = 0 AND encrypted_body IS NULL");
        started(&off, NO_USER, Some("off"));
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn another_root_key_takes_the_place_of_the_old_one() {
        let (database, dir) = migrated("another_root_key");
        let old = [("APP_ENCRYPTION_KEY", ROOT_KEY)];
        let both = [
            ("APP_ENCRYPTION_KEY", ANOTHER),
            ("APP_ENCRYPTION_PREVIOUS_KEYS", ROOT_KEY),
        ];
        let new = [("APP_ENCRYPTION_KEY", ANOTHER)];
        // What a start says of the previous root key, by its level.
        let of_the_previous = |env: &[(&str, &str)], level: &str| {
            let said = stderr(&run(&GRANT_ROLE, &database, dir.path(), env));
            assert!(said.contains(NO_USER), "{said}");
            assert!(
                !said.contains(ROOT_KEY) && !said.contains(ANOTHER),
                "{said}"
            );
            let level = format!(r#""level":"{level}""#);
            let lines = said.lines().filter(|line| {
                line.contains("this root key of APP_ENCRYPTION_PREVIOUS_KEYS")
                    && line.contains(&level)
            });
            lines.count()
        };
        let relock = |env: &[(&str, &str)]| {
            let output = run(&["keys", "relock"], &database, dir.path(), env);
            let said = stderr(&output);
            assert!(
                !said.contains(ROOT_KEY) && !said.contains(ANOTHER),
                "{said}"
            );
            (output.status.success(), said)
        };
        let rows = "SELECT 1 FROM notifications.data_keys";

        assert_eq!(of_the_previous(&old, "WARN"), 0);
        assert_eq!(execute(&database, rows), 1);
        assert_eq!(of_the_previous(&both, "WARN"), 1);
        let (done, said) = relock(&new);
        assert!(
            !done && said.contains("Error: keys.versions_unopened"),
            "{said}"
        );
        let (done, said) = relock(&both);
        assert!(done, "{said}");
        assert_eq!(of_the_previous(&both, "WARN"), 0);
        assert_eq!(of_the_previous(&both, "INFO"), 1);
        assert_eq!(of_the_previous(&new, "INFO"), 0);
        assert_eq!(execute(&database, rows), 1, "it is the same version");
    }
    /// It may encrypt or sign what this one knows nothing of, in rows that it
    /// would write anew.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_key_is_left_to_the_newer_release_that_changed_the_modules_tables() {
        let (database, dir) = migrated("newer_release");
        let env = [("APP_ENCRYPTION_KEY", ROOT_KEY)];
        let started = run(&GRANT_ROLE, &database, dir.path(), &env);
        assert!(stderr(&started).contains(NO_USER), "{}", stderr(&started));
        execute(
            &database,
            "INSERT INTO notifications._sqlx_migrations \
             (version, description, success, checksum, execution_time) \
             VALUES (99991231235959, 'encrypt more', true, '', 0)",
        );

        let rotated = run(
            &["keys", "rotate", "notifications"],
            &database,
            dir.path(),
            &env,
        );

        let said = stderr(&rotated);
        assert_eq!(rotated.status.code(), Some(1), "{said}");
        let why = "notifications._sqlx_migrations holds a migration that this build of the \
                   program does not have";
        assert!(said.contains(why), "{said}");
        let versions = "SELECT 1 FROM notifications.data_keys";
        assert_eq!(execute(&database, versions), 1);
    }
}
