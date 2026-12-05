//! The binary's commands where files cannot be written, as in a read-only
//! container without a volume: `serve` and `work` refuse to start, and say
//! why, while the one-off commands, which store no files, still run.

#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// The binary, with only these variables, and no `.env`: the working
/// directory has none.
fn bento(args: &[&str], database: &str, files: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bento"))
        .env_clear()
        .current_dir(std::env::temp_dir())
        .envs([
            ("DATABASE_URL", database),
            ("AUTH_JWT_SECRET", "commands-test-only-0123456789abcdef"),
            ("MAIL_TRANSPORT", "log"),
            ("FILES_LOCAL_DIR", files.to_str().expect("a UTF-8 path")),
        ])
        .args(args)
        .output()
        .expect("the binary runs")
}

/// A directory that this process cannot write, removed when dropped.
struct ReadOnly(PathBuf);

impl ReadOnly {
    /// `None` where the process writes whatever the mode says, as root
    /// does: there, nothing can be shown.
    fn new(name: &str) -> Option<Self> {
        let dir = std::env::temp_dir().join(format!("bento-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("create the directory");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).expect("make it read-only");
        let dir = Self(dir);
        fs::File::create(dir.0.join("root")).is_err().then_some(dir)
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn serve_and_work_stop_at_once_when_files_cannot_be_written() {
    let Some(files) = ReadOnly::new("serve-and-work") else {
        return;
    };
    // Nothing answers there: the check comes before the database.
    let nowhere = "postgres://nobody@127.0.0.1:1/none";

    for command in ["serve", "work"] {
        let output = bento(&[command], nowhere, &files.0);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{command} started: {stderr}");
        let expected = format!("FILES_LOCAL_DIR {} cannot be written", files.0.display());
        assert!(
            stderr.contains(&expected) && stderr.contains("FILES_STORAGE=s3"),
            "{command}: {stderr}"
        );
    }
}

#[test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
fn one_off_commands_run_where_files_cannot_be_written() {
    let database = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
    let Some(files) = ReadOnly::new("one-off") else {
        return;
    };

    let migrate = bento(&["migrate"], &database, &files.0);
    let stderr = String::from_utf8_lossy(&migrate.stderr);
    assert!(migrate.status.success(), "{stderr}");

    // It gets through startup, with every module wired, to its own error.
    // attach-policy and detach-policy start the same way.
    let email = format!("nobody-{}@example.com", std::process::id());
    let grant = bento(&["grant-role", &email, "admin"], &database, &files.0);
    let stderr = String::from_utf8_lossy(&grant.stderr);
    assert!(
        stderr.contains(&format!("no user has the email {email:?}")),
        "{stderr}"
    );
    assert!(!stderr.contains("FILES_LOCAL_DIR"), "{stderr}");
}
