//! `MAIL_TRANSPORT=log` sends no email. Each start that uses it says so,
//! with a WARN, once, so that a deployment that chose it by mistake shows
//! it in its logs; a start that sends no email, such as `migrate`, and one
//! with another transport, say nothing. Each start but `migrate` warns the
//! same way of an `http` `APP_WEB_URL` off this machine, which each link in
//! an email points to, naming the variable and not its value.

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

    /// `grant-role` for a user id that nobody has, and what it says of it.
    const GRANT_ROLE: [&str; 3] = [
        "grant-role",
        "01a23e7c-fcbf-77c7-b536-cd57d9f17e3f",
        "admin",
    ];
    const NO_USER: &str = "no user has the id 01a23e7c-fcbf-77c7-b536-cd57d9f17e3f";

    /// The binary, run in `dir` with only these variables and `env`, so that
    /// a `.env` above `dir` changes nothing that matters. It logs JSON.
    fn run_binary(args: &[&str], database: &str, dir: &Path, env: &[(&str, &str)]) -> Output {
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
            .envs(env.iter().copied())
            .args(args)
            .output()
            .expect("the binary runs")
    }

    /// How many times the log warns that no email is sent.
    fn warnings(output: &Output) -> usize {
        warnings_that_say(output, "no email is sent (MAIL_TRANSPORT=log)")
    }

    /// How many of the log's warnings hold `text`.
    fn warnings_that_say(output: &Output, text: &str) -> usize {
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.contains(r#""level":"WARN""#) && line.contains(text))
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

        let migrate = run_binary(&["migrate"], &database.url, dir.path(), &log);
        assert!(
            migrate.status.success(),
            "{}",
            String::from_utf8_lossy(&migrate.stderr)
        );
        assert_eq!(warnings(&migrate), 0, "migrate sends no email");

        // Through startup, with every module wired, to its own error.
        let with_log = run_binary(&GRANT_ROLE, &database.url, dir.path(), &log);
        let stderr = String::from_utf8_lossy(&with_log.stderr);
        assert!(stderr.contains(NO_USER), "{stderr}");
        assert_eq!(warnings(&with_log), 1);

        let with_smtp = run_binary(&GRANT_ROLE, &database.url, dir.path(), &smtp);
        let stderr = String::from_utf8_lossy(&with_smtp.stderr);
        assert!(stderr.contains(NO_USER), "{stderr}");
        assert_eq!(warnings(&with_smtp), 0);
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn each_start_but_migrate_warns_once_of_an_http_web_url_off_this_machine() {
        let database = Database::create(
            "web_url",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let with = |web_url| {
            [
                ("MAIL_TRANSPORT", "smtp"),
                ("MAIL_SMTP_URL", "smtp://localhost:1025"),
                ("APP_WEB_URL", web_url),
            ]
        };
        let elsewhere = with("http://app.example.com");

        let migrate = run_binary(&["migrate"], &database.url, dir.path(), &elsewhere);
        assert!(
            migrate.status.success(),
            "{}",
            String::from_utf8_lossy(&migrate.stderr)
        );
        assert_eq!(
            warnings_that_say(&migrate, "APP_WEB_URL"),
            0,
            "migrate sends no email"
        );

        // Through startup, with every module wired, to its own error.
        let off_machine = run_binary(&GRANT_ROLE, &database.url, dir.path(), &elsewhere);
        let stderr = String::from_utf8_lossy(&off_machine.stderr);
        assert!(stderr.contains(NO_USER), "{stderr}");
        assert_eq!(warnings_that_say(&off_machine, "APP_WEB_URL is http"), 1);
        let stdout = String::from_utf8_lossy(&off_machine.stdout);
        assert!(!stdout.contains("app.example.com"), "{stdout}");

        let on_machine = run_binary(
            &GRANT_ROLE,
            &database.url,
            dir.path(),
            &with("http://localhost:3000"),
        );
        let stderr = String::from_utf8_lossy(&on_machine.stderr);
        assert!(stderr.contains(NO_USER), "{stderr}");
        assert_eq!(warnings_that_say(&on_machine, "APP_WEB_URL"), 0);
    }
}
