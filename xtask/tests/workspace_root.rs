//! `cargo xtask` works on the checkout that it is run in, even where the
//! xtask that Cargo starts was compiled in another.

use std::{fs, path::Path, process::Command};

#[test]
fn it_reads_the_checkout_that_cargo_names_not_the_one_it_was_compiled_in() {
    // Another checkout, which holds one migration.
    let other = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("another-checkout-{}", std::process::id()));
    let migrations = other.join("modules/users/infrastructure/migrations");
    fs::create_dir_all(&migrations).expect("the folder of the migrations");
    fs::write(migrations.join("20261201000000_one.sql"), "SELECT 1;\n").expect("a migration");

    let checked = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["migrations", "--all"])
        .env("CARGO_MANIFEST_DIR", other.join("xtask"))
        .output()
        .expect("xtask runs");
    fs::remove_dir_all(&other).expect("the folder goes");

    assert_eq!(
        String::from_utf8_lossy(&checked.stdout),
        "migrations: ok (1 checked)\n",
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
}
