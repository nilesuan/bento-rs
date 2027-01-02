//! `cargo bento update`, run as a person runs it, in a project of a small
//! repository that stands in for Bento's, with a tag for each release.
//!
//! Cargo fetches, locks and compiles it as it does a real one.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use tempfile::TempDir;

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// The folder that a test has to itself: Bento's repository, the project, and
/// what git and Cargo keep for the person who works on both.
struct World {
    folder: TempDir,
    /// The guide's sections, the newest first.
    guide: Vec<String>,
}

/// A line of a file for each word, so that git merges a change of one with a
/// change of another.
fn lines(words: &str) -> String {
    words.split(' ').map(|word| format!("{word}\n")).collect()
}

/// What the program of a project calls, by the name `call`.
fn program(call: &str) -> String {
    format!("pub fn hello() -> String {{\n    kernel::{call}()\n}}\n")
}

/// The section of the guide on the release `version`, for projects from
/// `from` on.
fn section(version: &str, from: &str, asks: &str) -> String {
    format!("## {version}\n\nOne deploy takes a project here from {from} or later.\n\n{asks}\n")
}

const NOTHING: &str = "Nothing to do.";

const AN_EDIT: &str = "\
### Call `greet`

- **Likely to matter:** if your code calls `kernel::hello`.
- **Search for:** `kernel::hello`.
- **Do:** call `kernel::greet` in its place, as [the manual](../docs/manual.txt) says.";

impl World {
    /// With the release 1.0.0, and a project on it.
    fn new() -> Self {
        let mut this = Self {
            folder: tempfile::tempdir().expect("a temporary folder"),
            guide: Vec::new(),
        };
        let instead = format!(
            "[url \"file://{}\"]\n\tinsteadOf = {REPOSITORY}\n\
             [user]\n\tname = A\n\temail = a@example.com\n",
            this.origin().display()
        );
        fs::write(this.path("gitconfig"), instead).expect("write git's settings");
        this.publish();
        fs::create_dir(this.origin()).expect("make the folder");
        this.git(&this.origin(), &["init", "--quiet"]);

        let api = "use std::{env, fs};\n\n\
                   #[test]\nfn schema() {\n    \
                   let file = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/schema.graphql\");\n    \
                   if env::var(\"UPDATE_SNAPSHOTS\").is_ok_and(|update| update == \"1\") {\n        \
                   fs::write(file, server::hello()).expect(\"write it\");\n    }\n    \
                   assert_eq!(fs::read_to_string(file).expect(\"read it\"), server::hello());\n}\n";
        for (path, text) in [
            (".gitignore", "/target\n"),
            ("framework/src/lib.rs", ""),
            ("server/Cargo.toml", SERVER),
            ("server/src/lib.rs", &program("hello")),
            ("server/src/main.rs", "fn main() {}\n"),
            ("server/tests/api/main.rs", api),
            ("server/schema.graphql", "Hello 1.0.0"),
            ("Dockerfile", &lines("one two three four five six seven")),
            ("docs/manual.txt", "Of Bento itself.\n"),
            ("files/both.txt", &lines("one two three")),
            ("files/ours.txt", &lines("one two three")),
            ("files/theirs.txt", &lines("one two three")),
            ("files/gone/Cargo.toml", "[package]\nname = \"gone\"\n"),
            ("files/old.txt", &lines("one two three")),
            ("cargo-bento/template/recipe.toml", RECIPE),
            ("cargo-bento/template/Cargo.toml.tmpl", PROJECT),
            (
                "cargo-bento/template/README.md.tmpl",
                "# {{name}}\n\nSay here what it is for.\n\nIt is on {{source}}.\n",
            ),
        ] {
            this.write(&this.origin(), path, text);
        }
        this.release("1.0.0", "0.9.0", NOTHING, &hello("1.0.0"));

        let made = this.run(this.folder.path(), &["new", "shop", "--tag", "v1.0.0"]);
        said(&made);
        this.commit("The project");
        this
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn origin(&self) -> PathBuf {
        self.path("bento-rs")
    }

    fn project(&self) -> PathBuf {
        self.path("shop")
    }

    fn write(&self, root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("make the folder");
        fs::write(path, text).expect("write the file");
    }

    /// Stands in for crates.io, which has each version of what Bento uses, and
    /// a newer one than any release was tested with.
    fn publish(&self) {
        let settings = "[source.crates-io]\nreplace-with = \"here\"\n\n\
                        [source.here]\ndirectory = \"registry\"\n";
        self.write(self.folder.path(), ".cargo/config.toml", settings);
        for version in ["1.0.0", "1.0.1", "1.1.0", "1.2.0", "1.9.0"] {
            let helper = self.path(&format!("registry/helper-{version}"));
            let manifest = format!("[package]\nname = \"helper\"\nversion = \"{version}\"\n");
            self.write(&helper, "Cargo.toml", &manifest);
            self.write(&helper, "src/lib.rs", "");
            self.write(&helper, ".cargo-checksum.json", "{\"files\":{}}");
        }
    }

    /// Bento's next release, whose files `kernel` and those that the test has
    /// changed until now are, and which asks for `asks`. It was tested with the
    /// `helper` of its own number.
    fn release(&mut self, version: &str, from: &str, asks: &str, kernel: &str) {
        self.guide.insert(0, section(version, from, asks));
        let guide = format!("# Upgrade\n\n{}", self.guide.join("\n"));
        let origin = self.origin();
        let manifest = |name: &str, needs: &str| {
            format!(
                "[package]\nname = \"bento-{name}\"\nversion.workspace = true\nedition = \"2024\"\n\
                 {needs}"
            )
        };
        let needs = "\n[dependencies]\nkernel.workspace = true\n";
        let locked = format!(
            "version = 4\n\n[[package]]\nname = \"bento-framework\"\nversion = \"{version}\"\n\
             dependencies = [\n \"bento-kernel\",\n]\n\n\
             [[package]]\nname = \"bento-kernel\"\nversion = \"{version}\"\n\
             dependencies = [\n \"helper\",\n]\n\n\
             [[package]]\nname = \"helper\"\nversion = \"{version}\"\n\
             source = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
        );
        for (path, text) in [
            ("Cargo.toml", ROOT.replace("0.0.0", version)),
            ("Cargo.lock", locked),
            ("framework/Cargo.toml", manifest("framework", needs)),
            ("framework/UPGRADE.md", guide),
            (
                "kernel/Cargo.toml",
                manifest("kernel", "\n[dependencies]\nhelper = \"1\"\n"),
            ),
            ("kernel/src/lib.rs", kernel.to_owned()),
        ] {
            self.write(&origin, path, &text);
        }
        self.git(&origin, &["add", "--all"]);
        self.git(&origin, &["commit", "--quiet", "--message", version]);
        self.git(&origin, &["tag", &format!("v{version}")]);
    }

    /// Bento 1.1.0, which asks for an edit, and changes what `new` wrote.
    fn minor(&mut self) {
        let origin = self.origin();
        for (path, text) in [
            ("Dockerfile", lines("one two three four five six 7")),
            ("files/both.txt", lines("one 2 three")),
            ("files/theirs.txt", lines("one 2 three")),
            ("files/new.txt", lines("one")),
            ("server/src/lib.rs", program("greet")),
        ] {
            self.write(&origin, path, &text);
        }
        for path in ["files/gone/Cargo.toml", "files/old.txt"] {
            fs::remove_file(origin.join(path)).expect("remove the file");
        }
        self.release("1.1.0", "1.0.0", AN_EDIT, &greet("1.1.0"));
    }

    /// Bento 1.2.0, two deploys after 1.0.0.
    fn far(&mut self) {
        self.release("1.2.0", "1.1.0", NOTHING, &greet("1.2.0"));
    }

    /// Runs git in `root`, and says what it printed.
    fn git(&self, root: &Path, words: &[&str]) -> String {
        let mut git = checks::git_command(root);
        git.env("GIT_CONFIG_GLOBAL", self.path("gitconfig"))
            .args(words);
        said(&git.output().expect("run git"))
    }

    /// Commits all that is in the project.
    fn commit(&self, message: &str) {
        self.git(&self.project(), &["add", "--all"]);
        self.git(
            &self.project(),
            &["commit", "--quiet", "--message", message],
        );
    }

    /// Runs the command in `here`, as `cargo bento` does.
    fn run(&self, here: &Path, words: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-bento"));
        self.at_home(&mut command);
        command.current_dir(here).arg("bento").args(words);
        command.output().expect("run cargo-bento")
    }

    /// Has `command` find what is this person's alone, `ast-grep` too.
    fn at_home(&self, command: &mut Command) {
        let tools = [self.path("tools")].into_iter();
        let path = env::var_os("PATH").unwrap_or_default();
        let path = env::join_paths(tools.chain(env::split_paths(&path))).expect("a list");
        command
            .env("PATH", path)
            .env("CARGO_HOME", self.path("cargo"))
            .env("CARGO_NET_OFFLINE", "false")
            .env("CARGO_NET_GIT_FETCH_WITH_CLI", "true")
            .env("GIT_CONFIG_GLOBAL", self.path("gitconfig"))
            .env_remove("CARGO_TARGET_DIR");
    }

    fn update(&self, words: &[&str]) -> Output {
        self.run(&self.project(), &[&["update"], words].concat())
    }

    /// The project's file at `path`.
    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.project().join(path)).expect(path)
    }

    /// What git sees in the project that no commit has.
    fn uncommitted(&self) -> Vec<String> {
        let listed = self.git(&self.project(), &["status", "--porcelain", "-uall"]);
        listed.lines().map(|line| line.trim().to_owned()).collect()
    }

    /// The release that the project's manifest names, and that Cargo locked,
    /// each once, with what it was tested with.
    fn on(&self, version: &str) {
        let manifest = self.read("Cargo.toml");
        let git = format!("git = \"{REPOSITORY}\", tag = \"v{version}\"");
        assert_eq!(manifest.matches(&git).count(), 2, "{manifest}");
        assert!(
            manifest.contains(&format!("\nrelease = \"{version}\"\n")),
            "{manifest}"
        );
        let lock = self.read("Cargo.lock");
        let locked = format!("source = \"git+{REPOSITORY}?tag=v{version}#");
        assert_eq!(lock.matches(&locked).count(), 2, "{lock}");
        assert_eq!(lock.matches("name = \"bento-").count(), 2, "{lock}");
        let helper = format!("name = \"helper\"\nversion = \"{version}\"\n");
        assert_eq!(lock.matches(&helper).count(), 1, "{lock}");
    }
}

/// The kernel of the release `version`, which greets by it.
fn hello(version: &str) -> String {
    format!("pub fn hello() -> String {{\n    \"Hello {version}\".to_owned()\n}}\n")
}

/// The same, by another name.
fn greet(version: &str) -> String {
    hello(version).replace("hello", "greet")
}

const ROOT: &str = "\
[workspace]
members = [\"framework\", \"kernel\"]
resolver = \"3\"

[workspace.package]
version = \"0.0.0\"

[workspace.dependencies]
framework = { package = \"bento-framework\", path = \"framework\" }
kernel = { package = \"bento-kernel\", path = \"kernel\" }
";

const SERVER: &str = "\
[package]
name = \"server\"
version = \"0.1.0\"
edition = \"2024\"

[[bin]]
name = \"bento\"
path = \"src/main.rs\"

[dependencies]
framework.workspace = true
kernel.workspace = true
";

const RECIPE: &str = "\
format = 1
taken = [\".gitignore\", \"Dockerfile\", \"files\", \"server\"]
later = [\"Cargo.lock\", \"server/schema.graphql\"]
";

const PROJECT: &str = "\
[workspace]
members = [\"server\"]
resolver = \"3\"

[workspace.dependencies]
framework = {{package bento-framework}}
kernel = {{package bento-kernel}}

[workspace.metadata.bento]
release = \"{{version}}\"
{{note}}
answers = { name = \"{{name}}\", example = {{example}} }
";

/// What a run printed, once it is known to have succeeded.
fn said(output: &Output) -> String {
    let (printed, warned) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success(), "{printed}{warned}");
    printed
}

/// What a run printed that left something to do.
fn left(output: &Output) -> String {
    let (printed, warned) = (text(&output.stdout), text(&output.stderr));
    assert_eq!(output.status.code(), Some(1), "{printed}{warned}");
    assert!(!printed.is_empty(), "{warned}");
    printed
}

/// Why a run did nothing.
fn refused(output: &Output) -> String {
    let (printed, warned) = (text(&output.stdout), text(&output.stderr));
    assert_eq!(output.status.code(), Some(1), "{printed}{warned}");
    assert!(printed.is_empty(), "{printed}{warned}");
    warned
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Each of `parts` is in `text`, in this order.
fn in_order(text: &str, parts: &[&str]) {
    let mut rest = text;
    for part in parts {
        let found = rest.split_once(part);
        assert!(
            found.is_some(),
            "{part:?} is not there, or too early: {text}"
        );
        rest = found.map_or("", |(_, after)| after);
    }
}

#[test]
fn a_patch_that_asks_for_nothing() {
    let mut world = World::new();
    world.on("1.0.0");
    // The project has a program and a readme of its own by now.
    let own = "# shop\n\nIt sells tea.\n\nIt is on Bento v1.0.0.\n\nMore of its own.\n";
    world.write(&world.project(), "README.md", own);
    world.write(&world.project(), "server/src/main.rs", "fn main() { }\n");
    world.commit("Ours");
    let before = world.git(&world.project(), &["rev-parse", "HEAD"]);

    let up_to_date = said(&world.update(&[]));
    assert!(up_to_date.contains("shop is on Bento v1.0.0, and is up to date"));

    let words = "one 2 three four five six seven";
    world.write(&world.origin(), "Dockerfile", &lines(words));
    world.release("1.0.1", "1.0.0", NOTHING, &hello("1.0.1"));
    let done = said(&world.run(&world.project().join("server/src"), &["update"]));
    in_order(
        &done,
        &[
            "shop is on Bento v1.0.1 now, and was on Bento v1.0.0. Nothing is committed.",
            "updated: 3\n",
            "your API as it is now: server/schema.graphql",
            "## 1.0.1",
            NOTHING,
            "1. Run the checks",
            "2. Read `git diff`",
            "git stash push --include-untracked -- .",
        ],
    );
    assert!(!done.contains("is out too"), "{done}");
    world.on("1.0.1");
    assert_eq!(world.read("Dockerfile"), lines(words));
    assert_eq!(world.read("README.md"), own.replace("1.0.0", "1.0.1"));
    assert_eq!(world.read("server/schema.graphql"), "Hello 1.0.1");
    assert_eq!(world.git(&world.project(), &["rev-parse", "HEAD"]), before);
    assert_eq!(
        world.uncommitted(),
        [
            "M Cargo.lock",
            "M Cargo.toml",
            "M Dockerfile",
            "M README.md",
            "M server/schema.graphql",
        ]
    );

    world.commit("Bento 1.0.1");
    let up_to_date = said(&world.update(&[]));
    assert!(up_to_date.contains("shop is on Bento v1.0.1, and is up to date"));
    assert_eq!(world.uncommitted(), Vec::<String>::new());
}

#[test]
fn a_release_that_changes_what_the_project_changed() {
    let mut world = World::new();
    let project = world.project();
    for (path, words) in [
        ("Dockerfile", "1 two three four five six seven"),
        ("files/both.txt", "one mine three"),
        ("files/ours.txt", "one mine three"),
        ("files/old.txt", "one mine three"),
    ] {
        world.write(&project, path, &lines(words));
    }
    fs::remove_file(project.join("files/theirs.txt")).expect("remove the file");
    world.commit("Ours");
    world.minor();

    let left = left(&world.update(&[]));
    in_order(
        &left,
        &[
            "shop is on Bento v1.1.0 now, and was on Bento v1.0.0.",
            "merged with your own changes: Dockerfile\n",
            "new: files/new.txt\n",
            "gone: files/gone/Cargo.toml\n",
            "kept, since you changed what Bento has no more: files/old.txt\n",
            "still deleted, though Bento changed them: files/theirs.txt\n",
            "in conflict, in so many places: files/both.txt (1)\n",
            "## 1.1.0",
            "### Call `greet`",
            &format!("[the manual]({REPOSITORY}/blob/v1.1.0/docs/manual.txt)"),
            "1. Settle the conflicts in files/both.txt.",
            "2. Make the edits that the releases ask for",
            "3. Write what describes your API again",
            "UPDATE_SNAPSHOTS=1 cargo test --package server --test api -- schema openapi",
            "4. Run the checks",
        ],
    );
    // What needs no person is done.
    world.on("1.1.0");
    for (path, text) in [
        ("Dockerfile", lines("1 two three four five six 7")),
        (
            "files/both.txt",
            "one\n<<<<<<< this project\nmine\n||||||| Bento v1.0.0\ntwo\n=======\n2\n\
             >>>>>>> Bento v1.1.0\nthree\n"
                .to_owned(),
        ),
        ("files/new.txt", lines("one")),
        ("files/old.txt", lines("one mine three")),
        ("files/ours.txt", lines("one mine three")),
        ("server/src/lib.rs", program("greet")),
        ("server/schema.graphql", "Hello 1.0.0".to_owned()),
    ] {
        assert_eq!(world.read(path), text, "{path}");
    }
    for gone in ["files/gone/Cargo.toml", "files/theirs.txt"] {
        assert!(!project.join(gone).exists(), "{gone}");
    }

    // The way back that it names, and the way on.
    let undo = ["stash", "push", "--include-untracked", "--", "."];
    world.git(&project, &undo);
    world.on("1.0.0");
    assert!(project.join("files/gone/Cargo.toml").exists());
    assert!(!project.join("files/new.txt").exists());
    world.git(&project, &["stash", "pop"]);
    world.on("1.1.0");
    world.write(&project, "files/both.txt", &lines("one both three"));
    world.commit("Bento 1.1.0");
    let up_to_date = said(&world.update(&[]));
    assert!(up_to_date.contains("shop is on Bento v1.1.0, and is up to date"));
}

/// Dependabot, `cargo update` or a person may move the packages, and nothing
/// else.
#[test]
fn an_upgrade_that_something_else_began() {
    let mut world = World::new();
    let project = world.project();
    world.minor();
    let manifest = world.read("Cargo.toml").replace("v1.0.0", "v1.1.0");
    world.write(&project, "Cargo.toml", &manifest);
    let mut lock = checks::cargo(&project);
    world.at_home(&mut lock);
    let locked = lock.args(["update", "--workspace", "--quiet"]).output();
    said(&locked.expect("run cargo"));
    world.commit("Only the packages");
    assert!(manifest.contains("release = \"1.0.0\""), "{manifest}");

    let done = said(&world.update(&[]));
    in_order(
        &done,
        &[
            "shop is on Bento v1.1.0 now, and was on Bento v1.0.0.",
            "new: files/new.txt\n",
            "gone: files/gone/Cargo.toml, files/old.txt\n",
            "### Call `greet`",
        ],
    );
    assert!(!done.contains("asked for"), "{done}");
    world.on("1.1.0");
    assert_eq!(world.read("server/src/lib.rs"), program("greet"));
    assert_eq!(world.read("server/schema.graphql"), "Hello 1.1.0");
}

#[test]
fn no_further_than_one_deploy() {
    let mut world = World::new();
    let project = world.project();
    world.minor();
    world.far();

    let refusal = refused(&world.update(&["--tag", "v1.2.0"]));
    in_order(
        &refusal,
        &[
            "one deploy takes a project to Bento 1.2.0 only from 1.1.0 or later",
            "main has Bento 1.0.0",
            "Take 1.1.0 first, which `cargo bento update` goes to by itself",
        ],
    );
    assert_eq!(world.uncommitted(), Vec::<String>::new());

    // The manifest asks for the newest already, on a branch.
    world.git(&project, &["switch", "--quiet", "--create", "bento"]);
    let manifest = world.read("Cargo.toml").replace("v1.0.0", "v1.2.0");
    world.write(&project, "Cargo.toml", &manifest);
    world.commit("The newest");
    let waits = "Bento 1.2.0 is out too, but one deploy takes a project there only from 1.1.0 or \
                 later, and main has Bento 1.0.0. Merge and deploy 1.1.0 first, then run this \
                 again.";
    let done = said(&world.update(&[]));
    in_order(
        &done,
        &[
            "shop is on Bento v1.1.0 now, and was on Bento v1.0.0.",
            waits,
            "`cargo deny` may name a flaw",
            "ignore = [{ id = \"RUSTSEC-…\", reason = \"fixed in Bento 1.2.0, which comes once \
             1.1.0 is deployed\", expiry = ",
            "Cargo.toml asked for Bento 1.2.0 already, which is further than one deploy can go",
            "## 1.1.0",
        ],
    );
    assert!(!done.contains("## 1.2.0"), "{done}");
    world.on("1.1.0");

    // Until the branch is merged, it is as far as it may go.
    world.commit("Bento 1.1.0");
    in_order(
        &said(&world.update(&[])),
        &["shop is on Bento v1.1.0.", waits],
    );
    assert_eq!(world.uncommitted(), Vec::<String>::new());
    // Nor may it go back from a commit that is as far.
    let commit = world.git(&world.origin(), &["rev-parse", "v1.1.0"]);
    said(&world.update(&["--rev", commit.trim()]));
    world.commit("The same by its commit");
    in_order(
        &said(&world.update(&[])),
        &["shop is on Bento at commit ", waits],
    );
    world.git(&project, &["reset", "--quiet", "--hard", "HEAD~1"]);
    let manifest = world.read("Cargo.toml").replace("v1.1.0", "v1.2.0");
    world.write(&project, "Cargo.toml", &manifest);
    world.commit("The newest again");
    in_order(
        &said(&world.update(&[])),
        &[
            "shop is on Bento v1.1.0 again, as its record says.",
            "Cargo.toml asked for Bento 1.2.0 already",
        ],
    );
    world.on("1.1.0");
}

/// What is merged into `main` counts as deployed.
#[test]
fn the_next_deploy_once_the_last_is_merged() {
    let mut world = World::new();
    let project = world.project();
    world.minor();
    world.far();

    world.git(&project, &["switch", "--quiet", "--create", "bento"]);
    let done = said(&world.update(&[]));
    assert!(done.contains("shop is on Bento v1.1.0 now, and was on Bento v1.0.0."));
    world.commit("Bento 1.1.0");
    world.git(&project, &["switch", "--quiet", "main"]);
    world.git(&project, &["merge", "--quiet", "bento"]);
    let done = said(&world.update(&[]));
    assert!(done.contains("shop is on Bento v1.2.0 now, and was on Bento v1.1.0."));
    world.on("1.2.0");

    world.commit("Bento 1.2.0");
    let there = said(&world.update(&["--tag", "v1.2.0"]));
    assert!(there.contains("shop is on Bento v1.2.0 already"), "{there}");
    let refusal = refused(&world.update(&["--tag", "v1.1.0"]));
    assert!(
        refusal.contains("the project is on Bento v1.2.0 already, and Bento v1.1.0 is older"),
        "{refusal}"
    );
    assert_eq!(world.uncommitted(), Vec::<String>::new());
}

/// A module of the project's own calls what the release renames.
#[test]
fn a_project_that_does_not_compile_yet() {
    let mut world = World::new();
    let project = world.project();
    let own = format!("pub mod own;\n\n{}", program("hello"));
    world.write(&project, "server/src/lib.rs", &own);
    world.write(&project, "server/src/own.rs", &program("hello"));
    world.commit("Ours");
    let rule = "id: call-greet\nlanguage: rust\nrule:\n  pattern: kernel::hello()\n\
                fix: kernel::greet()\n";
    let path = "cargo-bento/codemods/1.1.0/call-greet.yml";
    world.write(&world.origin(), path, rule);
    world.minor();

    // The program that applies the release's rule is not there, or as good
    // as that.
    ast_grep(&world, "echo 'It fails.' >&2; exit 8");
    let left = left(&world.update(&[]));
    in_order(
        &left,
        &[
            "### Call `greet`",
            "1. Apply the releases' rules. ast-grep failed: It fails. Then run:\n     \
             ast-grep scan --update-all --rule ",
            path,
            "2. Make the edits that the releases ask for",
            "3. Write what describes your API again, once the project compiles",
        ],
    );
    world.on("1.1.0");
    assert_eq!(world.read("server/src/own.rs"), program("hello"));

    // With it, the project compiles, and nothing is left: not even where the
    // project changed the line above the one that the rule edits, and that
    // the release has another text for too.
    world.git(&project, &["reset", "--quiet", "--hard"]);
    world.git(&project, &["clean", "--quiet", "--force", "-d"]);
    let with_a_comment = |call: &str| {
        own.replace(
            "    kernel::hello",
            &format!("    // Ours.\n    kernel::{call}"),
        )
    };
    world.write(&project, "server/src/lib.rs", &with_a_comment("hello"));
    world.commit("Why");
    // It does what the rule says, to each file that it finds.
    ast_grep(
        &world,
        "from=$(sed -n 's/^  pattern: //p' \"$4\")\n\
         to=$(sed -n 's/^fix: //p' \"$4\")\n\
         for file in $(find \"$5\" -name '*.rs' -not -path '*/target/*'); do\n\
         sed \"s/$from/$to/\" \"$file\" > \"$0.out\" && cat \"$0.out\" > \"$file\"\n\
         done",
    );
    let done = said(&world.update(&[]));
    in_order(
        &done,
        &[
            "edited by the releases' rules: server/src/lib.rs, server/src/own.rs\n",
            "1. Make the edits",
            "2. Run the checks",
        ],
    );
    assert_eq!(world.read("server/src/lib.rs"), with_a_comment("greet"));
    assert_eq!(world.read("server/src/own.rs"), program("greet"));
    assert_eq!(world.read("server/schema.graphql"), "Hello 1.1.0");
}

/// Has the person's machine an `ast-grep`, which runs `script`.
fn ast_grep(world: &World, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    world.write(
        world.folder.path(),
        "tools/ast-grep",
        &format!("#!/bin/sh\n{script}\n"),
    );
    let program = world.path("tools/ast-grep");
    fs::set_permissions(program, fs::Permissions::from_mode(0o755)).expect("make it a program");
}

/// A project may take what no release has yet, and comes back to releases.
#[test]
fn a_commit_that_no_release_has() {
    let mut world = World::new();
    let origin = world.origin();
    world.guide.insert(
        0,
        section("Unreleased", "1.0.0", AN_EDIT).replace("greet", "welcome"),
    );
    let guide = format!("# Upgrade\n\n{}", world.guide.join("\n"));
    world.write(&origin, "framework/UPGRADE.md", &guide);
    world.write(&origin, "Dockerfile", &lines("one two"));
    world.git(
        &origin,
        &["commit", "--quiet", "--all", "--message", "Later"],
    );
    let commit = world.git(&origin, &["rev-parse", "HEAD"]);
    let commit = commit.trim();

    let done = said(&world.update(&["--rev", commit]));
    in_order(
        &done,
        &[
            &format!("shop is on Bento at commit {commit} now, and was on Bento v1.0.0."),
            "## Unreleased",
            "### Call `welcome`",
        ],
    );
    let manifest = world.read("Cargo.toml");
    let git = format!("git = \"{REPOSITORY}\", rev = \"{commit}\"");
    assert_eq!(manifest.matches(&git).count(), 2, "{manifest}");
    let recorded = format!("\nrelease = \"1.0.0\"\nrev = \"{commit}\"\nanswers");
    assert!(manifest.contains(&recorded), "{manifest}");
    assert_eq!(world.read("Dockerfile"), lines("one two"));

    world.commit("Not a release");
    let up_to_date = said(&world.update(&[]));
    assert!(
        up_to_date.contains("no release is newer than 1.0.0"),
        "{up_to_date}"
    );
    // It would go back to the release before the commit, and to a patch of
    // that, which has not what the commit has.
    let refusal = refused(&world.update(&["--tag", "v1.0.0"]));
    let back = format!("the project is on Bento at commit {commit} already, and Bento v1.0");
    in_order(&refusal, &[&back, ".0 was made without that"]);
    world.guide.remove(0);
    let line = world.git(&origin, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let patch = ["switch", "--quiet", "--create", "patch", "v1.0.0"];
    world.git(&origin, &patch);
    world.release("1.0.1", "1.0.0", NOTHING, &hello("1.0.1"));
    let refusal = refused(&world.update(&[]));
    in_order(
        &refusal,
        &[&back, ".1 was made without that", "take back the commit"],
    );
    assert_eq!(world.uncommitted(), Vec::<String>::new());

    world.git(&origin, &["switch", "--quiet", line.trim()]);
    world.minor();
    let done = said(&world.update(&[]));
    assert!(
        done.contains(&format!("and was on Bento at commit {commit}.")),
        "{done}"
    );
    world.on("1.1.0");
    assert!(!world.read("Cargo.toml").contains("rev = "));
}

#[test]
fn refuses_before_it_changes_a_thing() {
    let mut world = World::new();
    let project = world.project();
    world.minor();
    // A change, and a file that git knows nothing of.
    let before = world.read("Cargo.toml");
    world.write(&project, "files/own.txt", "mine\n");
    let refusal = refused(&world.update(&[]));
    assert!(refusal.contains("changes that no commit has"), "{refusal}");
    assert!(refusal.contains("\n  files/own.txt\n"), "{refusal}");
    fs::remove_file(project.join("files/own.txt")).expect("remove the file");
    world.write(&project, "Dockerfile", "mine\n");
    let refusal = refused(&world.update(&[]));
    assert!(refusal.contains("\n  Dockerfile\n"), "{refusal}");
    assert_eq!(world.uncommitted(), ["M Dockerfile"]);

    // Two keys would take the place of one, in braces that are not its own.
    let odd = "dependencies = { bento-kernel.version = \"1.0.0\" }\n\n[package]\nname = \"odd\"\n";
    world.write(&project, "odd/Cargo.toml", odd);
    world.commit("A manifest that no edit fits");
    let refusal = refused(&world.update(&[]));
    let why = "cannot change where odd/Cargo.toml finds Bento's packages";
    assert!(refusal.contains(why), "{refusal}");
    assert!(world.uncommitted().is_empty());
    assert_eq!(world.read("Cargo.toml"), before);

    fs::remove_dir_all(project.join(".git")).expect("remove the repository");
    let refusal = refused(&world.update(&[]));
    assert!(refusal.contains("not a git repository"), "{refusal}");
}

#[test]
fn says_what_it_does_not_know() {
    let world = World::new();
    for (words, why) in [
        (&["v1.1.0"][..], "`update` knows no v1.1.0"),
        (&["--tag"], "--tag takes a value"),
        (&["--tag", "v1.0.0", "--rev", "0a"], "say where to go once"),
    ] {
        let refusal = refused(&world.update(words));
        assert!(refusal.contains(why), "{refusal}");
    }
    let refusal = refused(&world.run(world.folder.path(), &["update"]));
    assert!(refusal.contains("there is no project in"), "{refusal}");
    let help = said(&world.update(&["--help"]));
    assert!(help.contains("go to this release") && !help.contains("--crates-io"));

    // A checkout may have moved on since the project was made of it.
    let project = world.project();
    let manifest = world.read("Cargo.toml");
    let checkout = "release = \"1.0.0\"\npath = \"/work/bento-rs\"";
    let manifest = manifest.replace("release = \"1.0.0\"", checkout);
    world.write(&project, "Cargo.toml", &manifest);
    world.commit("Of a checkout");
    let refusal = refused(&world.update(&[]));
    in_order(
        &refusal,
        &[
            "from a checkout, /work/bento-rs",
            "take the line `path` away",
        ],
    );
}
