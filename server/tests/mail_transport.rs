//! `MAIL_TRANSPORT=log` sends no email. Each start that uses it says so,
//! with a WARN, once, so that a deployment that chose it by mistake shows
//! it in its logs; a start that sends no email, such as `migrate`, and one
//! with another transport, say nothing.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

#[path = "support/database.rs"]
mod database;

use std::{
    path::Path,
    process::{Command, Output},
};

use database::Database;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    /// The binary, run in `dir` with only these variables and `transport`, so
    /// that a `.env` above `dir` changes nothing that matters. It logs JSON.
    fn bento(args: &[&str], database: &str, dir: &Path, transport: &[(&str, &str)]) -> Output {
        let files = dir.join("files");
        Command::new(env!("CARGO_BIN_EXE_bento"))
            .env_clear()
            .current_dir(dir)
            .envs([
                ("DATABASE_URL", database),
                ("AUTH_JWT_SECRET", "mail-test-only-0123456789abcdefghij"),
                ("FILES_STORAGE", "local"),
                ("FILES_LOCAL_DIR", files.to_str().expect("a UTF-8 path")),
                ("JOBS_QUEUE", "postgres"),
                ("LOG_FORMAT", "json"),
            ])
            .envs(transport.iter().copied())
            .args(args)
            .output()
            .expect("the binary runs")
    }

    /// How many times the log warns that no email is sent.
    fn warnings(output: &Output) -> usize {
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| {
                line.contains(r#""level":"WARN""#)
                    && line.contains("no email is sent (MAIL_TRANSPORT=log)")
            })
            .count()
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn each_start_that_uses_the_log_transport_warns_once() {
        let database = Database::create(
            "mail_transport",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let log = [("MAIL_TRANSPORT", "log")];
        let smtp = [
            ("MAIL_TRANSPORT", "smtp"),
            ("MAIL_SMTP_URL", "smtp://localhost:1025"),
        ];
        let grant_role = ["grant-role", "nobody@example.com", "admin"];

        let migrate = bento(&["migrate"], &database.url, dir.path(), &log);
        assert!(
            migrate.status.success(),
            "{}",
            String::from_utf8_lossy(&migrate.stderr)
        );
        assert_eq!(warnings(&migrate), 0, "migrate sends no email");

        // Through startup, with every module wired, to its own error.
        let with_log = bento(&grant_role, &database.url, dir.path(), &log);
        let stderr = String::from_utf8_lossy(&with_log.stderr);
        assert!(stderr.contains("no user has the email"), "{stderr}");
        assert_eq!(warnings(&with_log), 1);

        let with_smtp = bento(&grant_role, &database.url, dir.path(), &smtp);
        let stderr = String::from_utf8_lossy(&with_smtp.stderr);
        assert!(stderr.contains("no user has the email"), "{stderr}");
        assert_eq!(warnings(&with_smtp), 0);
    }
}
