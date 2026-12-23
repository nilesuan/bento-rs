//! `cargo xtask copy-dependencies`, on real checkouts of a small project: the
//! second compiles no dependency again, and never takes what the first
//! compiled of its own files for its own.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};

/// The registry's packages in the test's project that hold nothing of the
/// checkout that compiled them. `keeps-its-path` and `reads-its-user` do.
const COPIED: [&str; 4] = ["fetched", "replaced", "uses-fetched", "uses-patched"];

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
        // Its code is in what its build script writes, so its build differs
        // by the checkout, and rustc refuses `uses-fetched` beside another
        // build of it than its own.
        this.crates_io(
            "fetched",
            "",
            r#"include!(concat!(env!("OUT_DIR"), "/text.rs"));"#,
        );
        this.build_script("fetched", r#""pub const TEXT: &str = \"fetched\";""#);
        this.crates_io(
            "uses-fetched",
            r#"fetched = "1.0.0""#,
            "pub fn text() -> &'static str { fetched::TEXT }",
        );
        // Each checkout has a `patched` of its own.
        this.crates_io(
            "uses-patched",
            r#"patched = "1.0.0""#,
            "pub fn text() -> &'static str { patched::text() }",
        );
        // Each checkout has another of these too, which is used when a test
        // asks for it.
        this.crates_io(
            "replaced",
            "",
            r#"pub fn text() -> &'static str { "registry" }"#,
        );
        // It looks for its build script's folder when it runs.
        this.crates_io(
            "keeps-its-path",
            "",
            r#"include!(concat!(env!("OUT_DIR"), "/text.rs"));
            pub fn is_there() -> bool { std::path::Path::new(PATH).is_dir() }"#,
        );
        this.build_script(
            "keeps-its-path",
            r#"format!("const PATH: &str = {:?};", std::env::var("OUT_DIR").unwrap())"#,
        );
        // It looks for a file of the workspace that uses it.
        this.crates_io(
            "reads-its-user",
            "",
            r#"include!(concat!(env!("OUT_DIR"), "/text.rs"));"#,
        );
        this.build_script(
            "reads-its-user",
            r#"{
                let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
                let root = out.ancestors().find(|path| path.join("name.txt").exists());
                let file = root.unwrap().join("name.txt");
                println!("cargo::rerun-if-changed={}", file.display());
                let name = std::fs::read_to_string(file).unwrap();
                format!("pub const NAME: &str = {name:?};")
            }"#,
        );
        for checkout in checkouts {
            this.checkout(checkout);
        }
        this
    }

    /// Writes a checkout whose own code, `app`, `patched` and `replaced`, says
    /// its name.
    fn checkout(&self, name: &str) {
        // Where Cargo builds by default, whatever this computer's own
        // configuration says.
        self.build_in(name, "target");
        self.write(
            &format!("{name}/Cargo.toml"),
            r#"
            [workspace]
            members = ["app"]
            exclude = ["patched", "replaced"]
            resolver = "3"
            [patch.crates-io]
            patched = { path = "patched" }
            "#,
        );
        self.write(&format!("{name}/name.txt"), name);
        self.package(
            &format!("{name}/app"),
            r#"
            fetched = "1.0.0"
            keeps-its-path = "1.0.0"
            reads-its-user = "1.0.0"
            replaced = "1.0.0"
            uses-fetched = "1.0.0"
            uses-patched = "1.0.0"
            "#,
            &format!(
                r#"pub fn text() -> String {{
                    assert!(keeps_its_path::is_there());
                    assert_eq!(reads_its_user::NAME, "{name}");
                    assert_eq!(uses_fetched::text(), fetched::TEXT);
                    format!("{name} {{}} {{}}", uses_patched::text(), replaced::text())
                }}"#
            ),
        );
        self.write(
            &format!("{name}/app/src/main.rs"),
            r#"fn main() { println!("{}", app::text()); }"#,
        );
        for own in ["patched", "replaced"] {
            self.package(
                &format!("{name}/{own}"),
                "",
                &format!("pub fn text() -> &'static str {{ {name:?} }}"),
            );
        }
    }

    /// Has `checkout` build in `folder`.
    fn build_in(&self, checkout: &str, folder: &str) {
        self.write(
            &format!("{checkout}/.cargo/config.toml"),
            &format!(
                r#"
                [build]
                target-dir = "target"
                build-dir = "{folder}"
                "#
            ),
        );
    }

    fn crates_io(&self, name: &str, dependencies: &str, code: &str) {
        let path = format!("crates-io/{name}");
        self.package(&path, dependencies, code);
        self.write(&format!("{path}/.cargo-checksum.json"), r#"{"files":{}}"#);
    }

    /// Gives a crate of `crates-io` a build script that writes `text`, an
    /// expression, to `text.rs`.
    fn build_script(&self, name: &str, text: &str) {
        self.write(
            &format!("crates-io/{name}/build.rs"),
            &format!(
                r#"fn main() {{
                    let path = std::env::var("OUT_DIR").unwrap() + "/text.rs";
                    std::fs::write(path, {text}).unwrap();
                }}"#
            ),
        );
    }

    /// Writes a package that is named after its folder.
    fn package(&self, path: &str, dependencies: &str, code: &str) {
        let name = path.rsplit('/').next().expect("a folder");
        self.write(
            &format!("{path}/Cargo.toml"),
            &format!(
                r#"
                [package]
                name = "{name}"
                version = "1.0.0"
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
            .arg("--offline")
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

    /// The files that `checkout` has compiled, by package, with their dates.
    fn compiled(&self, checkout: &str) -> BTreeMap<String, BTreeMap<PathBuf, SystemTime>> {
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
        let mut packages = BTreeMap::new();
        for package in fs::read_dir(&root).expect("the build folder") {
            let package = package.expect("an entry");
            let mut files = BTreeMap::new();
            add(&package.path(), &package.path(), &mut files);
            let name = package.file_name().into_string().expect("UTF-8");
            packages.insert(name, files);
        }
        packages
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

/// Fails unless `command` does, with an error that holds each text of
/// `expected`.
fn assert_refused(command: Command, expected: &[&str]) {
    let error = printed(command).expect_err("a refusal");
    for expected in expected {
        assert!(error.contains(expected), "no {expected:?} in {error}");
    }
}

fn set<const N: usize>(names: [&str; N]) -> BTreeSet<String> {
    names.map(str::to_owned).into()
}

/// Whether the Cargo that runs this test lays its build folder out as 1.100
/// does, which the command reads. A later one that no longer does fails the
/// tests: change the paths in `xtask/src/dependencies.rs`, or drop the command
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
    assert_eq!(
        checkouts.cargo("first", &["run"]).0,
        "first first registry\n"
    );
    if !cargo_is_1_100_or_later() {
        assert_refused(
            checkouts.copy("first", "second"),
            &["with Cargo 1.100 or later"],
        );
        return;
    }
    // The command takes this lock, so it must be Cargo's own.
    let lock = checkouts.0.join("first/target/debug/.cargo-build-lock");
    assert!(lock.exists(), "Cargo locks another file while it builds");

    // What a copy that was stopped leaves, and a build that compiled nothing.
    checkouts.write("second/target/debug/copying/half", "");
    fs::create_dir(checkouts.0.join("second/target/debug/build")).expect("a folder");
    let mut expected = checkouts.compiled("first");
    expected.retain(|package, _| COPIED.contains(&package.as_str()));
    assert_eq!(expected.len(), COPIED.len());
    for to in ["second", "third"] {
        let copied = printed(checkouts.copy("first", to)).expect("a copy");
        assert!(copied.starts_with("dependencies: 4 copied to "), "{copied}");
        assert_eq!(checkouts.compiled(to), expected);
    }
    let tag = fs::read_to_string(checkouts.0.join("third/target/CACHEDIR.TAG"));
    let tag = tag.expect("the tag that Cargo gives a build folder");
    assert!(tag.starts_with("Signature: 8a477f597d28d172789f06886806bc55"));

    // A copy needs nothing of the checkout that it came from.
    fs::remove_dir_all(checkouts.0.join("first")).expect("remove the first");
    assert_eq!(
        checkouts.cargo("second", &["run"]),
        (
            "second second registry\n".to_owned(),
            set([
                "app",
                "keeps-its-path",
                "patched",
                "reads-its-user",
                "uses-patched"
            ])
        )
    );
    // Nor does it matter that `patched` is there before what uses it.
    checkouts.cargo("third", &["build", "-p", "patched"]);
    assert_eq!(
        checkouts.cargo("third", &["run"]),
        (
            "third third registry\n".to_owned(),
            set(["app", "keeps-its-path", "reads-its-user", "uses-patched"])
        )
    );
}

/// `Cargo.lock` never names an override, nor a patch that is gone, but what
/// was compiled with one stays in the build folder.
#[test]
fn takes_no_dependency_that_a_folder_of_the_checkout_replaced() {
    if !cargo_is_1_100_or_later() {
        return;
    }
    for (test, replace) in [
        ("override", r#"paths=["replaced"]"#),
        ("patch", r#"patch.crates-io.replaced.path="replaced""#),
    ] {
        let checkouts = Checkouts::new(test, &["first", "second"]);
        if test == "patch" {
            checkouts.build_in("first", "../builds/first");
            checkouts.build_in("second", "../builds/second");
        }
        for (checkout, replaced, not_replaced) in [
            ("first", "first first first\n", "first first registry\n"),
            (
                "second",
                "second second second\n",
                "second second registry\n",
            ),
        ] {
            let run = ["run", "--config", replace];
            assert_eq!(checkouts.cargo(checkout, &run).0, replaced, "{test}");
            assert_eq!(checkouts.cargo(checkout, &["run"]).0, not_replaced);
            if checkout == "first" {
                let copied = printed(checkouts.copy("first", "second")).expect("a copy");
                assert!(copied.starts_with("dependencies: 3 copied to "), "{copied}");
            }
        }
    }
}

#[test]
fn copies_only_where_nothing_is_compiled() {
    if !cargo_is_1_100_or_later() {
        return;
    }
    let checkouts = Checkouts::new("compiled-already", &["first", "second"]);
    checkouts.cargo("second", &["build", "-p", "fetched"]);
    checkouts.cargo("first", &["build"]);
    let before = checkouts.compiled("second");
    let compiled_already = [
        "something is compiled in ",
        "/second/target/debug/build already",
        "run `cargo clean` in ",
    ];
    assert_refused(checkouts.copy("first", "second"), &compiled_already);
    assert_eq!(checkouts.compiled("second"), before);

    checkouts.cargo("second", &["clean"]);
    printed(checkouts.copy("first", "second")).expect("a copy");
    assert_refused(checkouts.copy("first", "second"), &compiled_already);
    assert_eq!(
        checkouts.cargo("second", &["run"]).0,
        "second second registry\n"
    );
}

/// The texts are as rustc and the build scripts of real packages write them.
#[test]
fn leaves_out_what_leads_back_to_the_checkout() {
    let checkouts = Checkouts::new("leads back", &["first", "second"]);
    let full = |path: &str| checkouts.0.join(path).display().to_string();
    // It builds outside, where the path of what it compiled is not its own.
    checkouts.build_in("first", &full("build"));
    let fetched = "build/debug/build/fetched";
    let (first, out) = (full("first"), full(fetched) + "/4567/out");
    let refused = || {
        assert_refused(
            checkouts.copy("first", "second"),
            &["nothing that another checkout can use is compiled in "],
        );
    };
    for (file, leads_back, does_not) in [
        // The files that rustc read.
        (
            "0123/out/fetched.d",
            "patched/src/lib.rs:\n".to_owned(),
            "/crates-io/fetched/src/lib.rs:\n".to_owned(),
        ),
        (
            "0123/out/fetched.d",
            format!(
                "/crates-io/fetched/src/lib.rs:\n{}/name.txt:\n",
                first.replace(' ', "\\ ")
            ),
            format!("/crates-io/fetched/src/lib.rs:\n{out}/text.rs:\n\n# env-dep:OUT_DIR={out}:\n"),
        ),
        // What a build script told Cargo.
        (
            "4567/run/stdout",
            format!("cargo:rerun-if-changed={first}/name.txt\n"),
            "cargo:rerun-if-changed=build.rs\n".to_owned(),
        ),
        (
            "4567/run/stdout",
            format!("cargo::rustc-link-search=native={first}/lib\n"),
            format!("cargo::rustc-link-search=native={out}/lib\n"),
        ),
        // What it wrote.
        (
            "4567/out/cmake/cache.txt",
            format!("FOLDER={first}/lib\n"),
            "FOLDER=build\n".to_owned(),
        ),
        (
            "4567/out/pages.rs",
            format!("#[folder = \"{out}/pages\"]\n"),
            "#[folder = \"pages\"]\n".to_owned(),
        ),
    ] {
        let file = format!("{fetched}/{file}");
        checkouts.write(&file, &leads_back);
        refused();
        checkouts.write(&file, &does_not);
    }
    #[cfg(unix)]
    {
        let link = out + "/link";
        std::os::unix::fs::symlink("cmake", &link).expect("a link");
        refused();
        fs::remove_file(link).expect("remove the link");
    }
    // Neither a script that a build stopped before, nor what another program
    // left, is in the way.
    fs::create_dir_all(checkouts.0.join(fetched).join("89ab/run")).expect("a folder");
    fs::create_dir(checkouts.0.join(fetched).join("89ab/out")).expect("a folder");
    checkouts.write("build/debug/build/.DS_Store", "");
    let copied = printed(checkouts.copy("first", "second")).expect("a copy");
    assert!(copied.starts_with("dependencies: 1 copied to "), "{copied}");
}

#[test]
fn says_why_it_copies_nothing() {
    let checkouts = Checkouts::new("nothing-copied", &["first", "second"]);
    let to_second = || checkouts.copy("first", "second");
    let nothing_compiled = [
        "nothing that another checkout can use is compiled in ",
        "run `cargo build --workspace` in ",
        "/first first",
    ];
    assert_refused(to_second(), &nothing_compiled);
    // As Cargo laid it out before 1.100.
    checkouts.write("first/target/debug/build/fetched-0123/out/text.rs", "");
    assert_refused(to_second(), &nothing_compiled);
    assert!(!checkouts.0.join("second/target").exists());

    let one_folder = ["build in one folder", "unset CARGO_TARGET_DIR"];
    let mut command = to_second();
    for name in ["CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"] {
        command.env(name, checkouts.0.join("shared"));
    }
    assert_refused(command, &one_folder);

    let compiled = "first/target/debug/build/fetched/0123/out";
    checkouts.write(&format!("{compiled}/fetched.d"), "/fetched/lib.rs:\n");
    #[cfg(unix)]
    {
        let link = |to: &str, path: &str| {
            let path = checkouts.0.join(path);
            std::os::unix::fs::symlink(to, &path).expect("a link");
            path
        };
        let target = link("../first/target", "second/target");
        assert_refused(to_second(), &one_folder);
        fs::remove_file(target).expect("remove the link");

        // A copy that fails names the file, and leaves nothing.
        let gone = link("gone", &format!("{compiled}/link"));
        assert_refused(to_second(), &["could not copy ", "/0123/out/link to "]);
        let left = fs::read_dir(checkouts.0.join("second/target/debug")).expect("the folder");
        assert_eq!(left.count(), 1, "more than Cargo's lock");
        fs::remove_file(gone).expect("remove the link");
    }

    let lock_of = |checkout: &str| {
        let path = format!("{checkout}/target/debug/.cargo-build-lock");
        checkouts.write(&path, "");
        File::open(checkouts.0.join(path)).expect("the file")
    };
    let building_in = format!("something builds in {}", checkouts.0.display());
    let build = lock_of("first");
    build.lock().expect("a lock that nothing has");
    assert_refused(to_second(), &[&building_in, "/first/target: "]);
    drop(build);
    let copy = lock_of("second");
    copy.lock_shared().expect("a lock that nothing has");
    assert_refused(to_second(), &[&building_in, "/second/target: "]);
    drop(copy);
    assert!(!checkouts.0.join("second/target/debug/build").exists());

    // Two copies from one checkout may run at once.
    let another = lock_of("first");
    another.lock_shared().expect("a lock that nothing has");
    printed(to_second()).expect("a copy");
}
