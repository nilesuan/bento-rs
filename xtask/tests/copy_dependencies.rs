//! `cargo xtask copy-dependencies`, on real checkouts of a small project: the
//! second compiles no dependency again, and never takes what the first
//! compiled of its own files for its own.
#![cfg(unix)]

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, TryLockError},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant, SystemTime},
};

use tempfile::TempDir;

/// The registry's packages in the test's project that hold nothing of the
/// checkout that compiled them. `keeps-its-path` and `reads-its-user` do.
const COPIED: [&str; 4] = ["fetched", "replaced", "uses-fetched", "uses-patched"];

/// A folder of a test's own: `crates-io/`, whose crates stand for those of
/// crates.io, and checkouts of one project beside it. It is with the system's
/// temporary files, and not here, since Cargo reads the settings of each folder
/// above, and the developer's own are in their home.
struct Checkouts {
    folder: PathBuf,
    _gone_when_dropped: TempDir,
}

impl Checkouts {
    fn new(checkouts: &[&str]) -> Self {
        // Rustc, Rust's `{:?}` and Cargo's directives each write one of these
        // characters in a way of their own, or give it a meaning.
        let folder = tempfile::Builder::new().prefix("a \"b\" = c").tempdir();
        let folder = folder.expect("a folder");
        let this = Self {
            folder: folder.path().canonicalize().expect("the folder"),
            _gone_when_dropped: folder,
        };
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
        this.build_script(
            "fetched",
            r#"{
                println!("cargo::rustc-link-search=native={}", std::env::var("OUT_DIR").unwrap());
                "pub const TEXT: &str = \"fetched\";"
            }"#,
        );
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
        // Each is a repository of its own, in a folder that is in another.
        for repository in checkouts.iter().chain(&[""]) {
            fs::create_dir(this.folder.join(repository).join(".git")).expect("a folder");
        }
        this
    }

    /// Writes a checkout whose own code, `app`, `patched` and `replaced`, says
    /// its name.
    fn checkout(&self, name: &str) {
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
            &format!("build.build-dir = {folder:?}"),
        );
    }

    /// The full path of `path`.
    fn full(&self, path: &str) -> String {
        self.folder.join(path).display().to_string()
    }

    /// Makes `link` lead to `path`, which is a path from there.
    fn link(&self, path: &str, link: &str) {
        symlink(path, self.folder.join(link)).expect("a link");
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
        let path = self.folder.join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("create the folder");
        fs::write(&path, text).expect("write the file");
        File::options()
            .write(true)
            .open(&path)
            .expect("the file")
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800))
            .expect("date the file");
    }

    /// `program`, to run in `checkout`, without what Cargo, Git and CI set for
    /// this test, such as a folder to build in, nor the developer's own
    /// settings.
    fn command(&self, checkout: &str, program: &str, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command.args(args).current_dir(self.folder.join(checkout));
        for (name, _) in std::env::vars_os() {
            let set_for_this_test = ["CARGO_", "GIT_"];
            if set_for_this_test.map(|start| name.to_string_lossy().starts_with(start))
                != [false; 2]
            {
                command.env_remove(name);
            }
        }
        command.env("CARGO_HOME", self.folder.join("home"));
        command.env("CARGO_TERM_COLOR", "never");
        command.env("GIT_CONFIG_GLOBAL", "/dev/null");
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

    /// `cargo xtask copy-dependencies`, from one checkout to another. Cargo
    /// names the first to the `xtask` that it starts there.
    fn copy(&self, from: &str, to: &str) -> Command {
        let copy = ["copy-dependencies", &format!("../{to}")];
        let mut command = self.command(from, env!("CARGO_BIN_EXE_xtask"), &copy);
        command.env("CARGO_MANIFEST_DIR", self.folder.join(from).join("xtask"));
        command
    }

    /// The file that Cargo locks while it builds in `checkout`.
    fn lock(&self, checkout: &str) -> File {
        let path = format!("{checkout}/target/debug/.cargo-build-lock");
        File::open(self.folder.join(path)).expect("the file")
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
        let root = self.folder.join(checkout).join("target/debug/build");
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

/// A program that ends with the test, also when that fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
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
    let checkouts = Checkouts::new(&["first", "second", "third", "fourth"]);
    // As an editor builds that was opened by a path with a link.
    checkouts.link("first", "link");
    let run = ["run", "--manifest-path", "../link/Cargo.toml"];
    assert_eq!(checkouts.cargo("first", &run).0, "first first registry\n");
    if !cargo_is_1_100_or_later() {
        assert_refused(
            checkouts.copy("first", "second"),
            &["with Cargo 1.100 or later"],
        );
        return;
    }
    // What a copy that was stopped leaves, and a build that compiled nothing.
    checkouts.write("second/target/debug/copying/half", "");
    fs::create_dir(checkouts.folder.join("second/target/debug/build")).expect("a folder");
    let mut expected = checkouts.compiled("first");
    expected.retain(|package, _| COPIED.contains(&package.as_str()));
    assert_eq!(expected.len(), COPIED.len());
    for to in ["second", "third"] {
        let copied = printed(checkouts.copy("first", to)).expect("a copy");
        assert!(copied.starts_with("dependencies: 4 copied to "), "{copied}");
        assert_eq!(copied.lines().count(), 1, "{copied}");
        assert_eq!(checkouts.compiled(to), expected);
        // What rustc and the build scripts noted is as if they ran there.
        let build = checkouts.folder.join(to).join("target/debug/build");
        let mut notes = String::new();
        for (package, files) in &expected {
            for file in files.keys() {
                let is_of_rustc = file.extension() == Some("d".as_ref());
                if is_of_rustc || file.ends_with("run/stdout") || file.ends_with("run/root-output")
                {
                    notes += &fs::read_to_string(build.join(package).join(file)).expect("a note");
                }
            }
        }
        assert!(!notes.contains("/link/"), "{notes}");
        assert!(!notes.contains("/first/"), "{notes}");
        let fetched = build.join("fetched").display().to_string();
        assert!(notes.contains(&format!("native={fetched}/")), "{notes}");
    }
    let tag = fs::read_to_string(checkouts.folder.join("third/target/CACHEDIR.TAG"));
    let tag = tag.expect("the tag that Cargo gives a build folder");
    assert!(tag.starts_with("Signature: 8a477f597d28d172789f06886806bc55"));

    // A copy needs nothing of the checkout that it came from.
    fs::remove_dir_all(checkouts.folder.join("first")).expect("remove the first");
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
    // And it is as good as the first to copy from.
    let copied = printed(checkouts.copy("second", "fourth")).expect("a copy");
    assert!(copied.starts_with("dependencies: 4 copied to "), "{copied}");
    assert_eq!(
        checkouts.cargo("fourth", &["run"]),
        (
            "fourth fourth registry\n".to_owned(),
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
        let checkouts = Checkouts::new(&["first", "second"]);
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
    let checkouts = Checkouts::new(&["first", "second"]);
    checkouts.cargo("second", &["build", "-p", "fetched"]);
    checkouts.cargo("first", &["build"]);
    let before = checkouts.compiled("second");
    let compiled_already = [
        "something is compiled in ",
        "/second/target/debug/build already",
        "from the checkout that you are in, ",
        "/first, to ",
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
    let checkouts = Checkouts::new(&[]);
    // The checkouts are folders of a worktree, whose Git folder is another's.
    for git in [
        "init -q main",
        "-C main -c user.name=a -c user.email=a commit -q --allow-empty -m one",
        "-C main worktree add -q --detach ../repository",
    ] {
        let git: Vec<_> = git.split(' ').collect();
        printed(checkouts.command("", "git", &git)).expect("git");
    }
    checkouts.checkout("repository/first");
    checkouts.checkout("repository/second");
    checkouts.write("repository/notes.txt", "");
    // The first builds outside, where the path of what it compiled is not its
    // own, and each of the two has a link.
    checkouts.build_in("repository/first", "../../link-to-build");
    checkouts.link("build", "link-to-build");
    checkouts.link("repository/first", "link-to-first");
    // A link in the checkout may lead elsewhere in each.
    checkouts.link("../../crates-io", "repository/first/vendor");
    let [first, first_link, build, build_link, git, notes, shared] = [
        "repository/first",
        "link-to-first",
        "build",
        "link-to-build",
        "main/.git",
        "repository/notes.txt",
        "crates-io/fetched/src/lib.rs",
    ]
    .map(|path| checkouts.full(path));
    let way = "debug/build/fetched/4567";
    let out = format!("{build}/{way}/out");
    let up_to_first = format!("{out}/../../../../../../repository/first");
    checkouts.write(&format!("build/{way}/out/text.rs"), "");
    checkouts.write("build/debug/build/text.rs", "");
    checkouts.write("build/debug/build/out/x64/libtext.a", "");
    // What a C compiler noted is not rustc's, and what it compiled not text.
    checkouts.write(&format!("build/{way}/out/text.d"), "text.h:\n");
    fs::write(format!("{out}/text.o"), [0xff]).expect("a file");

    let copy = || printed(checkouts.copy("repository/first", "second"));
    let copies = |text: &str| {
        let copied = copy().expect(text);
        assert!(copied.starts_with("dependencies: 1 copied to "), "{copied}");
        assert!(!copied.contains("left out: "), "{copied}");
        let to = checkouts.folder.join("repository/second/target");
        let ways = fs::read_dir(to.join("debug/build/fetched")).expect("the package");
        let ways = ways.map(|way| way.expect("a folder").file_name().display().to_string());
        let ways: BTreeSet<_> = ways.collect();
        fs::remove_dir_all(to).expect("remove the copy");
        ways
    };
    let refuses = |text: &str, expected: &str| {
        let error = copy().expect_err(text);
        assert!(error.contains(expected), "{error}");
    };
    let leaves_out = "nothing that another checkout can use is compiled in ";
    let source = |path: &str| format!("{}:\n", path.replace(' ', "\\ "));
    let read = "build/debug/build/fetched/0123/out/fetched.d".to_owned();
    let given = format!("build/{way}/run/root-output");
    let told = format!("build/{way}/run/stdout");
    let wrote = format!("build/{way}/out/cmake/cache.txt");
    checkouts.write(&read, &source(&shared));
    checkouts.write(&given, &out);
    checkouts.write(&told, "");
    // One that nothing here changes: the package is copied without it or not at
    // all.
    let other = "build/debug/build/fetched/3210/out/fetched.d";
    checkouts.write(other, &source(&shared));
    let each_way = set(["0123", "3210", "4567"]);
    assert_eq!(copies("nothing that leads back"), each_way);
    for (file, leads_back, does_not) in [
        // The files that rustc read, and the variables. A path from the
        // workspace's root is of a package that Cargo knows by it.
        (&read, source("patched/src/lib.rs"), source(&shared)),
        (&read, source("vendor/fetched/src/lib.rs"), source(&shared)),
        (
            &read,
            source(&format!("{first}/name.txt")),
            source(&format!("{out}/text.rs")),
        ),
        (
            &read,
            source(&format!("{first_link}/vendor/fetched/src/lib.rs")),
            source(&shared),
        ),
        (
            &read,
            source(&format!("{up_to_first}/name.txt")),
            source(&shared),
        ),
        (
            &read,
            source(&format!("{build}/debug/build/text.rs")),
            source(&shared),
        ),
        (
            &read,
            source(&format!("{first_link}/gone.rs")),
            source(&shared),
        ),
        (
            &read,
            format!("{}\n# env-dep:PWD={first_link}\n", source(&shared)),
            format!("{}\n# env-dep:OUT_DIR={out}:\n", source(&shared)),
        ),
        // What the script told Cargo.
        (
            &told,
            format!("cargo:rerun-if-changed={first_link}/gone.txt\n"),
            format!("cargo:rerun-if-changed={out}/gone.txt\n"),
        ),
        (
            &told,
            format!("cargo::rustc-flags=-L {shared} -L {git} -l static=name\n"),
            format!("cargo::rustc-flags=-L {shared} -L {out} -l static=name\n"),
        ),
        (
            &told,
            format!("cargo::rustc-link-arg=-Wl,-rpath,{build_link},-z,now\n"),
            format!("cargo::rustc-link-arg=-Wl,-rpath,{out}/../out,-z,now\n"),
        ),
        (
            &told,
            format!("cargo::rerun-if-changed={notes}\n"),
            format!("cargo::rerun-if-changed={shared}\n"),
        ),
        // Beside the packages, where `v8`'s script, for one, puts a library: it
        // goes three folders up from its own.
        (
            &told,
            format!("cargo::rustc-link-arg={build}/debug/build/out/x64/libtext.a\n"),
            format!("cargo::rustc-link-arg={out}/text.o\n"),
        ),
        (
            &told,
            format!("cargo::rustc-link-search=native={build}/debug/build\n"),
            format!("cargo::rustc-link-search=native={out}\n"),
        ),
        // What it wrote, by the real path or by the one that Cargo gave it.
        (&wrote, format!("{first}/lib"), "lib".to_owned()),
        (&wrote, format!("{build}/lib"), shared.clone()),
    ] {
        checkouts.write(file, &leads_back);
        refuses(&leads_back, leaves_out);
        checkouts.write(file, &does_not);
        assert_eq!(copies(&does_not), each_way);
    }
    for (link, build) in [
        (&build_link, &build_link),
        (&first_link, &format!("{first_link}/../../build")),
    ] {
        checkouts.write(&given, &format!("{build}/{way}/out"));
        checkouts.write(&wrote, &format!("{link}/lib"));
        refuses(link, leaves_out);
        checkouts.write(&wrote, "");
        copies(link);
    }
    checkouts.link("cmake", &format!("build/{way}/out/link"));
    refuses("a link", leaves_out);
    fs::remove_file(checkouts.folder.join(format!("build/{way}/out/link"))).expect("the link");

    // Git keeps a repository outside for a submodule, and where a link leads.
    let leaves_out_head = |git: &str| {
        checkouts.write(&format!("{git}/HEAD"), "");
        let head = checkouts.full(&format!("{git}/HEAD"));
        checkouts.write(&told, &format!("cargo::rerun-if-changed={head}\n"));
        refuses(git, leaves_out);
    };
    let dot_git = checkouts.folder.join("repository/.git");
    checkouts.write("repository/.git", "gitdir: ../main/.git/modules/a\n");
    leaves_out_head("main/.git/modules/a");
    fs::remove_file(&dot_git).expect("remove the file");
    checkouts.link("../git", "repository/.git");
    leaves_out_head("git");
    fs::remove_file(&dot_git).expect("remove the link");
    leaves_out_head("repository/.git");
    checkouts.write(&told, "");

    // Cargo deletes the source of a version that nothing has used for a month,
    // and keeps what it compiled of it beside the version in use.
    let gone = source(&shared) + &source(&checkouts.full("gone.rs"));
    checkouts.write(&read, &gone);
    assert_eq!(copies("the version in use"), set(["3210", "4567"]));
    checkouts.write(other, &gone);
    refuses("no version in use", leaves_out);
    checkouts.write(other, &source(&shared));
    // After a month without a build, that is so of nearly every package. Each
    // is left out without a word where its source is not one that `cargo
    // fetch` puts back (`counts_each_version_left_out_that_cargo_fetch_brings_back`).
    checkouts.write("build/debug/build/unused/0123/out/unused.d", &gone);
    assert_eq!(
        copies("the package that is not gone"),
        set(["3210", "4567"])
    );
    fs::remove_dir_all(checkouts.folder.join("build/debug/build/unused")).expect("the folder");

    // Neither what a build that stopped left, nor what another program did, is
    // in the way.
    for folder in ["89ab/run", "89ab/out", "cdef/fingerprint"] {
        let folder = format!("build/debug/build/fetched/{folder}");
        fs::create_dir_all(checkouts.folder.join(folder)).expect("a folder");
    }
    checkouts.write("build/debug/build/.DS_Store", "");
    copies("what is not a build");
    // Nor is a build script that removed the folder that Cargo gave it. A link
    // in its place may lead to the checkout.
    fs::remove_dir_all(&out).expect("remove the folder");
    copies("no folder");
    symlink(&first, &out).expect("a link");
    refuses("a link in its place", leaves_out);

    // The checkout or its build folder has moved, or is a copy of another's.
    for elsewhere in [
        "moved/debug/build/fetched/4567",
        "build/debug/build/fetched/89ab",
    ] {
        let elsewhere = checkouts.full(elsewhere) + "/out";
        checkouts.write(&given, &elsewhere);
        refuses(
            &elsewhere,
            "was compiled elsewhere: a build script ran for ",
        );
    }
}

/// Cargo deletes the source of a version that nothing has used for a month,
/// and keeps what it compiled of it. The command counts each version that it
/// leaves out and whose source `cargo fetch` puts back, since `Cargo.lock`
/// names it, and no other: so the line goes once its advice is followed.
#[test]
fn counts_each_version_left_out_that_cargo_fetch_brings_back() {
    /// How the command finds Cargo's home.
    #[derive(Clone, Copy, Debug)]
    enum Home {
        /// `CARGO_HOME`, as rustup sets it.
        Set,
        /// None: Cargo's default, `.cargo` in `HOME`.
        Unset,
        /// An empty `CARGO_HOME`, which Cargo takes for none.
        Empty,
        /// A `CARGO_HOME` that is relative to where the command runs.
        Relative,
    }

    let checkouts = Checkouts::new(&["first", "second"]);
    // Cargo's home is a link, which rustc may have named either way.
    let user = checkouts.folder.join("user");
    fs::create_dir(&user).expect("a user's home");
    fs::create_dir(checkouts.folder.join("cargo-home")).expect("Cargo's home");
    checkouts.link("../cargo-home", "user/.cargo");
    let index = "registry/src/index.crates.io-1949cf8c6b5b557f";
    let registry = format!("user/.cargo/{index}");
    let git = "user/.cargo/git/checkouts/tools-0123456789abcdef";
    let lock = r#"# This file is automatically @generated by Cargo.
# It is not intended for manual editing.
version = 4

[[package]]
name = "app"
version = "1.0.0"
dependencies = [
 "elsewhere",
 "fetched 0.9.0",
 "fetched 1.0.0",
 "moved",
 "retired",
 "swapped",
 "tool",
 "tool-macros",
 "unused",
]

[[package]]
name = "elsewhere"
version = "1.0.0"

[[package]]
name = "fetched"
version = "0.9.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "1111111111111111111111111111111111111111111111111111111111111111"

[[package]]
name = "fetched"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "2222222222222222222222222222222222222222222222222222222222222222"

[[package]]
name = "moved"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "3333333333333333333333333333333333333333333333333333333333333333"

[[package]]
name = "retired"
version = "0.1.0"
source = "git+https://example.com/retired#fedcba9876543210fedcba9876543210fedcba98"

[[package]]
name = "swapped"
version = "1.0.0"
source = "git+https://example.com/tools?branch=main#89abcde0123456789abcdef0123456789abcdef0"

[[package]]
name = "tool"
version = "0.1.0"
source = "git+https://example.com/tools?branch=main#89abcde0123456789abcdef0123456789abcdef0"

[[package]]
name = "tool-macros"
version = "0.1.0"
source = "git+https://example.com/tools?branch=main#89abcde0123456789abcdef0123456789abcdef0"

[[package]]
name = "unused"
version = "2.0.0"
source = "sparse+https://index.crates.io/"
checksum = "4444444444444444444444444444444444444444444444444444444444444444"
"#;
    let unused_patch = r#"
[[patch.unused]]
name = "dropped"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;
    // Each way that a package was compiled, and the folder of the source that
    // rustc read for it.
    let fetched = format!("{registry}/fetched-0.9.0");
    let unused = format!("cargo-home/{index}/unused-2.0.0");
    let tool = format!("{git}/89abcde");
    let macros = format!("{tool}/macros");
    for (package, way, source) in [
        // The version in use, which is there.
        ("fetched", "0123", format!("{registry}/fetched-1.0.0")),
        // An older one that a member of the workspace uses, compiled two ways.
        ("fetched", "3210", fetched.clone()),
        ("fetched", "4567", fetched.clone()),
        ("unused", "0123", unused.clone()),
        // Two packages of one repository, at one commit.
        ("tool", "0123", tool.clone()),
        ("tool-macros", "0123", macros.clone()),
        // What `cargo fetch` does not put back: a commit that `Cargo.lock` no
        // longer names, a version that it names from git alone, a patch that
        // nothing uses, a folder outside the checkout that was deleted, and a
        // source in another home.
        ("retired", "0123", format!("{git}/7654321")),
        ("swapped", "0123", format!("{registry}/swapped-1.0.0")),
        ("dropped", "0123", format!("{registry}/dropped-1.0.0")),
        ("elsewhere", "0123", "elsewhere".to_owned()),
        ("moved", "0123", format!("old-home/{index}/moved-1.0.0")),
    ] {
        let read = checkouts.full(&format!("{source}/src/lib.rs"));
        checkouts.write(
            &format!("first/target/debug/build/{package}/{way}/out/{package}.d"),
            &format!("{}:\n", read.replace(' ', "\\ ")),
        );
    }
    checkouts.write(&format!("{registry}/fetched-1.0.0/src/lib.rs"), "");
    let copy = |home: Home| {
        let mut command = checkouts.copy("first", "second");
        match home {
            Home::Set => command.env("CARGO_HOME", user.join(".cargo")),
            Home::Unset => command.env_remove("CARGO_HOME").env("HOME", &user),
            Home::Empty => command.env("CARGO_HOME", "").env("HOME", &user),
            // From a folder beside the checkouts, which `../second` names too.
            Home::Relative => command.env("CARGO_HOME", ".cargo").current_dir(&user),
        };
        let copied = printed(command).expect("a copy");
        fs::remove_dir_all(checkouts.folder.join("second/target")).expect("remove the copy");
        copied
    };

    // Whether `Cargo.lock` ends with a patch or with a package, and however the
    // command finds Cargo's home.
    for (lock, home) in [
        (lock.to_owned() + unused_patch, Home::Set),
        (lock.to_owned(), Home::Set),
        (lock.to_owned(), Home::Unset),
        (lock.to_owned(), Home::Empty),
        (lock.to_owned(), Home::Relative),
    ] {
        checkouts.write("first/Cargo.lock", &lock);
        let copied = copy(home);
        for expected in [
            "dependencies: 1 copied to ",
            "\nleft out: 4 versions that `Cargo.lock` names, whose source is gone, since ",
            "Run `cargo fetch` here, `cargo clean` in ../second, and then this again.\n",
        ] {
            assert!(
                copied.contains(expected),
                "{home:?}: no {expected:?} in {copied}"
            );
        }
    }

    // What `cargo fetch` puts back.
    for source in [&fetched, &unused, &tool, &macros] {
        checkouts.write(&format!("{source}/src/lib.rs"), "");
    }
    let copied = copy(Home::Set);
    assert!(copied.starts_with("dependencies: 4 copied to "), "{copied}");
    assert_eq!(copied.lines().count(), 1, "{copied}");

    // One version.
    fs::remove_dir_all(checkouts.folder.join(&fetched)).expect("remove a source");
    let copied = copy(Home::Set);
    let one = "\nleft out: 1 version that `Cargo.lock` names, whose source is gone, since ";
    assert!(copied.starts_with("dependencies: 4 copied to "), "{copied}");
    assert!(copied.contains(one), "{copied}");
}

#[test]
fn says_why_it_copies_nothing() {
    let checkouts = Checkouts::new(&["first", "second"]);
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
    assert!(!checkouts.folder.join("second/target").exists());

    let one_checkout = ["this copies from the checkout that you are in, "];
    assert_refused(checkouts.copy("first", "first/app"), &one_checkout);
    let one_folder = ["build in one folder", "unset CARGO_TARGET_DIR"];
    let mut command = to_second();
    for name in ["CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"] {
        command.env(name, checkouts.folder.join("shared"));
    }
    assert_refused(command, &one_folder);

    let compiled = "first/target/debug/build/fetched/0123/out";
    let source = checkouts.full("crates-io/fetched/src/lib.rs");
    checkouts.write(
        &format!("{compiled}/fetched.d"),
        &format!("{}:\n", source.replace(' ', "\\ ")),
    );
    checkouts.link("../first/target", "second/target");
    assert_refused(to_second(), &one_folder);
    fs::remove_file(checkouts.folder.join("second/target")).expect("remove the link");

    // A copy that fails names the file, and leaves nothing.
    checkouts.link("gone", &format!("{compiled}/link"));
    assert_refused(to_second(), &["could not copy ", "/0123/out/link to "]);
    let left = fs::read_dir(checkouts.folder.join("second/target/debug")).expect("the folder");
    assert_eq!(left.count(), 1, "more than Cargo's lock");
    fs::remove_file(checkouts.folder.join(compiled).join("link")).expect("remove the link");

    let building_in = "something builds in ";
    let build = checkouts.lock("first");
    build.lock().expect("a lock that nothing has");
    assert_refused(to_second(), &[building_in, "/first/target: "]);
    drop(build);
    let copy = checkouts.lock("second");
    copy.lock_shared().expect("a lock that nothing has");
    assert_refused(to_second(), &[building_in, "/second/target: "]);
    drop(copy);
    assert!(!checkouts.folder.join("second/target/debug/build").exists());

    // Two copies from one checkout may run at once.
    let another = checkouts.lock("first");
    another.lock_shared().expect("a lock that nothing has");
    printed(to_second()).expect("a copy");
}

#[test]
fn nothing_builds_beside_a_copy_nor_finds_half_of_it() {
    let checkouts = Checkouts::new(&["first", "second"]);
    if cargo_is_1_100_or_later() {
        // A build and a copy exclude each other: a build has the lock that a
        // copy takes.
        checkouts.build_script(
            "fetched",
            r#"{
                let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
                let lock = out.ancestors().nth(4).unwrap().join(".cargo-build-lock");
                let lock = std::fs::File::open(lock).unwrap().try_lock_shared();
                assert!(matches!(lock, Err(std::fs::TryLockError::WouldBlock)), "{lock:?}");
                ""
            }"#,
        );
        checkouts.cargo("first", &["build", "-p", "fetched"]);
    }

    let compiled = "first/target/debug/build/fetched/0123/out";
    let source = checkouts.full("crates-io/fetched/src/lib.rs");
    checkouts.write(
        &format!("{compiled}/fetched.d"),
        &format!("{}:\n", source.replace(' ', "\\ ")),
    );
    // The copy waits here for what never comes.
    let pipe = checkouts.full(&format!("{compiled}/pipe"));
    printed(checkouts.command("", "mkfifo", &[&pipe])).expect("a pipe");
    let copy = checkouts.copy("first", "second").spawn();
    let _copy = Running(copy.expect("xtask runs"));

    let to = checkouts.folder.join("second/target/debug");
    let [copying, build] = ["copying", "build"].map(|folder| to.join(folder));
    let started = Instant::now();
    while !copying.exists() && !build.exists() {
        assert!(started.elapsed() < Duration::from_secs(60), "no copy");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!build.exists(), "Cargo can find half of the copy");
    for checkout in ["first", "second"] {
        let lock = checkouts.lock(checkout).try_lock();
        assert!(
            matches!(lock, Err(TryLockError::WouldBlock)),
            "{checkout}: {lock:?}"
        );
    }
}
