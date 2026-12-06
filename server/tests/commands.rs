//! The binary's commands where files cannot be written, as in a read-only
//! container without a volume: `serve` and `work` refuse to start, and say
//! why, while the one-off commands, which store no files, still run.

#![cfg(unix)]

#[path = "support/database.rs"]
mod database;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use database::Database;

/// The binary, run in `dir` with only these variables. The settings that
/// choose a backend are given, so that a `.env` above `dir`, which the
/// binary would read for what is not set, changes nothing that matters.
fn bento(args: &[&str], database: &str, dir: &Path, files: &Path) -> Output {
    bento_with(
        args,
        database,
        dir,
        files,
        Some("commands-test-only-0123456789abcdef"),
    )
}

/// As [`bento`], with this `AUTH_JWT_SECRET`, or none.
fn bento_with(
    args: &[&str],
    database: &str,
    dir: &Path,
    files: &Path,
    jwt_secret: Option<&str>,
) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_bento"));
    command.env_clear().current_dir(dir).envs([
        ("DATABASE_URL", database),
        (
            "APP_HEALTH_PORT",
            if args == ["work"] {
                "8081"
            } else {
                "not-a-port"
            },
        ),
        ("MAIL_TRANSPORT", "log"),
        ("FILES_STORAGE", "local"),
        ("FILES_LOCAL_DIR", files.to_str().expect("a UTF-8 path")),
        ("JOBS_QUEUE", "postgres"),
    ]);
    if let Some(secret) = jwt_secret {
        command.env("AUTH_JWT_SECRET", secret);
    }
    command.args(args).output().expect("the binary runs")
}

/// A new directory of the test's own, that this process cannot write, and
/// that is removed when dropped.
struct ReadOnly(tempfile::TempDir);

impl ReadOnly {
    /// `None` where the process writes whatever the mode says, as root
    /// does: there, nothing can be shown.
    fn new() -> Option<Self> {
        let dir = tempfile::Builder::new()
            .prefix("bento-commands-")
            .tempdir()
            .expect("a new directory");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555))
            .expect("make it read-only");
        let dir = Self(dir);
        fs::File::create(dir.path().join("root"))
            .is_err()
            .then_some(dir)
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    /// A directory in this one, which cannot be made.
    fn absent(&self) -> PathBuf {
        self.path().join("files")
    }
}

impl Drop for ReadOnly {
    /// Writable again, so that the directory can be removed after this.
    fn drop(&mut self) {
        let _ = fs::set_permissions(self.path(), fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn work_reports_an_invalid_health_port_before_startup() {
    let dir = tempfile::tempdir().expect("a directory");
    let output = Command::new(env!("CARGO_BIN_EXE_bento"))
        .arg("work")
        .env_clear()
        .current_dir(dir.path())
        .envs([
            ("DATABASE_URL", "postgres://nobody@127.0.0.1:1/none"),
            ("AUTH_JWT_SECRET", "commands-test-only-0123456789abcdef"),
            ("APP_HEALTH_PORT", "not-a-port"),
        ])
        .output()
        .expect("the binary runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("invalid value \"not-a-port\" for APP_HEALTH_PORT"),
        "{stderr}"
    );
}

#[test]
fn serve_and_work_stop_at_once_when_files_cannot_be_written() {
    let Some(dir) = ReadOnly::new() else {
        return;
    };
    // Nothing answers there: the check comes before the database.
    let nowhere = "postgres://nobody@127.0.0.1:1/none";

    // A directory that cannot be written, and one that cannot be made.
    for files in [dir.path().to_owned(), dir.absent()] {
        for command in ["serve", "work"] {
            let output = bento(&[command], nowhere, dir.path(), &files);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "{command} started: {stderr}");
            let expected = format!("FILES_LOCAL_DIR {} cannot be written", files.display());
            assert!(
                stderr.contains(&expected) && stderr.contains("FILES_STORAGE=s3"),
                "{command}: {stderr}"
            );
        }
    }
}

#[test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
fn one_off_commands_run_where_files_cannot_be_written() {
    let database = Database::create(
        "commands",
        &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
    );
    let Some(dir) = ReadOnly::new() else {
        return;
    };
    // Missing, and it cannot be made: the commands neither make it nor
    // write in it.
    let files = dir.absent();

    let migrate = bento(&["migrate"], &database.url, dir.path(), &files);
    let stderr = String::from_utf8_lossy(&migrate.stderr);
    assert!(migrate.status.success(), "{stderr}");

    // It gets through startup, with every module wired, to its own error.
    // attach-policy and detach-policy start the same way.
    let email = format!("nobody-{}@example.com", std::process::id());
    let grant = bento(
        &["grant-role", &email, "admin"],
        &database.url,
        dir.path(),
        &files,
    );
    let stderr = String::from_utf8_lossy(&grant.stderr);
    assert!(
        stderr.contains(&format!("no user has the email {email:?}")),
        "{stderr}"
    );
    assert!(!stderr.contains("FILES_LOCAL_DIR"), "{stderr}");
    assert!(!files.exists(), "the commands made FILES_LOCAL_DIR");
}

#[test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
fn migrate_needs_no_jwt_secret_and_the_other_commands_do() {
    let database = Database::create(
        "secret",
        &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
    );
    let dir = tempfile::tempdir().expect("a directory");
    let files = dir.path().join("files");

    let migrate = bento_with(&["migrate"], &database.url, dir.path(), &files, None);
    let stderr = String::from_utf8_lossy(&migrate.stderr);
    assert!(migrate.status.success(), "{stderr}");

    let grant = bento_with(
        &["grant-role", "nobody@example.com", "admin"],
        &database.url,
        dir.path(),
        &files,
        None,
    );
    let stderr = String::from_utf8_lossy(&grant.stderr);
    assert!(!grant.status.success(), "{stderr}");
    assert!(stderr.contains("AUTH_JWT_SECRET"), "{stderr}");
}
