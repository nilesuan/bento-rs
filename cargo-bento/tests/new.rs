//! `cargo bento new`, run as a person runs it, in a folder of the test's own.
//!
//! The projects take Bento from this checkout, so a change to a file that a
//! project gets meets here what is right in a project and what is not.
//! Nothing of them is compiled.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Arc, Mutex, PoisonError, Weak},
};

use checks::{agents, links, tools, workflows};
use tempfile::TempDir;
use toml_edit::{Document, Item, Table};

/// The projects' name, which no file of Bento's holds.
const NAME: &str = "zephyr";

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// What a project is made with: the example, or not.
const WITH: &[&str] = &[];
const WITHOUT: &[&str] = &["--no-example"];

/// Bento's repository, as it is here.
fn checkout() -> PathBuf {
    checks::workspace_root()
}

/// Runs the command in `here`, as `cargo bento` does.
fn run(here: &Path, words: &[&str]) -> Output {
    command(here, words)
        .env("CARGO_NET_OFFLINE", "true")
        .output()
        .expect("run cargo-bento")
}

fn command(here: &Path, words: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-bento"));
    let called = env!("CARGO_PKG_NAME").trim_start_matches("cargo-");
    command.current_dir(here).arg(called).args(words);
    command
}

/// What a run printed, once it is known to have succeeded.
fn said(output: &Output) -> String {
    let printed = String::from_utf8_lossy(&output.stdout);
    let warned = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{printed}{warned}");
    printed.into_owned()
}

/// A project that takes Bento from this checkout.
struct Project {
    root: PathBuf,
    /// The folder that it was made in, which goes with it.
    _here: TempDir,
}

impl Project {
    /// The one that `options` make. No test changes it, so those that run at
    /// the same time share it: to make one takes a second.
    fn of(options: &[&str]) -> Arc<Self> {
        static MADE: [(&[&str], Mutex<Weak<Project>>); 2] = [
            (WITH, Mutex::new(Weak::new())),
            (WITHOUT, Mutex::new(Weak::new())),
        ];
        let (_, made) = MADE.iter().find(|it| it.0 == options).expect("one of them");
        let mut made = made.lock().unwrap_or_else(PoisonError::into_inner);
        made.upgrade().unwrap_or_else(|| {
            let project = Arc::new(Self::new(options));
            *made = Arc::downgrade(&project);
            project
        })
    }

    fn new(options: &[&str]) -> Self {
        let here = tempfile::tempdir().expect("a temporary folder");
        let checkout = checkout();
        let from = checkout.to_str().expect("a path in UTF-8");
        said(&run(
            here.path(),
            &[&["new", NAME, "--path", from], options].concat(),
        ));
        Self {
            root: here.path().join(NAME),
            _here: here,
        }
    }

    /// Its files, by their paths from its root, as git lists them.
    fn files(&self) -> BTreeMap<String, String> {
        files(&self.root)
            .into_iter()
            .map(|path| {
                let text = read(&self.root, &path);
                (path, text)
            })
            .collect()
    }
}

/// The files of the repository in `root`.
fn files(root: &Path) -> BTreeSet<String> {
    let mut unreadable = Vec::new();
    let files = links::files(root, &mut unreadable);
    assert_eq!(unreadable, Vec::<String>::new());
    files
}

fn read(root: &Path, path: &str) -> String {
    fs::read_to_string(root.join(path)).expect(path)
}

/// The table at `path`, such as `workspace.package`, of the `Cargo.toml` in
/// `root`.
fn table(root: &Path, path: &str) -> Table {
    let manifest = Document::parse(read(root, "Cargo.toml")).expect("a manifest");
    let mut table = manifest.as_table();
    for key in path.split('.') {
        table = table[key].as_table().expect("a table");
    }
    table.clone()
}

/// A project's files are the ones that `files.txt` lists. To write the list
/// again: `UPDATE_SNAPSHOTS=1 cargo test -p cargo-bento`.
#[test]
fn a_project_has_the_files_that_are_listed() {
    let made = |options| {
        let project = Project::of(options);
        let mut there = BTreeSet::new();
        walk(&project.root, "", &mut there);
        // Its `.gitignore` leaves none of them out.
        assert_eq!(files(&project.root), there);
        there
    };
    let (with, without) = (made(WITH), made(WITHOUT));

    let mut listed = "# The files of a project that `cargo bento new` makes. A test in new.rs\n\
                      # compares them with this list, and says how to write it again.\n"
        .to_owned();
    let each = with.intersection(&without).collect::<Vec<_>>();
    let example = with.difference(&without).collect();
    let no_example = without.difference(&with).collect();
    for (title, files) in [
        ("In every project", each),
        ("With the example alone", example),
        ("Without the example alone", no_example),
    ] {
        if !files.is_empty() {
            listed.push_str(&format!("\n# {title}\n"));
        }
        for file in files {
            listed.push_str(&format!("{file}\n"));
        }
    }

    let list = checkout().join("cargo-bento/tests/files.txt");
    if env::var("UPDATE_SNAPSHOTS").is_ok_and(|update| update == "1") {
        fs::write(&list, &listed).expect("write the list");
    }
    assert_eq!(
        fs::read_to_string(&list).expect("read the list"),
        listed,
        "a project has other files than cargo-bento/tests/files.txt lists. If that is right, run \
         `UPDATE_SNAPSHOTS=1 cargo test -p cargo-bento` and commit the list"
    );
}

/// Every file in `folder` of `root`, whatever git thinks of it.
fn walk(root: &Path, folder: &str, found: &mut BTreeSet<String>) {
    for entry in fs::read_dir(root.join(folder)).expect("read the folder") {
        let entry = entry.expect("an entry of the folder");
        let name = entry.file_name().into_string().expect("a name in UTF-8");
        let path = format!("{folder}{name}");
        if !entry.path().is_dir() {
            found.insert(path);
        } else if name != ".git" {
            walk(root, &format!("{path}/"), found);
        }
    }
}

/// What this repository asks of its own files holds for a project's: its
/// links lead somewhere, its AGENTS.md files are found and fit, and its
/// workflow pins what it runs.
#[test]
fn a_project_passes_the_checks_of_its_files() {
    for options in [WITH, WITHOUT] {
        let project = Project::of(options);
        let root = &project.root;
        for (check, problems) in [
            ("links", links::check(root)),
            ("agents", agents::check(root)),
            ("workflows", workflows::check(root)),
            ("tools", tools::check(root)),
        ] {
            assert_eq!(problems, Vec::<String>::new(), "{check}, with {options:?}");
        }
    }
}

/// Each address of a file of Bento's names one that is there, and its anchor
/// a heading in it.
#[test]
fn each_address_leads_somewhere() {
    let checkout = checkout();
    let mut files = files(&checkout);
    for options in [WITH, WITHOUT] {
        let mut addresses = Vec::new();
        for (path, text) in Project::of(options).files() {
            for kind in ["blob", "tree"] {
                // A project that is made of a checkout names `main`.
                let start = format!("{REPOSITORY}/{kind}/main/");
                let found = text.split(&start).skip(1).map(|rest| {
                    let ends = |c: char| c.is_whitespace() || "`\"'()[]<>,;|".contains(c);
                    let address = rest.split(ends).next().expect("one part at least");
                    address.trim_end_matches(['.', ':'])
                });
                addresses.extend(found.map(|address| format!("- {path}: [it](/{address})\n")));
            }
        }
        assert!(addresses.len() > 50, "{} addresses", addresses.len());

        // One page of Bento's repository that links to them all.
        let page = "the addresses that a project holds.md";
        files.insert(page.to_owned());
        let problems = links::problems(&files, page, &|path| {
            Ok(if path == page {
                addresses.concat()
            } else {
                read(&checkout, path)
            })
        });
        assert_eq!(problems, Vec::<String>::new());
    }
}

/// The kernel's `document!` makes an address of the repository and the version
/// of the package that calls it. In code that a project copies, those would be
/// the project's, which has none of Bento's documents (ADR 0236).
#[test]
fn no_code_of_a_project_gives_the_address_of_a_document() {
    for (path, text) in Project::of(WITH).files() {
        assert!(
            !path.ends_with(".rs") || !text.contains("document!("),
            "{path}, whose code a project copies, calls `kernel::document!`, which would lead \
             into the project's repository there: say in the message what to do instead"
        );
    }
}

/// Where Bento's name stands in lower case, it names what is Bento's in every
/// project: its packages, its command, its resources or its repository.
#[test]
fn the_projects_name_is_in_place_of_the_frameworks() {
    let packages: BTreeSet<String> = table(&checkout(), "workspace.dependencies")
        .iter()
        .filter_map(|(_, entry)| Some(entry.get("package")?.as_str()?.to_owned()))
        .collect();
    for options in [WITH, WITHOUT] {
        let mut files = Project::of(options).files();
        files.remove("Cargo.lock");
        let mut found = 0;
        for (path, text) in &files {
            // The checkout may be in a folder that has the framework's name,
            // as it is on GitHub.
            let text = text.replace(checkout().to_str().expect("a path in UTF-8"), "<path>");
            found += text.matches(NAME).count();
            for (at, _) in text.match_indices("bento") {
                let (before, name) = text.split_at(at);
                let after = name.strip_prefix("bento").expect("what was found");
                let ends = |c: char| !c.is_ascii_alphanumeric() && c != '-';
                let word = name.split(ends).next().expect("one part at least");
                let its_own = packages.contains(word)
                    || before.ends_with("cargo ")
                    || before.ends_with("cargo-")
                    || before.ends_with("workspace.metadata.")
                    || before.ends_with("urn:") && after.starts_with(':')
                    // The skill that takes a newer release of it.
                    || before.ends_with("upgrading-")
                    || format!("{before}bento-rs").ends_with(REPOSITORY)
                    // The anchor of a heading.
                    || before.ends_with("-of-");
                let line = before.lines().count();
                assert!(its_own, "{path}:{line} says {word:?}");
            }
        }
        assert!(found > 20, "{found} times {NAME}");
    }
}

/// `server/src/lib.rs` is written by hand for projects, since those without
/// the example lack a part of it. With the example, it is Bento's own, but
/// for a module that `cargo xtask new-module` wrote here, to be tried.
#[test]
fn the_program_of_a_project_is_the_one_here() {
    let theirs = Project::of(WITH).files();
    let is_new = |module: &str| {
        let manifest = format!("modules/{module}/domain/Cargo.toml");
        !theirs.contains_key(&manifest) && !read(&checkout(), &manifest).contains("\"bento-")
    };
    let mut new = fs::read_dir(checkout().join("modules"))
        .expect("the modules")
        .map(|entry| entry.expect("an entry"))
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().into_string().expect("a name in UTF-8"))
        .collect::<Vec<_>>();
    new.retain(|module| is_new(module));

    let ours = read(&checkout(), "server/src/lib.rs").replace("\"bento\"", &format!("{NAME:?}"));
    let ours: Vec<&str> = ours
        .lines()
        .filter(|line| !new.iter().any(|module| line.contains(module)))
        .collect();
    let theirs: Vec<&str> = theirs["server/src/lib.rs"].lines().collect();
    assert_eq!(theirs, ours);
}

/// A project's tests write the other files that they compare the API with,
/// but this one only with a database, so it starts as it will stay: with what
/// says what it is, and the example's lines, if the project has the example.
#[test]
fn the_queries_that_a_projects_lists_make_are_counted_here() {
    let ours = read(&checkout(), "server/queries.txt");
    let of_a_project = |example: bool| {
        let lines = ours.lines();
        let kept =
            lines.filter(|line| line.starts_with('#') || (example && line.contains("orders")));
        kept.map(|line| format!("{line}\n")).collect::<String>()
    };
    for (options, example) in [(WITH, true), (WITHOUT, false)] {
        let theirs = Project::new(options).files().remove("server/queries.txt");
        assert_eq!(theirs, Some(of_a_project(example)), "{options:?}");
    }
}

/// A project's rules have the numbers and the titles of Bento's, which each
/// ADR, guide and check names them by.
#[test]
fn the_rules_are_the_frameworks_in_short() {
    let titles = |text: &str| {
        let rules = text.split("## Rules").nth(1).expect("the rules");
        let rules = rules.split("\n## ").next().expect("one part at least");
        rules
            .lines()
            .filter(|line| line.starts_with(|c: char| c.is_ascii_digit()))
            .map(|line| line.split("**").take(2).collect::<String>())
            .collect::<Vec<_>>()
    };
    let ours = titles(&read(&checkout(), "AGENTS.md"));
    assert!(ours.len() > 15, "{ours:?}");
    let theirs = Project::of(WITH).files().remove("AGENTS.md");
    assert_eq!(titles(&theirs.expect("the file")), ours);
}

/// Every crate of a project is a member of its workspace, which nothing else
/// says until something depends on it.
#[test]
fn each_crate_is_a_member() {
    for options in [WITH, WITHOUT] {
        let project = Project::of(options);
        let workspace = table(&project.root, "workspace");
        let members = workspace["members"].as_array().expect("a list");
        let members: BTreeSet<_> = members.iter().filter_map(|it| it.as_str()).collect();
        let files = files(&project.root);
        let crates = files.iter().filter_map(|it| it.strip_suffix("/Cargo.toml"));
        assert_eq!(members, crates.collect());
    }
}

/// Each crate from crates.io has the version that Bento was tested with.
#[test]
fn a_project_starts_with_the_versions_that_the_release_was_tested_with() {
    let locked = |root: &Path| {
        let lock = Document::parse(read(root, "Cargo.lock")).expect("a lockfile");
        let packages = lock["package"].as_array_of_tables().expect("packages");
        let of = |package: &Table, key| package.get(key).and_then(Item::as_str).map(str::to_owned);
        packages
            .iter()
            .filter(|package| package.contains_key("source"))
            .map(|it| ["name", "version", "source", "checksum"].map(|key| of(it, key)))
            .collect::<BTreeSet<_>>()
    };
    let ours = locked(&checkout());
    let theirs = locked(&Project::of(WITH).root);
    assert!(theirs.len() > 100, "{} packages", theirs.len());
    let others: Vec<_> = theirs.difference(&ours).collect();
    assert!(others.is_empty(), "{others:?}");
}

/// `cargo bento take` copies a package with its tests, which know no
/// project's name, while a project's `docker-compose.yml` has its own where
/// Bento's has Bento's. So what they ask of the services there goes by the
/// same name in every project.
#[test]
fn the_tests_of_a_package_find_what_they_need_in_the_services_of_a_project() {
    let (here, project) = (checkout(), Project::of(WITH));
    let services = read(&project.root, "docker-compose.yml");
    let between = |text: &str, before: &str, after: char| {
        let (_, rest) = text.split_once(before).expect(before);
        let (value, _) = rest.split_once(after).expect("its end");
        value.to_owned()
    };

    let tests = read(&here, "modules/files/infrastructure/tests/contract.rs");
    let bucket = between(&tests, "bucket: \"", '"');
    let buckets = between(&services, "STORE_INITIAL_BUCKETS: ", '\n');
    assert!(
        buckets.split(',').any(|there| there == bucket),
        "{bucket}: {buckets}"
    );

    // An address without a user signs in as the one that RabbitMQ has, unless
    // its environment names another.
    let tests = read(&here, "modules/jobs/infrastructure/tests/support/mod.rs");
    let broker = between(&tests, "RABBITMQ: &str = \"", '"');
    assert!(!broker.contains('@'), "{broker}");
    assert!(!services.contains("RABBITMQ_DEFAULT_"), "{services}");
}

/// Where a person takes Bento from, unless they say otherwise: a tag of its
/// repository, which Cargo fetches. A small repository stands in for it.
#[test]
fn a_project_takes_a_release_by_its_tag() {
    let here = tempfile::tempdir().expect("a temporary folder");
    let theirs = here.path().join("bento-rs");
    let recipe = "format = 1\ntaken = [\"server\"]\n";
    let project = "[workspace]\nmembers = [\"server\"]\nresolver = \"3\"\n\n\
                   [workspace.dependencies]\nkernel = {{package bento-kernel}}\n";
    for (path, text) in [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"kernel\"]\nresolver = \"3\"\n\n\
             [workspace.package]\nversion = \"9.8.7\"\n\n\
             [workspace.dependencies]\nkernel = { package = \"bento-kernel\", path = \"kernel\" }\n",
        ),
        (
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = \"bento-kernel\"\nversion = \"9.8.7\"\n",
        ),
        (
            "kernel/Cargo.toml",
            "[package]\nname = \"bento-kernel\"\nversion.workspace = true\nedition = \"2024\"\n",
        ),
        ("kernel/src/lib.rs", ""),
        (
            "server/Cargo.toml",
            "[package]\nname = \"server\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
             [[bin]]\nname = \"bento\"\npath = \"main.rs\"\n\n\
             [dependencies]\nkernel.workspace = true\n",
        ),
        ("server/main.rs", "fn main() {}\n"),
        ("cargo-bento/template/recipe.toml", recipe),
        ("cargo-bento/template/Cargo.toml.tmpl", project),
    ] {
        let path = theirs.join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("make the folder");
        fs::write(path, text).expect("write the file");
    }
    let settings = here.path().join("gitconfig");
    let instead = format!(
        "[url \"file://{}\"]\n\tinsteadOf = {REPOSITORY}\n",
        theirs.display()
    );
    fs::write(&settings, instead).expect("write git's settings");
    let git = |root: &Path, words: &[&str]| {
        let mut git = checks::git_command(root);
        git.env("GIT_CONFIG_GLOBAL", &settings).args(words);
        git.output().expect("run git")
    };
    let who = ["-c", "user.name=A", "-c", "user.email=a@example.com"];
    said(&git(&theirs, &["init", "--quiet"]));
    said(&git(&theirs, &["add", "."]));
    said(&git(
        &theirs,
        &[&who[..], &["commit", "-qm", "A release"]].concat(),
    ));
    said(&git(&theirs, &["tag", "v9.8.7"]));
    let commit = said(&git(&theirs, &["rev-parse", "HEAD"]));
    let commit = commit.trim();

    // What a person sees who asks for a tag that is not there, then for one
    // that is.
    let new = |name: &str, from: &[&str; 2]| {
        command(here.path(), &[&["new", name], &from[..]].concat())
            .env("CARGO_HOME", here.path().join("cargo"))
            .env("CARGO_NET_OFFLINE", "false")
            .env("CARGO_NET_GIT_FETCH_WITH_CLI", "true")
            // Cargo would try for ten seconds more to fetch a tag that is not
            // there.
            .env("CARGO_NET_RETRY", "0")
            .env("GIT_CONFIG_GLOBAL", &settings)
            .output()
            .expect("run cargo-bento")
    };
    let gone = new(NAME, &["--tag", "v9.9.9"]);
    let why = String::from_utf8_lossy(&gone.stderr);
    assert!(
        !gone.status.success() && why.contains("could not fetch Bento v9.9.9"),
        "{why}"
    );
    let made = said(&new(NAME, &["--tag", "v9.8.7"]));
    assert!(made.contains("zephyr is made, on Bento v9.8.7"), "{made}");

    let root = here.path().join(NAME);
    let its_own = format!("git = \"{REPOSITORY}\", tag = \"v9.8.7\"");
    assert!(read(&root, "Cargo.toml").contains(&its_own));
    let locked = format!("source = \"git+{REPOSITORY}?tag=v9.8.7#{commit}\"");
    assert!(read(&root, "Cargo.lock").contains(&locked));
    // It is a repository, with nothing committed.
    assert!(root.join(".git").exists());
    assert!(
        !git(&root, &["rev-parse", "--verify", "HEAD"])
            .status
            .success()
    );

    // A commit is noted by the whole of its hash, whatever names it.
    let made = said(&new("other", &["--rev", "v9.8.7"]));
    assert!(
        made.contains(&format!("on Bento at commit {commit}.")),
        "{made}"
    );
    let its_own = format!("git = \"{REPOSITORY}\", rev = \"{commit}\"");
    assert!(read(&here.path().join("other"), "Cargo.toml").contains(&its_own));
}

/// A repository that a project is made in holds it: the project gets none of
/// its own there.
#[test]
fn a_project_in_a_repository_is_a_part_of_it() {
    let here = tempfile::tempdir().expect("a temporary folder");
    let mut init = checks::git_command(here.path());
    said(&init.args(["init", "--quiet"]).output().expect("run git"));
    let checkout = checkout();
    let from = checkout.to_str().expect("a path in UTF-8");
    said(&run(here.path(), &["new", NAME, "--path", from]));
    assert!(here.path().join(NAME).join("Cargo.toml").exists());
    assert!(!here.path().join(NAME).join(".git").exists());
}

#[test]
fn says_what_it_does() {
    let here = tempfile::tempdir().expect("a temporary folder");
    let version = format!("cargo-bento {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(said(&run(here.path(), &["--version"])), version);
    let help = said(&run(here.path(), &["--help"]));
    for word in [
        "cargo bento",
        "--no-example",
        "--tag",
        "not on crates.io yet",
    ] {
        assert!(help.contains(word), "{word}: {help}");
    }
    // Nothing is there that it could take, so it says nothing of this.
    assert!(!help.contains("--crates-io"), "{help}");

    for words in [&[][..], &["old"], &["new"], &["new", NAME, "--tga", "v1"]] {
        let refused = run(here.path(), words);
        assert!(!refused.status.success(), "{words:?}");
        assert!(
            refused.stdout.is_empty() && !refused.stderr.is_empty(),
            "{words:?}"
        );
    }
}
