//! `cargo xtask` works on the checkout that it is run in, even where the
//! xtask that Cargo starts was compiled in another.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Another checkout, which holds one migration. Its folder goes when the test
/// ends, even when it fails.
struct Checkout(PathBuf);

impl Checkout {
    fn new(name: &str) -> Self {
        let checkout = Self(
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id())),
        );
        for (path, text) in [
            ("xtask/Cargo.toml", "[package]\nname = \"xtask\"\n"),
            (
                "modules/users/infrastructure/migrations/20261201000000_one.sql",
                "SELECT 1;\n",
            ),
        ] {
            let path = checkout.0.join(path);
            fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
            fs::write(path, text).expect("the file");
        }
        checkout
    }

    /// Checks every migration of the checkout that `command`, xtask, works on,
    /// and that it is this one.
    fn is_read_by(&self, command: &mut Command) {
        let checked = command
            .args(["migrations", "--all"])
            .output()
            .expect("xtask runs");
        assert_eq!(
            String::from_utf8_lossy(&checked.stdout),
            "migrations: ok (1 checked)\n",
            "{}",
            String::from_utf8_lossy(&checked.stderr)
        );
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn it_reads_the_checkout_that_cargo_names_not_the_one_it_was_compiled_in() {
    let other = Checkout::new("another-checkout");
    other.is_read_by(
        Command::new(env!("CARGO_BIN_EXE_xtask")).env("CARGO_MANIFEST_DIR", other.0.join("xtask")),
    );
}

/// Such as the program in the build folder of a project, whose checks were
/// compiled where Cargo keeps them.
#[test]
fn it_reads_the_checkout_that_it_is_run_in_where_cargo_did_not_start_it() {
    let other = Checkout::new("run-by-hand");
    for folder in ["", "modules/users"] {
        other.is_read_by(
            Command::new(env!("CARGO_BIN_EXE_xtask"))
                .env_remove("CARGO_MANIFEST_DIR")
                .current_dir(other.0.join(folder)),
        );
    }
}
