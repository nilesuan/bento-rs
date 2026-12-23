//! `cargo xtask copy-dependencies`, on real checkouts of a small project: the
//! second compiles no dependency again, and never takes what the first
//! compiled of its own code for its own.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};

/// A folder of a test's own: `crates-io/`, whose crates stand for those of
/// crates.io, and checkouts of one project beside it. It stays after the
/// test, to look at when one fails, until the test runs again.
struct Checkouts(PathBuf);

impl Checkouts {
    fn new(test: &str, checkouts: &[&str]) -> Self {
        let this = Self(Path::new(env!("CARGO_TARGET_TMPDIR")).join(test));
        let _ = fs::remove_dir_all(&this.0);
        this.write(
            ".cargo/config.toml",
            r#"
            [source.crates-io]
            replace-with = "a-folder"
            [source.a-folder]
            directory = "crates-io"
            "#,
        );
        for (name, dependencies, code) in [
            // It compiles in what its build script writes, by its path.
            (
                "fetched",
                "",
                r#"include!(concat!(env!("OUT_DIR"), "/text.rs"));"#,
            ),
            // Rustc refuses it beside another build of `fetched` than its own.
            (
                "uses-fetched",
                r#"fetched = "1.0.0""#,
                "pub fn text() -> &'static str { fetched::TEXT }",
            ),
            // What it says is in `patched`, which each checkout has a copy of.
            (
                "uses-patched",
                r#"patched = "1.0.0""#,
                "pub fn text() -> &'static str { patched::TEXT }",
            ),
            ("for-another-platform", "", ""),
        ] {
            let path = format!("crates-io/{name}");
            this.package(&path, "1.0.0", dependencies, code);
            this.write(&format!("{path}/.cargo-checksum.json"), r#"{"files":{}}"#);
        }
        this.write(
            "crates-io/fetched/build.rs",
            r#"fn main() {
                let path = std::env::var("OUT_DIR").unwrap() + "/text.rs";
                std::fs::write(path, "pub const TEXT: &str = \"fetched\";").unwrap();
            }"#,
        );
        for checkout in checkouts {
            this.checkout(checkout);
        }
        this
    }

    /// Writes a checkout whose own code, `app` and `patched`, says its name.
    fn checkout(&self, name: &str) {
        self.write(
            &format!("{name}/Cargo.toml"),
            r#"
            [workspace]
            members = ["app"]
            exclude = ["patched"]
            [patch.crates-io]
            patched = { path = "patched" }
            "#,
        );
        self.write(
            &format!("{name}/Cargo.lock"),
            r#"version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "fetched",
 "for-another-platform",
 "uses-fetched",
 "uses-patched",
]

[[package]]
name = "fetched"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "for-another-platform"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "patched"
version = "1.0.0"

[[package]]
name = "uses-fetched"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "fetched",
]

[[package]]
name = "uses-patched"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "patched",
]
"#,
        );
        self.package(
            &format!("{name}/app"),
            "0.1.0",
            r#"
            fetched = "1.0.0"
            uses-fetched = "1.0.0"
            uses-patched = "1.0.0"
            [target.'cfg(any())'.dependencies]
            for-another-platform = "1.0.0"
            "#,
            &format!(
                r#"pub fn text() -> String {{
                    assert_eq!(uses_fetched::text(), fetched::TEXT);
                    format!("{name} {{}} {{}}", uses_patched::text(), fetched::TEXT)
                }}"#
            ),
        );
        self.write(
            &format!("{name}/app/src/main.rs"),
            r#"fn main() { println!("{}", app::text()); }"#,
        );
        self.package(
            &format!("{name}/patched"),
            "1.0.0",
            "",
            &format!("pub const TEXT: &str = {name:?};"),
        );
    }

    /// Writes a package that is named after its folder.
    fn package(&self, path: &str, version: &str, dependencies: &str, code: &str) {
        let name = path.rsplit('/').next().expect("a folder");
        self.write(
            &format!("{path}/Cargo.toml"),
            &format!(
                r#"
                [package]
                name = "{name}"
                version = "{version}"
                edition = "2024"
                [dependencies]
                {dependencies}
                "#
            ),
        );
        self.write(&format!("{path}/src/lib.rs"), code);
    }

    /// Writes a file and dates it to 2020, before any build here: Cargo
    /// compiles a crate again when a file of it is newer than its build.
    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("create the folder");
        fs::write(&path, text).expect("write the file");
        File::options()
            .write(true)
            .open(&path)
            .expect("the file")
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800))
            .expect("date the file");
    }

    /// `program`, to run in `checkout` as a person would: without what Cargo
    /// and CI set for this test, such as a folder to build in.
    fn command(&self, checkout: &str, program: &str, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command.args(args).current_dir(self.0.join(checkout));
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("CARGO_") && name != "CARGO_HOME" {
                command.env_remove(name);
            }
        }
        command
    }

    /// Runs Cargo in `checkout`: what it printed, and the packages that it
    /// compiled.
    fn cargo(&self, checkout: &str, args: &[&str]) -> (String, BTreeSet<String>) {
        let output = self
            .command(checkout, env!("CARGO"), args)
            .args(["--locked", "--offline"])
            .output()
            .expect("cargo runs");
        let log = String::from_utf8(output.stderr).expect("UTF-8");
        assert!(output.status.success(), "{log}");
        let compiled = log
            .lines()
            .filter_map(|line| line.trim().strip_prefix("Compiling "))
            .filter_map(|line| Some(line.split_once(' ')?.0.to_owned()))
            .collect();
        (String::from_utf8(output.stdout).expect("UTF-8"), compiled)
    }

    /// `cargo xtask copy-dependencies`, from one checkout to another.
    fn copy(&self, from: &str, to: &str) -> Command {
        let to = format!("../{to}");
        self.command(
            from,
            env!("CARGO_BIN_EXE_xtask"),
            &["copy-dependencies", &to],
        )
    }

    /// The files that `checkout` has compiled of `package`, with their dates.
    fn compiled(&self, checkout: &str, package: &str) -> BTreeMap<PathBuf, SystemTime> {
        fn add(folder: &Path, root: &Path, files: &mut BTreeMap<PathBuf, SystemTime>) {
            for entry in fs::read_dir(folder).expect("a folder") {
                let path = entry.expect("an entry").path();
                if path.is_dir() {
                    add(&path, root, files);
                } else {
                    let date = path.metadata().expect("a file").modified().expect("a date");
                    files.insert(path.strip_prefix(root).expect("inside").to_owned(), date);
                }
            }
        }
        let root = self.0.join(checkout).join("target/debug/build");
        let root = root.join(package);
        let mut files = BTreeMap::new();
        add(&root, &root, &mut files);
        files
    }
}

/// What `command` printed, or its error when it failed.
fn printed(mut command: Command) -> Result<String, String> {
    let output = command.output().expect("xtask runs");
    if output.status.success() {
        Ok(String::from_utf8(output.stdout).expect("UTF-8"))
    } else {
        Err(String::from_utf8(output.stderr).expect("UTF-8"))
    }
}

fn set<const N: usize>(names: [&str; N]) -> BTreeSet<String> {
    names.map(str::to_owned).into()
}

/// Whether the Cargo that runs this test lays its build folder out as 1.100
/// does, which the command reads. A later one that no longer does fails the
/// test: change the paths in `xtask/src/dependencies.rs`, or drop the command
/// (ADR 0114).
fn cargo_is_1_100_or_later() -> bool {
    let version = Command::new(env!("CARGO")).arg("--version").output();
    let version = String::from_utf8(version.expect("cargo runs").stdout).expect("UTF-8");
    let minor = version
        .strip_prefix("cargo 1.")
        .and_then(|rest| rest.split('.').next())
        .and_then(|minor| minor.parse::<u32>().ok());
    minor.expect("a version, as in `cargo 1.100.1`") >= 100
}

#[test]
fn another_checkout_compiles_only_its_own_code() {
    let checkouts = Checkouts::new("another-checkout", &["first", "second", "third"]);
    // `third` compiles its `patched` before `first` compiles what uses its
    // own, which so looks as if it had been compiled with the third's.
    checkouts.cargo("third", &["build", "-p", "patched"]);
    // What a copy that was stopped leaves.
    checkouts.write("third/target/debug/copying/half", "");
    assert_eq!(
        checkouts.cargo("first", &["run"]),
        (
            "first first fetched\n".to_owned(),
            set(["app", "fetched", "patched", "uses-fetched", "uses-patched"])
        )
    );
    if !cargo_is_1_100_or_later() {
        let error = printed(checkouts.copy("first", "second")).expect_err("a refusal");
        assert!(error.contains("with Cargo 1.100 or later"), "{error}");
        return;
    }
    // The command takes this lock, so it must be Cargo's own.
    let lock = checkouts.0.join("first/target/debug/.cargo-build-lock");
    assert!(lock.exists(), "Cargo locks another file while it builds");

    for to in ["second", "third"] {
        let copied = printed(checkouts.copy("first", to)).expect("a copy");
        assert!(copied.starts_with("dependencies: 2 copied to "), "{copied}");
        for package in ["fetched", "uses-fetched"] {
            assert_eq!(
                checkouts.compiled(to, package),
                checkouts.compiled("first", package)
            );
        }
        let again = printed(checkouts.copy("first", to)).expect("nothing to do");
        assert!(again.starts_with("dependencies: none to copy"), "{again}");
    }
    let tag = fs::read_to_string(checkouts.0.join("second/target/CACHEDIR.TAG"));
    let tag = tag.expect("the tag that Cargo gives a build folder");
    assert!(tag.starts_with("Signature: 8a477f597d28d172789f06886806bc55"));

    // A copy needs nothing of the checkout that it came from.
    fs::remove_dir_all(checkouts.0.join("first")).expect("remove the first");
    assert_eq!(
        checkouts.cargo("second", &["run"]),
        (
            "second second fetched\n".to_owned(),
            set(["app", "patched", "uses-patched"])
        )
    );
    assert_eq!(
        checkouts.cargo("third", &["run"]),
        (
            "third third fetched\n".to_owned(),
            set(["app", "uses-patched"])
        )
    );
}

#[test]
fn copies_nothing_beside_a_dependency_that_the_other_compiled_itself() {
    if !cargo_is_1_100_or_later() {
        return;
    }
    let checkouts = Checkouts::new("compiled-by-both", &["first", "second", "third"]);
    checkouts.cargo("second", &["build", "-p", "fetched"]);
    checkouts.cargo("first", &["build"]);
    checkouts.cargo("third", &["build"]);

    let error = printed(checkouts.copy("first", "second")).expect_err("a refusal");
    for expected in [
        "/second compiled dependencies itself",
        ": 1, such as fetched. ",
        "Run `cargo clean` in ",
    ] {
        assert!(error.contains(expected), "no {expected:?} in {error}");
    }
    let compiled = checkouts.0.join("second/target/debug/build");
    assert!(!compiled.join("uses-fetched").exists());

    checkouts.cargo("second", &["clean"]);
    let copied = printed(checkouts.copy("first", "second")).expect("a copy");
    assert!(copied.starts_with("dependencies: 2 copied to "), "{copied}");
    assert_eq!(
        checkouts.cargo("second", &["run"]),
        (
            "second second fetched\n".to_owned(),
            set(["app", "patched", "uses-patched"])
        )
    );

    // It has all that a copy would bring.
    let nothing = printed(checkouts.copy("first", "third")).expect("nothing to do");
    assert!(
        nothing.starts_with("dependencies: none to copy"),
        "{nothing}"
    );
}

#[test]
fn says_why_it_copies_nothing() {
    let checkouts = Checkouts::new("nothing-copied", &["first", "second"]);
    let refused = |command, expected: &[&str]| {
        let error = printed(command).expect_err("a refusal");
        for expected in expected {
            assert!(error.contains(expected), "no {expected:?} in {error}");
        }
    };
    let to_second = || checkouts.copy("first", "second");
    let uncompiled = [
        "no dependency of ",
        "run `cargo build --workspace` in ",
        "/first first",
    ];
    refused(to_second(), &uncompiled);
    assert!(!checkouts.0.join("second/target").exists());

    let one_folder = ["build in one folder", "unset CARGO_TARGET_DIR"];
    let mut command = to_second();
    command.env("CARGO_TARGET_DIR", checkouts.0.join("shared"));
    refused(command, &one_folder);

    // A dependency that the first has compiled, and the other project has not.
    checkouts.write("first/target/debug/build/fetched/0123/out/a", "a");
    checkouts.package("other", "0.1.0", "[workspace]", "");
    checkouts.write("other/Cargo.lock", "[[package]]\nname = \"other\"\n");
    refused(checkouts.copy("first", "other"), &uncompiled);

    #[cfg(unix)]
    {
        let link = checkouts.0.join("second/target");
        std::os::unix::fs::symlink("../first/target", &link).expect("a link");
        refused(to_second(), &one_folder);
        fs::remove_file(link).expect("remove the link");
    }

    let lock_of = |checkout: &str| {
        let path = format!("{checkout}/target/debug/.cargo-build-lock");
        checkouts.write(&path, "");
        File::open(checkouts.0.join(path)).expect("the file")
    };
    let building_in = format!("something builds in {}", checkouts.0.display());
    let build = lock_of("first");
    build.lock().expect("a lock that nothing has");
    refused(to_second(), &[&building_in, "/first/target: "]);
    drop(build);
    let copy = lock_of("second");
    copy.lock_shared().expect("a lock that nothing has");
    refused(to_second(), &[&building_in, "/second/target: "]);
    drop(copy);
    assert!(
        !checkouts
            .0
            .join("second/target/debug/build/fetched")
            .exists()
    );

    // Two copies from one checkout may run at once.
    let another = lock_of("first");
    another.lock_shared().expect("a lock that nothing has");
    let copied = printed(to_second()).expect("a copy");
    assert!(copied.starts_with("dependencies: 1 copied to "), "{copied}");
}
