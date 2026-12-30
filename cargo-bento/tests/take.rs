//! `cargo bento take`, run as a person runs it, in a project on a small
//! repository that stands in for Bento's.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use tempfile::TempDir;
use toml_edit::{Document, Item};

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// What a package in a folder says of its files, for Cargo to compare none.
const NO_SUMS: &str = "{\"files\":{}}";

/// The project's name, which no file of the repository holds.
const NAME: &str = "zephyr";

/// The repository's files: a package that another one uses, which a program
/// uses, and what makes a project of that program.
const FILES: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        r#"[workspace]
members = ["framework", "shared/kernel"]
resolver = "3"

[workspace.package]
version = "9.8.7"
edition = "2024"
publish = false

[workspace.dependencies]
framework = { package = "bento-framework", path = "framework" }
kernel = { package = "bento-kernel", path = "shared/kernel" }

[workspace.lints.rust]
unsafe_code = "forbid"
"#,
    ),
    (
        "Cargo.lock",
        r#"version = 4

[[package]]
name = "bento-framework"
version = "9.8.7"
dependencies = ["bento-kernel"]

[[package]]
name = "bento-kernel"
version = "9.8.7"
dependencies = ["helper"]

[[package]]
name = "helper"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#,
    ),
    (".gitignore", "/target\n"),
    ("LICENSE", "Keep this.\n"),
    ("docs/why.md", "# Why\n"),
    (
        "framework/UPGRADE.md",
        "# Upgrade\n\n## 9.8.7\n\nOne deploy takes a project here from 9.8.0 or later.\n\n\
         Nothing to do.\n",
    ),
    (
        "framework/Cargo.toml",
        r#"[package]
name = "bento-framework"
version.workspace = true
edition.workspace = true
publish.workspace = true

[lib]
name = "framework"

[dependencies]
kernel.workspace = true

[lints]
workspace = true
"#,
    ),
    (
        "framework/src/lib.rs",
        "pub fn says() -> String {\n    format!(\"The kernel says {}.\", kernel::word())\n}\n",
    ),
    (
        "shared/kernel/Cargo.toml",
        r#"[package]
name = "bento-kernel"
version.workspace = true
edition.workspace = true
publish.workspace = true

# What code calls it.
[lib]
name = "kernel"

[features]
testing = []

[dev-dependencies]
helper = "1"

[lints]
workspace = true
"#,
    ),
    (
        "shared/kernel/src/lib.rs",
        "pub fn word() -> &'static str {\n    \"theirs\"\n}\n",
    ),
    (
        "shared/kernel/README.md",
        "[Why](../../docs/why.md) it is here.\n",
    ),
    ("shared/kernel/AGENTS.md", "Rules of the repository.\n"),
    (
        "server/Cargo.toml",
        r#"[package]
name = "server"
version = "0.1.0"
edition = "2024"

[[bin]]
name = "bento"
path = "main.rs"

[dependencies]
framework.workspace = true
"#,
    ),
    (
        "server/main.rs",
        "fn main() {\n    println!(\"{}\", framework::says());\n}\n",
    ),
    (
        "cargo-bento/template/recipe.toml",
        "format = 1\ntaken = [\".gitignore\", \"server\"]\n",
    ),
    (
        "cargo-bento/template/Cargo.toml.tmpl",
        r#"[workspace]
members = [
    "server",
]
resolver = "3"

[workspace.dependencies]
framework = {{package bento-framework}}

# How it was made.
[workspace.metadata.bento]
release = "{{version}}"
{{note}}
answers = { name = "{{name}}", example = {{example}} }

{{tables workspace.lints}}
"#,
    ),
];

/// That repository, at its one release, and a project on it.
struct World {
    here: TempDir,
}

impl World {
    /// With a project that `options` say where to take the release from,
    /// where `{commit}` stands for its commit.
    fn new(options: &[&str]) -> Self {
        let this = Self {
            here: tempfile::tempdir().expect("a temporary folder"),
        };
        let origin = this.path("bento-rs");
        for (path, text) in FILES {
            write(&origin.join(path), text);
        }
        let instead = format!(
            "[url \"file://{}\"]\n\tinsteadOf = {REPOSITORY}\n\
             [user]\n\tname = A\n\temail = a@example.com\n",
            origin.display()
        );
        write(&this.path("gitconfig"), &instead);
        this.git(&origin, &["init", "--quiet"]);
        this.commit(&origin);
        this.git(&origin, &["tag", "v9.8.7"]);
        let commit = this.git(&origin, &["rev-parse", "HEAD"]);
        this.stand_in_for_crates_io();
        this.publish("9.8.7");

        let options = options
            .iter()
            .map(|word| word.replace("{commit}", commit.trim()));
        let words: Vec<String> = ["new", NAME]
            .map(str::to_owned)
            .into_iter()
            .chain(options)
            .collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        said(&this.run(this.here.path(), &words));
        this
    }

    /// Puts the release `version`, which the repository is at, into a folder
    /// that stands in for crates.io, as Cargo publishes it: what a package
    /// takes from its workspace is written out in a manifest of Cargo's own,
    /// and the command's package holds the files that a project is made of.
    fn publish(&self, version: &str) {
        let published = |manifest: &str| {
            let kernel =
                format!("kernel = {{ package = \"bento-kernel\", version = \"={version}\" }}");
            manifest
                .replace(
                    "version.workspace = true",
                    &format!("version = \"{version}\""),
                )
                .replace("edition.workspace = true", "edition = \"2024\"")
                .replace("publish.workspace = true\n", "")
                .replace("kernel.workspace = true", &kernel)
                .replace("[lints]\nworkspace = true\n", "")
        };
        let origin = self.path("bento-rs");
        // Each package has a folder of its own right below it.
        let folder = |package: &str| self.path(&format!("registry/{package}-{version}"));
        let files = self.git(&origin, &["ls-files"]);
        for path in files.lines() {
            let text = fs::read_to_string(origin.join(path)).expect(path);
            let mut held = format!("repository/{path}");
            if path.ends_with("Cargo.toml") {
                held.push_str(".packed");
            }
            write(&folder("command").join(held), &text);
            for (package, place) in [("framework", "framework/"), ("kernel", "shared/kernel/")] {
                match path.strip_prefix(place) {
                    Some("Cargo.toml") => {
                        write(&folder(package).join("Cargo.toml"), &published(&text));
                        write(&folder(package).join("Cargo.toml.orig"), &text);
                    }
                    Some(path) => write(&folder(package).join(path), &text),
                    None => {}
                }
            }
        }
        write(&folder("command").join("repository.txt"), &files);
        let command = format!(
            "[package]\nname = \"cargo-bento\"\nversion = \"{version}\"\nedition = \"2024\"\n"
        );
        write(&folder("command").join("Cargo.toml"), &command);
        write(&folder("command").join("src/lib.rs"), "");
        for package in ["framework", "kernel", "command"] {
            write(&folder(package).join(".cargo-checksum.json"), NO_SUMS);
        }
    }

    /// Has Cargo take that folder for crates.io, which has two versions of what
    /// the tests of a package use: the one that Bento was tested with, and a
    /// newer one.
    fn stand_in_for_crates_io(&self) {
        for version in ["1.0.0", "1.1.0"] {
            let helper = self.path(&format!("registry/helper-{version}"));
            let manifest = format!("[package]\nname = \"helper\"\nversion = \"{version}\"\n");
            write(&helper.join("Cargo.toml"), &manifest);
            write(&helper.join("src/lib.rs"), "");
            write(&helper.join(".cargo-checksum.json"), NO_SUMS);
        }
        write(
            &self.path(".cargo/config.toml"),
            "[source.crates-io]\nreplace-with = \"here\"\n\n\
             [source.here]\ndirectory = \"registry\"\n",
        );
    }

    fn path(&self, path: &str) -> PathBuf {
        self.here.path().join(path)
    }

    fn project(&self, path: &str) -> PathBuf {
        self.path(NAME).join(path)
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.project(path)).expect(path)
    }

    /// `program` in `folder`, with the settings that have it find the
    /// repository, and a home of its own for Cargo.
    fn command(&self, program: &str, folder: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(folder)
            .env("CARGO_HOME", self.path("cargo"))
            .env("CARGO_TARGET_DIR", self.path("target"))
            .env("CARGO_NET_OFFLINE", "false")
            .env("CARGO_NET_GIT_FETCH_WITH_CLI", "true")
            .env("GIT_CONFIG_GLOBAL", self.path("gitconfig"));
        command
    }

    fn run(&self, folder: &Path, words: &[&str]) -> Output {
        let mut command = self.command(env!("CARGO_BIN_EXE_cargo-bento"), folder);
        command.arg("bento").args(words);
        command.output().expect("run cargo-bento")
    }

    /// What `cargo bento take <package>` says in the project, and whether it
    /// did it.
    fn take(&self, package: &str) -> Result<String, String> {
        // From any folder of the project.
        let output = self.run(&self.project("server"), &["take", package]);
        if output.status.success() {
            Ok(said(&output))
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }

    fn git(&self, folder: &Path, words: &[&str]) -> String {
        let mut git = checks::git_command(folder);
        git.env("GIT_CONFIG_GLOBAL", self.path("gitconfig"));
        said(&git.args(words).output().expect("run git"))
    }

    fn commit(&self, folder: &Path) {
        self.git(folder, &["add", "."]);
        self.git(folder, &["commit", "--quiet", "--message", "It"]);
    }

    /// What the project's program prints, once Cargo compiled it with the
    /// lockfile as it is.
    fn program(&self) -> String {
        let mut cargo = self.command(env!("CARGO"), &self.project(""));
        cargo.args(["run", "--quiet", "--locked", "--package", "server"]);
        said(&cargo.output().expect("run cargo"))
    }

    /// Where the project's lockfile says that each `package` of that name is
    /// from.
    fn sources(&self, package: &str) -> Vec<Option<String>> {
        let lockfile = Document::parse(self.read("Cargo.lock")).expect("a lockfile");
        let packages = lockfile.get("package").and_then(Item::as_array_of_tables);
        let packages = packages.expect("packages");
        packages
            .iter()
            .filter(|it| it.get("name").and_then(Item::as_str) == Some(package))
            .map(|it| it.get("source")?.as_str().map(str::to_owned))
            .collect()
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a folder")).expect("make the folder");
    fs::write(path, text).expect("write the file");
}

/// What a run printed, once it is known to have succeeded.
fn said(output: &Output) -> String {
    let printed = String::from_utf8_lossy(&output.stdout);
    let warned = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{printed}{warned}");
    printed.into_owned()
}

/// A project takes a package over that another of Bento's uses: from then on
/// the program is built from the copy, and nothing else is.
#[test]
fn a_project_takes_a_package_over_and_changes_it() {
    for (from, patched, reference) in [
        (["--tag", "v9.8.7"], format!("\"{REPOSITORY}\""), "v9.8.7"),
        (["--rev", "{commit}"], format!("\"{REPOSITORY}\""), ""),
        (["--crates-io", "9.8.7"], "crates-io".to_owned(), "v9.8.7"),
    ] {
        let world = World::new(&from);
        // What the project starts with is in no commit yet.
        let refused = world.take("bento-kernel").expect_err("changes");
        assert!(refused.contains("changes that no commit has"), "{refused}");
        world.commit(&world.project(""));
        assert_eq!(world.program(), "The kernel says theirs.\n");
        let before = world.read("Cargo.toml");
        let elsewhere = world.sources("bento-kernel");
        assert!(matches!(elsewhere.as_slice(), [Some(_)]), "{elsewhere:?}");

        let told = world.take("bento-kernel").expect("a copy");
        for part in [
            "bento-kernel is the project's own now",
            "shared/kernel",
            "cargo bento update",
        ] {
            assert!(told.contains(part), "{part}: {told}");
        }

        // The package's files, and no others: its manifest says what its own
        // workspace did, and its document leads to the release.
        let files = world.git(
            &world.project(""),
            &["ls-files", "--others", "--exclude-standard"],
        );
        assert_eq!(
            files.lines().collect::<Vec<_>>(),
            [
                "shared/kernel/Cargo.toml",
                "shared/kernel/LICENSE",
                "shared/kernel/README.md",
                "shared/kernel/src/lib.rs"
            ]
        );
        assert_eq!(
            world.read("shared/kernel/Cargo.toml"),
            r#"[package]
name = "bento-kernel"
version = "9.8.7"
edition = "2024"
publish = false

# What code calls it.
[lib]
name = "kernel"

[features]
testing = []

[dev-dependencies]
helper = "1"

[lints]
workspace = true
"#
        );
        let readme = world.read("shared/kernel/README.md");
        let address = format!("({REPOSITORY}/blob/{reference}");
        assert!(readme.contains(&address), "{readme}");

        // The project's manifest names it, and keeps the rest.
        let after = world.read("Cargo.toml");
        let added: Vec<&str> = after
            .lines()
            .filter(|line| !before.contains(line))
            .collect();
        assert!(before.lines().all(|line| after.contains(line)), "{after}");
        assert_eq!(added[0], "    \"shared/kernel\",");
        assert_eq!(
            added[added.len() - 2..],
            [
                &format!("[patch.{patched}]"),
                "bento-kernel = { path = \"shared/kernel\" }"
            ]
        );

        // What its tests alone need comes as the release was tested with it.
        let lockfile = world.read("Cargo.lock");
        assert!(
            lockfile.contains("name = \"helper\"\nversion = \"1.0.0\"\n"),
            "{lockfile}"
        );

        // Cargo knows of the copy alone, and the other package uses it.
        assert_eq!(world.sources("bento-kernel"), [None]);
        assert_eq!(world.program(), "The kernel says theirs.\n");
        world.commit(&world.project(""));
        let changed = world
            .read("shared/kernel/src/lib.rs")
            .replace("theirs", "ours");
        write(&world.project("shared/kernel/src/lib.rs"), &changed);
        assert_eq!(world.program(), "The kernel says ours.\n");
    }
}

#[test]
fn an_update_merges_the_release_into_the_copy() {
    let source = format!("git+{REPOSITORY}?tag=v9.9.0#");
    a_release_goes_into_the_copy(&["--tag", "v9.8.7"], "v9.9.0", &source);
}

/// The tags say which releases there are, and where to go is another matter.
#[test]
fn a_project_that_takes_its_packages_from_crates_io_stays_with_that() {
    a_release_goes_into_the_copy(&["--crates-io", "9.8.7"], "9.9.0", "registry+");
}

/// Bento changes a package after a project took it over, which is made as
/// `options` say: an update brings that into the copy, beside what the project
/// changed there. It is to the release `to`, whose other packages are from
/// `source`.
fn a_release_goes_into_the_copy(options: &[&str], to: &str, source: &str) {
    let world = World::new(options);
    let project = world.project("");
    world.commit(&project);
    world.take("bento-kernel").expect("a copy");
    let word = "shared/kernel/src/lib.rs";
    let ours = world.read(word).replace("theirs", "ours");
    write(&project.join(word), &ours);
    world.commit(&project);

    let origin = world.path("bento-rs");
    let edit = |path: &str, old: &str, new: &str| {
        let text = fs::read_to_string(origin.join(path)).expect(path);
        assert!(text.contains(old), "{path}: {text}");
        write(&origin.join(path), &text.replace(old, new));
    };
    edit("Cargo.toml", "9.8.7", "9.9.0");
    edit("Cargo.lock", "9.8.7", "9.9.0");
    edit(
        "shared/kernel/Cargo.toml",
        "[features]\n",
        "[features]\nmore = []\n",
    );
    edit(
        "framework/src/lib.rs",
        "says {}.\", kernel::word()",
        "says {}{}\", kernel::word(), kernel::end()",
    );
    edit(
        word,
        "    \"theirs\"\n}\n",
        "    \"theirs\"\n}\n\n/// How a sentence ends.\npub fn end() -> char {\n    '!'\n}\n",
    );
    write(&origin.join("shared/kernel/src/new.rs"), "// New.\n");
    let guide = "# Upgrade\n\n## 9.9.0\n\nOne deploy takes a project here from 9.8.7 or later.\n\n\
                 Nothing to do.\n";
    write(&origin.join("framework/UPGRADE.md"), guide);
    world.commit(&origin);
    world.git(&origin, &["tag", "v9.9.0"]);
    world.publish("9.9.0");

    let told = said(&world.run(&project, &["update"]));
    let told = told.split("What each release").next().expect("its start");
    for part in [
        &format!("zephyr is on Bento {to} now"),
        "merged with your own changes: shared/kernel/src/lib.rs\n",
        "new: shared/kernel/src/new.rs\n",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    let merged = world.read(word);
    assert!(
        merged.contains("\"ours\"") && merged.contains("pub fn end()"),
        "{merged}"
    );
    assert!(project.join("shared/kernel/src/new.rs").exists());
    let manifest = world.read("shared/kernel/Cargo.toml");
    assert!(manifest.contains("version = \"9.9.0\"") && manifest.contains("more = []"));
    assert!(
        world
            .read("shared/kernel/README.md")
            .contains("/blob/v9.9.0/docs/why.md")
    );
    assert_eq!(world.sources("bento-kernel"), [None]);
    let framework = world.sources("bento-framework");
    assert!(
        matches!(framework.as_slice(), [Some(from)] if from.starts_with(source)),
        "{framework:?}"
    );
    assert_eq!(world.program(), "The kernel says ours!\n");
}

/// A copy stands for what comes from one place: its line moves with a project
/// that goes elsewhere for Bento.
#[test]
fn a_copy_moves_with_the_project_to_another_place() {
    let world = World::new(&["--tag", "v9.8.7"]);
    let project = world.project("");
    world.commit(&project);
    world.take("bento-kernel").expect("a copy");
    let word = "shared/kernel/src/lib.rs";
    let ours = world.read(word).replace("theirs", "ours");
    write(&project.join(word), &ours);
    world.commit(&project);

    let update = || world.run(&project, &["update", "--crates-io", "9.8.7"]);
    let refused = update();
    let why = String::from_utf8_lossy(&refused.stderr);
    let table = format!("[patch.\"{REPOSITORY}\"]");
    for part in [
        "the project took over bento-kernel",
        &table,
        "Move their lines below [patch.crates-io]",
    ] {
        assert!(why.contains(part), "{part}: {why}");
    }
    assert!(!refused.status.success(), "{why}");
    assert_eq!(world.git(&project, &["status", "--porcelain"]), "");

    let manifest = world.read("Cargo.toml");
    assert!(manifest.contains(&table), "{manifest}");
    let moved = manifest.replace(&table, "[patch.crates-io]");
    write(&project.join("Cargo.toml"), &moved);
    world.commit(&project);
    said(&update());
    assert_eq!(world.sources("bento-kernel"), [None]);
    assert_eq!(world.program(), "The kernel says ours.\n");
}

/// What it does not do, it leaves no trace of.
#[test]
fn says_why_it_takes_nothing_over() {
    let world = World::new(&["--tag", "v9.8.7"]);
    let project = world.project("");
    world.commit(&project);
    let refused = |package: &str, why: &str| {
        let said = world.take(package).expect_err(why);
        assert!(said.contains(why), "{said}");
        let changes = world.git(&project, &["status", "--porcelain"]);
        assert_eq!(changes, "", "after {package}");
    };

    refused(
        "kernel",
        "Bento v9.8.7 has no package called kernel. Do you mean one of these?\n  bento-kernel\n",
    );
    refused("bento-mail", "It has\n  bento-framework\n  bento-kernel\n");

    // A folder of the project's own is where the copy would go.
    write(&project.join("shared/kernel/notes.txt"), "Mine.\n");
    world.commit(&project);
    refused(
        "bento-kernel",
        "has to be in shared/kernel, which is there already",
    );
    fs::remove_dir_all(project.join("shared")).expect("remove the folder");
    world.commit(&project);

    // Cargo cannot lock a project that asks for a crate that is not there,
    // which shows only once the copy is written.
    let member = world.read("server/Cargo.toml");
    let gone = format!("{member}\n[build-dependencies]\ngone = {{ path = \"../gone\" }}\n");
    write(&project.join("server/Cargo.toml"), &gone);
    world.commit(&project);
    refused("bento-kernel", "cargo could not");
    assert!(!project.join("shared").exists());
    write(&project.join("server/Cargo.toml"), &member);
    world.commit(&project);

    // Bento from someone else's repository beside the release's.
    let manifest = world.read("Cargo.toml");
    let fork = manifest.replace(
        REPOSITORY,
        &format!("file://{}", world.path("bento-rs").display()),
    );
    write(&project.join("Cargo.toml"), &fork);
    let mut cargo = world.command(env!("CARGO"), &project);
    said(
        &cargo
            .args(["update", "--quiet"])
            .output()
            .expect("run cargo"),
    );
    world.commit(&project);
    refused("bento-kernel", "a second bento-kernel beside the copy");
    write(&project.join("Cargo.toml"), &manifest);
    let mut cargo = world.command(env!("CARGO"), &project);
    said(
        &cargo
            .args(["update", "--quiet"])
            .output()
            .expect("run cargo"),
    );

    // A lockfile that is ahead of what the project's files are from.
    let lockfile = world.read("Cargo.lock");
    let ahead = lockfile.replace(
        "name = \"bento-framework\"\nversion = \"9.8.7\"",
        "name = \"bento-framework\"\nversion = \"9.8.8\"",
    );
    assert_ne!(ahead, lockfile);
    write(&project.join("Cargo.lock"), &ahead);
    world.commit(&project);
    refused("bento-kernel", "it uses Bento 9.8.8");
    write(&project.join("Cargo.lock"), &lockfile);
    world.commit(&project);

    // Twice.
    world.take("bento-kernel").expect("a copy");
    world.commit(&project);
    refused(
        "bento-kernel",
        "the project has bento-kernel already, in shared/kernel",
    );
}

#[test]
fn takes_one_package_by_its_name() {
    let here = tempfile::tempdir().expect("a temporary folder");
    for words in [
        &["take"][..],
        &["take", "bento-kernel", "bento-web"],
        &["take", "--all"],
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-bento"));
        let command = command.current_dir(here.path()).arg("bento").args(words);
        let refused = command.output().expect("run cargo-bento");
        let usage = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "{words:?}");
        assert!(usage.contains("take <package>"), "{words:?}: {usage}");
    }
}

/// A project on a checkout of Bento's changes the checkout.
#[test]
fn a_project_on_a_checkout_needs_no_copy() {
    let world = World::new(&["--tag", "v9.8.7"]);
    let checkout = world.path("bento-rs");
    let from = checkout.to_str().expect("a path in UTF-8");
    said(&world.run(world.here.path(), &["new", "other", "--path", from]));
    let refused = world.run(&world.path("other"), &["take", "bento-kernel"]);
    let why = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && why.contains("Change bento-kernel there"),
        "{why}"
    );
}
