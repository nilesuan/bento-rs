//! The packages a change can affect, so that CI checks those and skips the
//! rest ([ADR 0022](../../docs/adr/0022-check-what-a-change-affects.md)).
//! Which of their integration tests it calls for is
//! [`integrations`](crate::integrations)' choice.
//!
//! A changed file belongs to the package whose directory holds it, the
//! deepest one. A change to a package's code, which is anything but its
//! `tests/`, `benches/`, `examples/` and `fuzz/`, reaches every package
//! built from it: those that depend on it, directly or not, through normal
//! or build dependencies. All of those are affected, and so is each package
//! with a dev-dependency on one of them, since its tests use it. A change
//! to a package's tests affects that package alone.
//!
//! Files that every build reads, such as `Cargo.lock` or the CI workflow,
//! affect every package, and so does `deny.toml`, which the Dependencies job
//! checks every package's dependencies against. Files outside every package
//! affect none, but a Markdown file, such as a doc, whose links the
//! architecture test in `xtask/` checks: it affects that test alone
//! ([ADR 0089](../../docs/adr/0089-check-that-markdown-links-resolve.md)),
//! and `app.toml`, the project's switches, which affects `server`'s tests,
//! since they check it, and the image, which carries it
//! ([ADR 0170](../../docs/adr/0170-turn-apis-and-modules-on-with-switches.md)).
//! Whenever a package is affected, so is
//! the package in `xtask/`, whose architecture test reads every package's
//! manifest and migrations, and the code of each module's application crate.
//! So is the one in `cargo-bento/`, whose tests make projects of the
//! repository's files, and look here for each file that a project's name.
//!
//! [`rename`](crate::rename) affects every package too: it writes the
//! renamed copy of each that Format and lint compiles.
//!
//! CI asks for all this only while a change leaves alone what `xtask` is
//! built from. It checks everything otherwise, without asking, so that no
//! change chooses its own checks
//! ([ADR 0141](../../docs/adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md)).
//!
//! The Docker image, and the build on the minimum Rust version, are checked
//! again when the dependencies or the toolchain change: `Cargo.lock`, the
//! root `Cargo.toml` or a package's, or the toolchain file, and, for the
//! image, the Dockerfile, `.dockerignore` or the scan's settings,
//! `.github/grype.yaml`. A change to code alone leaves
//! them to the run on `main`, which checks everything
//! ([ADR 0045](../../docs/adr/0045-test-in-tiers.md)).
//!
//! The fuzz targets are built and run whenever a package is affected, by more
//! than agents' instructions, the upgrade guide or a Markdown file outside
//! every package, and when ClusterFuzzLite's settings, `.clusterfuzzlite/`,
//! change ([ADR 0062](../../docs/adr/0062-fuzz-the-parsers-of-untrusted-text.md)).
//!
//! What `cargo xtask new-module` and `new-use-case` write is tried again
//! when the commands or their templates change, and when what a new module
//! is built from, wired into or tested with does: `shared/`, `framework/`,
//! `server/` and `testing/`
//! ([ADR 0106](../../docs/adr/0106-generate-modules-and-use-cases-from-templates.md)).
//!
//! A new project is made, built and tried again when what `cargo bento new`
//! makes one of changes, or the code that it is built with: `shared/`,
//! `framework/`, `testing/` and `xtask/`. A change to one of Bento's modules
//! alone leaves it to the run on `main`.
//!
//! The [journeys] are run again when code that the program is built from
//! changes, and when what they run with does. One of them that changes
//! affects nothing else
//! ([ADR 0237](../../docs/adr/0237-walk-through-the-whole-api-with-hurl.md)).

use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
};

use crate::{
    agents, journeys,
    metadata::{Metadata, cargo_metadata},
    upgrade,
};

/// Files that every build reads; `deny.toml`, which the Dependencies job
/// checks every package's dependencies against; and `rename`, which writes
/// the renamed copy of every package that Format and lint compiles. A change
/// to one affects every package. An entry that ends in `/` stands for
/// everything in that directory.
const EVERYTHING: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain",
    "rust-toolchain.toml",
    ".cargo/",
    "clippy.toml",
    ".clippy.toml",
    "rustfmt.toml",
    ".rustfmt.toml",
    ".github/workflows/",
    "deny.toml",
    "xtask/src/rename.rs",
];

/// A package's manifest, which names its dependencies: a change to one is
/// built into the image, and on the minimum Rust version, again.
const MANIFEST: &str = "Cargo.toml";

/// Files that the image's build, or its scan, reads, besides the packages.
const IMAGE_FILES: &[&str] = &["Dockerfile", ".dockerignore", ".github/grype.yaml"];

/// The project's switches: a test of [`PROGRAM`]'s checks that they are its
/// own, and the image carries them.
const SWITCHES: &str = "app.toml";

/// The package of the program that a project ships.
const PROGRAM: &str = "server";

/// Files that the fuzz targets' build reads, besides the packages and
/// their `fuzz/` directories: ClusterFuzzLite's image, build script and
/// settings.
const FUZZ_FILES: &[&str] = &[".clusterfuzzlite/"];

/// What the generators write a module from, and what they wire it into.
/// Nothing compiles what they write until someone runs them, so a change to
/// the code in one of these calls for trying them.
const GENERATORS: &[&str] = &[
    "shared/",
    "framework/",
    "server/",
    "testing/",
    "xtask/src/generate.rs",
    "xtask/src/new_module.rs",
    "xtask/src/new_use_case.rs",
    "xtask/src/templates.rs",
    "xtask/templates/",
];

/// What the journeys run with, besides the program and themselves: its
/// switches, its services, and the command that starts it all.
const JOURNEYS_FILES: &[&str] = &[SWITCHES, "docker-compose.yml", "xtask/src/journeys.rs"];

/// The files that a new project starts with: those that are written for one,
/// and those that it takes from the repository, as
/// `cargo-bento/template/recipe.toml` lists them; and what else the command
/// brings into one. A test of `cargo-bento` compares the two. Those that every build reads are in [`EVERYTHING`].
const PROJECT_FILES: &[&str] = &[
    "cargo-bento/template/",
    "modules/AGENTS.md",
    "modules/CLAUDE.md",
    "modules/orders/",
    "server/",
    ".dockerignore",
    ".editorconfig",
    ".env.example",
    ".gitignore",
    "Dockerfile",
    "LICENSE",
    "app.toml",
    "docker-compose.yml",
    "docker/",
];

/// The code that makes a new project, and that the project is built, checked
/// and tested with. Only the run on `main` tries one for a change to a module
/// of Bento's, which reaches a project through `framework/`.
const PROJECT_CODE: &[&str] = &[
    "cargo-bento/",
    "framework/",
    "shared/",
    "testing/",
    "xtask/",
];

/// Instructions for coding agents, which any folder may hold
/// ([ADR 0031](../../docs/adr/0031-instructions-per-folder.md)).
const AGENT_FILES: &[&str] = &[agents::AGENTS, agents::CLAUDE];

/// The folder of the package that is affected whenever any is: its
/// architecture test reads every package's manifest and migrations, and the
/// code of each module's application crate. In Bento's repository that is
/// the package of the checks, in a project one that calls them, so it is
/// known by its folder and not its name.
const TOOLING: &str = "xtask";

/// The folder of the package that makes new projects, which only Bento's
/// repository has. It is affected whenever any is, too: its tests make
/// projects of the files that are here, whichever package holds them, and
/// look for each file that a project's name.
const MAKER: &str = "cargo-bento";

/// A package's directories that only its own tests, benchmarks, examples
/// and fuzz targets use. A `fuzz/` directory is a cargo-fuzz project, a
/// workspace of its own that no other package builds from.
const TEST_DIRS: &[&str] = &["tests", "benches", "examples", "fuzz"];

/// A workspace package, and the workspace packages it depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    /// Its directory, relative to the workspace root.
    pub dir: PathBuf,
    /// Its normal and build dependencies: the code it is built from.
    pub dependencies: Vec<String>,
    /// Its dev-dependencies: what only its tests, benchmarks and examples
    /// use.
    pub dev_dependencies: Vec<String>,
}

/// What a changed file belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner<'a> {
    /// A file that every build reads.
    Everything,
    /// A file that only the image's build reads.
    Image,
    /// The project's switches, which the image carries, and the program's
    /// tests check.
    Switches(&'a str),
    /// A file that only the fuzz targets' build reads.
    Fuzzing,
    /// A journey, which only the command that runs them reads.
    Journey,
    /// Agents' instructions, the upgrade guide, or a Markdown file outside
    /// every package, which only the tooling package's architecture test
    /// reads.
    Instructions(&'a str),
    /// A package's code.
    Code(&'a str),
    /// A package's tests, benchmarks, examples or fuzz targets.
    Tests(&'a str),
    /// No package: documentation, for instance.
    Nothing,
}

/// What a change affects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Affected {
    /// Whether a file that every build reads changed, which affects every
    /// package.
    pub everything: bool,
    /// The affected packages, by name.
    pub packages: BTreeSet<String>,
    /// Whether the Docker image must be built again.
    pub image: bool,
    /// Whether the build on the minimum Rust version must be checked again.
    pub msrv: bool,
    /// Whether the fuzz targets must be built and run again: a package is
    /// affected, by more than agents' instructions, the upgrade guide or a
    /// Markdown file outside every package, or a file that only their build
    /// reads changed.
    pub fuzz: bool,
    /// Whether what `cargo xtask new-module` and `new-use-case` write must
    /// be tried again.
    pub generators: bool,
    /// Whether a new project must be made and tried again: never where the
    /// workspace has no package that makes one.
    pub project: bool,
    /// Whether the journeys must be run again, on the program that is built
    /// from the change.
    pub journeys: bool,
}

impl Affected {
    /// Every package, the image and the minimum Rust version, whatever
    /// changed.
    pub fn all(packages: &[Package]) -> Self {
        Self {
            everything: true,
            packages: packages
                .iter()
                .map(|package| package.name.clone())
                .collect(),
            image: true,
            msrv: true,
            fuzz: true,
            generators: true,
            project: in_folder(packages, MAKER).is_some(),
            journeys: packages.iter().any(|package| package.name == PROGRAM),
        }
    }

    /// The arguments that select the affected packages for `cargo build`,
    /// `cargo test` or `cargo clippy`: `--workspace` when everything is
    /// affected, otherwise `-p <name>` for each package, which is nothing
    /// when none is.
    pub fn cargo_args(&self) -> Vec<String> {
        if self.everything {
            return vec!["--workspace".to_owned()];
        }
        self.packages
            .iter()
            .flat_map(|name| ["-p".to_owned(), name.clone()])
            .collect()
    }

    /// Lines for `$GITHUB_OUTPUT`, which CI's jobs read: `packages`, the
    /// arguments above, empty when no package is affected; `all`; `image`;
    /// `msrv`; `fuzz`; `generators`; `project`; and `journeys`.
    pub fn github_output(&self) -> String {
        format!(
            "packages={}\nall={}\nimage={}\nmsrv={}\nfuzz={}\ngenerators={}\nproject={}\n\
             journeys={}\n",
            self.cargo_args().join(" "),
            self.everything,
            self.image,
            self.msrv,
            self.fuzz,
            self.generators,
            self.project,
            self.journeys
        )
    }
}

/// `path` as one line of a log ([`one_line`]). A file's name comes from the
/// change.
pub fn printable(path: &Path) -> String {
    one_line(&path.display().to_string())
}

/// `text` as one line of a log: a control character, such as a line break,
/// is escaped. CI's log reads commands from the start of a line.
pub fn one_line(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let escaped: Vec<char> = if c.is_control() {
                c.escape_default().collect()
            } else {
                vec![c]
            };
            escaped
        })
        .collect()
}

/// The package of `packages` whose architecture test runs the checks, if the
/// workspace has one.
fn tooling(packages: &[Package]) -> Option<&Package> {
    in_folder(packages, TOOLING)
}

/// The package of `packages` that is in the folder `dir`.
fn in_folder<'a>(packages: &'a [Package], dir: &str) -> Option<&'a Package> {
    packages
        .iter()
        .find(|package| package.dir == Path::new(dir))
}

/// Whether the file at `path` is one of agents' instructions.
fn instructs_agents(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| AGENT_FILES.iter().any(|agent| name == *agent))
}

/// Whether no build reads the file at `path`, even inside a package, but only
/// the architecture test of [`TOOLING`]: agents' instructions, and the guide
/// to an upgrade, which is in a package so that each project gets it.
fn is_only_checked(path: &Path) -> bool {
    // Those of a new project are for its agents, and here files as any other
    // that `cargo bento new` writes.
    instructs_agents(path) && !path.starts_with(agents::NEW_PROJECT)
        || path == Path::new(upgrade::HERE)
}

/// Whether the file at `path` is a journey, or says what the program is told
/// for them. It is among the tests of the program's package, and no test there
/// reads it.
fn is_journey(path: &Path) -> bool {
    path.starts_with(journeys::FOLDER) && path.extension().is_some_and(|it| it == "hurl")
        || path == Path::new(journeys::SETTINGS)
}

/// What `path`, relative to the workspace root, belongs to.
pub fn owner<'a>(packages: &'a [Package], path: &Path) -> Owner<'a> {
    if is_only_checked(path) {
        return match tooling(packages) {
            Some(tooling) => Owner::Instructions(&tooling.name),
            None => Owner::Nothing,
        };
    }
    if matches_any(path, EVERYTHING) {
        return Owner::Everything;
    }
    if matches_any(path, IMAGE_FILES) {
        return Owner::Image;
    }
    if path == Path::new(SWITCHES) {
        return match packages.iter().find(|package| package.name == PROGRAM) {
            Some(program) => Owner::Switches(&program.name),
            None => Owner::Image,
        };
    }
    if matches_any(path, FUZZ_FILES) {
        return Owner::Fuzzing;
    }
    if is_journey(path) {
        return Owner::Journey;
    }
    let deepest = packages
        .iter()
        .filter(|package| path.starts_with(&package.dir))
        .max_by_key(|package| package.dir.components().count());
    let Some(package) = deepest else {
        // A test of the checks lays a project out from its files.
        if path.starts_with(agents::NEW_PROJECT) {
            return tooling(packages).map_or(Owner::Nothing, |tooling| Owner::Tests(&tooling.name));
        }
        // The architecture test checks a Markdown file's links.
        let markdown = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("md"));
        return match tooling(packages) {
            Some(tooling) if markdown => Owner::Instructions(&tooling.name),
            _ => Owner::Nothing,
        };
    };
    let inside = path.strip_prefix(&package.dir).unwrap_or(path);
    let mut components = inside.components();
    // A file in one of those directories; not a file of that name.
    let in_test_dir = match components.next() {
        Some(Component::Normal(dir)) => {
            TEST_DIRS.iter().any(|test| dir == *test) && components.next().is_some()
        }
        _ => false,
    };
    if in_test_dir {
        Owner::Tests(&package.name)
    } else {
        Owner::Code(&package.name)
    }
}

/// The packages that a change to the files in `changed`, relative to the
/// workspace root, can affect.
pub fn affected(packages: &[Package], changed: &[PathBuf]) -> Affected {
    let mut code = BTreeSet::new();
    let mut tests = BTreeSet::new();
    let mut image = false;
    let mut fuzz = false;
    let mut generators = false;
    let mut project = false;
    let mut journeys = false;
    let mut dependencies = false;
    for path in changed {
        project |= matches_any(path, PROJECT_FILES) && !is_journey(path)
            || matches_any(path, PROJECT_CODE) && !instructs_agents(path);
        journeys |= matches_any(path, JOURNEYS_FILES);
        match owner(packages, path) {
            Owner::Everything => return Affected::all(packages),
            Owner::Image => image = true,
            Owner::Switches(name) => {
                tests.insert(name);
                image = true;
            }
            Owner::Fuzzing => fuzz = true,
            Owner::Journey => journeys = true,
            Owner::Instructions(name) => {
                tests.insert(name);
            }
            Owner::Code(name) => {
                code.insert(name);
                fuzz = true;
                generators |= matches_any(path, GENERATORS);
                dependencies |= path.file_name().is_some_and(|file| file == MANIFEST);
            }
            Owner::Tests(name) => {
                tests.insert(name);
                fuzz = true;
                generators |= matches_any(path, GENERATORS);
            }
            Owner::Nothing => {}
        }
    }

    journeys |= built_from(packages, code.clone()).contains(PROGRAM);
    let mut names = reached_from(packages, code);
    names.extend(tests);
    let maker = in_folder(packages, MAKER);
    let project = project && maker.is_some();
    // Some of what a project starts with is in no package.
    if project || !names.is_empty() {
        let readers = tooling(packages).into_iter().chain(maker);
        names.extend(readers.map(|package| package.name.as_str()));
    }

    Affected {
        everything: false,
        fuzz,
        generators,
        project,
        journeys,
        packages: names.into_iter().map(str::to_owned).collect(),
        image: image || dependencies,
        msrv: dependencies,
    }
}

/// The packages that a change to the code of the packages in `code` reaches:
/// those built from it, and each package with a dev-dependency on one of
/// them, since its tests use it.
pub fn reached_from<'a>(packages: &'a [Package], code: BTreeSet<&'a str>) -> BTreeSet<&'a str> {
    let built = built_from(packages, code);
    let mut reached = built.clone();
    reached.extend(
        packages
            .iter()
            .filter(|package| {
                package
                    .dev_dependencies
                    .iter()
                    .any(|dependency| built.contains(dependency.as_str()))
            })
            .map(|package| package.name.as_str()),
    );
    reached
}

/// `changed`, and every package built from one of them: those that depend
/// on it, directly or not, through normal or build dependencies.
fn built_from<'a>(packages: &'a [Package], changed: BTreeSet<&'a str>) -> BTreeSet<&'a str> {
    let mut built = changed;
    loop {
        let more: Vec<&str> = packages
            .iter()
            .filter(|package| !built.contains(package.name.as_str()))
            .filter(|package| {
                package
                    .dependencies
                    .iter()
                    .any(|dependency| built.contains(dependency.as_str()))
            })
            .map(|package| package.name.as_str())
            .collect();
        if more.is_empty() {
            return built;
        }
        built.extend(more);
    }
}

fn matches_any(path: &Path, entries: &[&str]) -> bool {
    entries.iter().any(|entry| match entry.strip_suffix('/') {
        Some(dir) => path.starts_with(dir),
        None => path == Path::new(entry),
    })
}

/// The workspace's packages, from `cargo metadata`.
pub fn load(root: &Path) -> Result<Vec<Package>, String> {
    Ok(packages_of(&cargo_metadata(root)?))
}

/// The packages of the workspace that `metadata` describes.
pub(crate) fn packages_of(metadata: &Metadata) -> Vec<Package> {
    let names: BTreeSet<&str> = metadata
        .packages
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    metadata
        .packages
        .iter()
        .map(|package| {
            let dir = package.manifest_path.parent().unwrap_or(Path::new(""));
            let dir = dir.strip_prefix(&metadata.workspace_root).unwrap_or(dir);
            let members = |dev: bool| {
                package
                    .dependencies
                    .iter()
                    .filter(|dependency| (dependency.kind.as_deref() == Some("dev")) == dev)
                    .filter(|dependency| names.contains(dependency.name.as_str()))
                    .map(|dependency| dependency.name.clone())
                    .collect()
            };
            Package {
                name: package.name.clone(),
                dir: dir.to_path_buf(),
                dependencies: members(false),
                dev_dependencies: members(true),
            }
        })
        .collect()
}

/// The files that differ from `base`, relative to the workspace root: those
/// that this branch's commits changed since it left `base` (their merge
/// base), those changed and not committed yet, and new files that git does
/// not ignore. A file that was moved counts at both places.
pub fn changed_files(root: &Path, base: &str) -> Result<Vec<PathBuf>, String> {
    let fork = git(root, &["merge-base", base, "HEAD"])?;
    // git names files from the top of the repository. This is the
    // workspace's own place there: empty, unless it is in a subdirectory.
    let prefix = git(root, &["rev-parse", "--show-prefix"])?;
    let prefix = prefix.trim_end_matches('\n');
    let diff = git(
        root,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            fork.trim(),
            "--",
        ],
    )?;
    let untracked = git(
        root,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "--full-name",
            "-z",
        ],
    )?;
    let files: BTreeSet<PathBuf> = diff
        .split('\0')
        .chain(untracked.split('\0'))
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(path.strip_prefix(prefix).unwrap_or(path)))
        .collect();
    Ok(files.into_iter().collect())
}

/// What `git` prints for `args` in `root`.
pub(crate) fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = crate::git_command(root)
        .args(args)
        .output()
        .map_err(|err| format!("could not run git in {}: {err}", root.display()))?;
    if !output.status.success() {
        return Err(format!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout)
        .map_err(|err| format!("git printed a name that is not UTF-8: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_is_shown_on_one_line() {
        assert_eq!(
            printable(Path::new("docs/a\n::error::b.md")),
            "docs/a\\n::error::b.md"
        );
        assert_eq!(printable(Path::new("docs/ok é.md")), "docs/ok é.md");
    }

    fn package(name: &str, dir: &str, dependencies: &[&str], dev: &[&str]) -> Package {
        Package {
            name: name.to_owned(),
            dir: PathBuf::from(dir),
            dependencies: dependencies.iter().map(|name| (*name).to_owned()).collect(),
            dev_dependencies: dev.iter().map(|name| (*name).to_owned()).collect(),
        }
    }

    /// This workspace's shape, smaller: two modules that never depend on
    /// each other, and `server`, which depends on both.
    fn workspace() -> Vec<Package> {
        vec![
            package("kernel", "shared/kernel", &[], &[]),
            package("platform", "shared/platform", &["kernel"], &[]),
            package("users-contracts", "modules/users/contracts", &[], &[]),
            package("users-domain", "modules/users/domain", &["kernel"], &[]),
            package(
                "users-application",
                "modules/users/application",
                &["kernel", "users-contracts", "users-domain"],
                &[],
            ),
            package(
                "users-infrastructure",
                "modules/users/infrastructure",
                &["platform", "users-domain"],
                &[],
            ),
            package("orders-domain", "modules/orders/domain", &["kernel"], &[]),
            package(
                "orders-application",
                "modules/orders/application",
                &["kernel", "orders-domain"],
                &[],
            ),
            package(
                "framework",
                "framework",
                &["platform", "users-application", "users-infrastructure"],
                &[],
            ),
            package(
                "server",
                "server",
                &["framework", "orders-application"],
                &[],
            ),
            package("xtask", "xtask", &[], &[]),
        ]
    }

    fn names(affected: &Affected) -> Vec<&str> {
        affected.packages.iter().map(String::as_str).collect()
    }

    fn changing(paths: &[&str]) -> Affected {
        let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        affected(&workspace(), &paths)
    }

    #[test]
    fn a_change_to_a_module_affects_what_is_built_from_it() {
        let affected = changing(&["modules/users/domain/src/user.rs"]);
        assert_eq!(
            names(&affected),
            [
                "framework",
                "server",
                "users-application",
                "users-domain",
                "users-infrastructure",
                "xtask"
            ]
        );
        assert!(!affected.everything);
        assert!(!affected.image, "the run on main builds it");
        assert!(!affected.msrv);
    }

    /// A project has a package of its own there; Bento's repository has the
    /// checks themselves.
    #[test]
    fn the_package_that_runs_the_checks_is_known_by_its_folder() {
        let mut packages = workspace();
        packages.last_mut().expect("a package").name = "bento-checks".to_owned();
        for (path, reached) in [
            ("server/src/lib.rs", &["bento-checks", "server"][..]),
            ("server/AGENTS.md", &["bento-checks"]),
            ("docs/testing.md", &["bento-checks"]),
        ] {
            let affected = affected(&packages, &[PathBuf::from(path)]);
            assert_eq!(names(&affected), reached, "{path}");
        }
    }

    #[test]
    fn a_change_to_a_shared_crate_affects_every_module_that_uses_it() {
        let affected = changing(&["shared/platform/src/config.rs"]);
        assert_eq!(
            names(&affected),
            [
                "framework",
                "platform",
                "server",
                "users-infrastructure",
                "xtask"
            ]
        );
        assert!(!affected.everything);
    }

    #[test]
    fn a_change_to_tests_affects_only_their_package() {
        let affected = changing(&[
            "modules/users/infrastructure/tests/contract.rs",
            "server/tests/api/users.rs",
        ]);
        assert_eq!(
            names(&affected),
            ["server", "users-infrastructure", "xtask"]
        );
        assert!(
            !affected.image,
            "neither the lockfile nor the Dockerfile changed"
        );
    }

    #[test]
    fn a_change_to_fuzz_targets_affects_only_their_package() {
        // A cargo-fuzz project of its own, which no package builds from:
        // its manifest names none of the workspace's dependencies.
        let affected = changing(&[
            "modules/users/domain/fuzz/fuzz_targets/users_email.rs",
            "modules/users/domain/fuzz/Cargo.toml",
        ]);
        assert_eq!(names(&affected), ["users-domain", "xtask"]);
        assert!(!affected.image && !affected.msrv);
        assert!(affected.fuzz, "the fuzz targets are built and run again");
    }

    #[test]
    fn a_dev_dependency_brings_in_the_package_but_not_its_dependents() {
        let mut packages = workspace();
        packages.push(package("checks", "tools/checks", &[], &["orders-domain"]));
        packages.push(package("report", "tools/report", &["checks"], &[]));
        let affected = affected(
            &packages,
            &[PathBuf::from("modules/orders/domain/src/order.rs")],
        );
        assert_eq!(
            names(&affected),
            [
                "checks",
                "orders-application",
                "orders-domain",
                "server",
                "xtask"
            ]
        );
    }

    #[test]
    fn reads_workspace_packages_from_cargo_metadata() {
        let metadata: Metadata = serde_json::from_str(
            r#"{
                "workspace_root": "/work",
                "target_directory": "/work/target",
                "build_directory": "/work/target",
                "packages": [
                    {"name": "app", "manifest_path": "/work/app/Cargo.toml", "dependencies": [
                        {"name": "lib", "kind": null},
                        {"name": "codegen", "kind": "build"},
                        {"name": "fixtures", "kind": "dev"},
                        {"name": "serde", "kind": null}
                    ]},
                    {"name": "lib", "manifest_path": "/work/libs/lib/Cargo.toml", "dependencies": []},
                    {"name": "codegen", "manifest_path": "/work/codegen/Cargo.toml", "dependencies": []},
                    {"name": "fixtures", "manifest_path": "/work/fixtures/Cargo.toml", "dependencies": []}
                ]
            }"#,
        )
        .unwrap();
        let packages = packages_of(&metadata);
        // A build dependency counts as code; serde is not in the workspace.
        assert_eq!(
            packages[0],
            package("app", "app", &["lib", "codegen"], &["fixtures"])
        );
        assert_eq!(packages[1], package("lib", "libs/lib", &[], &[]));
    }

    #[test]
    fn files_every_build_reads_affect_everything() {
        for path in [
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            "clippy.toml",
            ".github/workflows/ci.yml",
        ] {
            let affected = changing(&[path]);
            assert!(affected.everything, "{path}");
            assert_eq!(affected.packages.len(), workspace().len(), "{path}");
            assert!(affected.image, "{path}");
            assert!(affected.msrv, "{path}");
        }
    }

    #[test]
    fn the_dependency_checks_settings_affect_everything() {
        // deny.toml belongs to no package, but it decides which of every
        // package's dependencies the Dependencies job lets through.
        let affected = changing(&["deny.toml"]);
        assert!(affected.everything);
        assert_eq!(affected.packages.len(), workspace().len());
    }

    #[test]
    fn how_a_project_gets_its_name_affects_everything() {
        // It is xtask's code, but it writes the renamed copy of every
        // package that Format and lint compiles.
        let affected = changing(&["xtask/src/rename.rs"]);
        assert!(affected.everything);
        assert_eq!(affected.packages.len(), workspace().len());

        assert_eq!(names(&changing(&["xtask/src/affected.rs"])), ["xtask"]);
    }

    /// They compile, and pass their tests, on what a new module is built
    /// from and wired into.
    #[test]
    fn the_generators_are_tried_again_when_what_they_write_may_break() {
        for path in [
            "shared/kernel/src/lib.rs",
            "framework/src/module.rs",
            "server/src/lib.rs",
            "server/tests/api/refusals.rs",
            "xtask/src/new_module.rs",
            "xtask/src/templates.rs",
            "xtask/templates/use-case/get/rest.rs.tmpl",
            "Cargo.toml",
        ] {
            assert!(changing(&[path]).generators, "{path}");
        }
        for path in [
            "modules/orders/domain/src/order.rs",
            "xtask/src/affected.rs",
            "shared/AGENTS.md",
            "docs/guides/add-a-module.md",
        ] {
            assert!(!changing(&[path]).generators, "{path}");
        }

        let mut packages = workspace();
        packages.push(package("testing", "testing", &["framework"], &[]));
        let table = PathBuf::from("testing/src/refusals.rs");
        assert!(
            affected(&packages, &[table]).generators,
            "what its tests call"
        );
    }

    /// The same, with the package that makes projects, as only Bento's
    /// repository has it.
    fn with_the_maker() -> Vec<Package> {
        let mut packages = workspace();
        packages.push(package("maker", MAKER, &["xtask"], &[]));
        packages
    }

    /// What it starts with, and the code that it is built with.
    #[test]
    fn a_new_project_is_tried_again_when_one_may_break() {
        let packages = with_the_maker();
        let changing = |path: &str| affected(&packages, &[PathBuf::from(path)]);
        for path in [
            "cargo-bento/src/new.rs",
            "cargo-bento/template/AGENTS.md.tmpl",
            "cargo-bento/template/recipe.toml",
            "framework/src/program.rs",
            "shared/kernel/src/lib.rs",
            "testing/src/refusals.rs",
            "xtask/src/new_module.rs",
            "server/src/orders.rs",
            "server/tests/api/refusals.rs",
            "modules/orders/domain/src/order.rs",
            ".env.example",
            "docker/elasticmq.conf",
            "Cargo.toml",
            // Of agents' instructions, those that a project takes.
            "modules/AGENTS.md",
            "server/AGENTS.md",
        ] {
            assert!(changing(path).project, "{path}");
            // A project makes no other.
            let paths = [PathBuf::from(path)];
            assert!(!affected(&workspace(), &paths).project, "{path}");
        }
        for path in [
            "modules/users/domain/src/user.rs",
            "AGENTS.md",
            "cargo-bento/AGENTS.md",
            "framework/AGENTS.md",
            "xtask/CLAUDE.md",
            "docs/guides/new-project.md",
            "README.md",
        ] {
            assert!(!changing(path).project, "{path}");
        }
        assert!(
            changing("Cargo.lock")
                .github_output()
                .contains("\nproject=true\n")
        );
    }

    /// The program is built from its own code, and from that of each package
    /// that it depends on, directly or not.
    #[test]
    fn the_journeys_run_again_when_the_program_or_what_they_run_with_changes() {
        for path in [
            "server/src/lib.rs",
            "server/Cargo.toml",
            "shared/kernel/src/lib.rs",
            "modules/users/infrastructure/migrations/20260101000000_users.sql",
            "Cargo.lock",
            "app.toml",
            "docker-compose.yml",
            "server/tests/journeys/sign-up.hurl",
            "xtask/src/journeys.rs",
        ] {
            assert!(changing(&[path]).journeys, "{path}");
        }
        for path in [
            "docs/testing.md",
            "server/AGENTS.md",
            "server/tests/api/users.rs",
            "modules/users/infrastructure/tests/contract.rs",
            "xtask/src/affected.rs",
            "Dockerfile",
        ] {
            assert!(!changing(&[path]).journeys, "{path}");
        }
        assert!(
            changing(&["server/src/lib.rs"])
                .github_output()
                .ends_with("\njourneys=true\n")
        );

        let checks = [package("xtask", "xtask", &[], &[])];
        let lock = [PathBuf::from("Cargo.lock")];
        assert!(!affected(&checks, &lock).journeys, "there is no program");
    }

    /// Nothing is compiled from one, and no other test reads it.
    #[test]
    fn a_journey_that_changes_affects_nothing_else() {
        for journey in [
            "server/tests/journeys/sign-up.hurl",
            "server/tests/journeys/settings.env",
        ] {
            let affected = affected(&with_the_maker(), &[PathBuf::from(journey)]);
            assert_eq!(
                affected.github_output(),
                "packages=\nall=false\nimage=false\nmsrv=false\nfuzz=false\ngenerators=false\n\
                 project=false\njourneys=true\n",
                "{journey}"
            );
        }
        // Another file there is one of the package's, as in any folder.
        let other = changing(&["server/tests/journeys/README.md"]);
        assert_eq!(names(&other), ["server", "xtask"]);
        assert!(!other.journeys);
    }

    /// Its tests make projects of the repository's files, whichever package
    /// holds them, and no dependency says so.
    #[test]
    fn the_package_that_makes_projects_is_tested_with_the_files_of_others() {
        let packages = with_the_maker();
        for (path, reached) in [
            (".env.example", &["maker", "xtask"][..]),
            ("server/AGENTS.md", &["maker", "xtask"]),
            ("server/tests/api/orders.rs", &["maker", "server", "xtask"]),
            // One that a project's files name may be gone, or a heading in it.
            ("docs/testing.md", &["maker", "xtask"]),
            ("cargo-bento/AGENTS.md", &["maker", "xtask"]),
            ("docs/diagram.svg", &[]),
        ] {
            let affected = affected(&packages, &[PathBuf::from(path)]);
            assert_eq!(names(&affected), reached, "{path}");
        }
    }

    #[test]
    fn a_package_manifest_affects_only_what_is_built_from_it() {
        let affected = changing(&["modules/orders/domain/Cargo.toml"]);
        assert!(!affected.everything);
        assert_eq!(
            names(&affected),
            ["orders-application", "orders-domain", "server", "xtask"]
        );
        assert!(
            affected.image && affected.msrv,
            "the manifest names its dependencies, which may change what is built"
        );
    }

    #[test]
    fn files_outside_every_package_affect_nothing() {
        let affected = changing(&[".env.example", "docker/elasticmq.conf", "docs/diagram.svg"]);
        assert!(affected.packages.is_empty());
        assert!(!affected.image);
        assert!(affected.cargo_args().is_empty());
        assert_eq!(
            affected.github_output(),
            "packages=\nall=false\nimage=false\nmsrv=false\nfuzz=false\ngenerators=false\n\
             project=false\njourneys=false\n"
        );
    }

    #[test]
    fn instructions_for_agents_affect_only_the_check_that_reads_them() {
        let affected = changing(&[
            "AGENTS.md",
            "CLAUDE.md",
            "modules/AGENTS.md",
            "server/AGENTS.md",
            "server/CLAUDE.md",
            "shared/kernel/AGENTS.md",
            "xtask/AGENTS.md",
            ".github/AGENTS.md",
        ]);
        assert_eq!(names(&affected), ["xtask"]);
        assert!(!affected.image && !affected.msrv && !affected.fuzz);
        assert!(!affected.generators);

        let code = changing(&["server/AGENTS.md", "server/src/AGENTS.rs"]);
        assert_eq!(names(&code), ["server", "xtask"], "only those two names");
        assert!(code.fuzz);

        for path in ["server/tests/api/users.rs", ".clusterfuzzlite/build.sh"] {
            assert!(changing(&["AGENTS.md", path]).fuzz, "{path}");
        }
    }

    /// It is in the framework's package, and no program is built from it.
    #[test]
    fn the_upgrade_guide_affects_only_the_check_that_reads_it() {
        let affected = changing(&["framework/UPGRADE.md"]);
        assert_eq!(names(&affected), ["xtask"]);
        assert!(!affected.image && !affected.msrv && !affected.fuzz);
        assert!(!affected.generators);

        // Only that one.
        for path in ["framework/README.md", "framework/src/UPGRADE.md"] {
            assert!(names(&changing(&[path])).contains(&"server"), "{path}");
        }
    }

    /// The checks' tests lay a project out from them, and the command that
    /// writes them into one has their folder in its own, once it is here.
    #[test]
    fn the_files_of_a_new_project_are_tested_whoever_holds_them() {
        let mut packages = workspace();
        let files = [
            "cargo-bento/template/AGENTS.md",
            "cargo-bento/template/server/CLAUDE.md",
            "cargo-bento/template/README.md",
            "cargo-bento/template/xtask/Cargo.toml",
            "cargo-bento/template/xtask/src/main.rs",
        ];
        for path in files {
            let affected = affected(&packages, &[PathBuf::from(path)]);
            assert_eq!(names(&affected), ["xtask"], "{path}");
        }

        packages.push(package("writer", "cargo-bento", &[], &[]));
        let changing = |path: &str| affected(&packages, &[PathBuf::from(path)]);
        for path in files {
            assert_eq!(names(&changing(path)), ["writer", "xtask"], "{path}");
        }
    }

    #[test]
    fn markdown_files_affect_only_the_check_of_their_links() {
        let affected = changing(&[
            "README.md",
            "CHANGELOG.md",
            "docs/testing.md",
            "docs/adr/0089-check-that-markdown-links-resolve.md",
            ".github/pull_request_template.md",
        ]);
        assert_eq!(names(&affected), ["xtask"]);
        assert!(!affected.image && !affected.msrv && !affected.fuzz);
        assert_eq!(
            affected.github_output(),
            "packages=-p xtask\nall=false\nimage=false\nmsrv=false\nfuzz=false\n\
             generators=false\nproject=false\njourneys=false\n"
        );
    }

    #[test]
    fn the_image_has_files_of_its_own() {
        let affected = changing(&["Dockerfile", ".env.example"]);
        assert!(affected.packages.is_empty());
        assert!(affected.image);
        assert!(!affected.msrv);

        // What the scan ignores is checked by scanning the image again.
        let ignores = changing(&[".github/grype.yaml"]);
        assert!(ignores.packages.is_empty());
        assert!(ignores.image);
        assert!(!ignores.msrv);
    }

    /// A name that the program does not have stops it, in the image too.
    #[test]
    fn the_projects_switches_affect_the_programs_tests_and_the_image() {
        let affected = changing(&["app.toml"]);
        assert_eq!(names(&affected), ["server", "xtask"]);
        assert!(affected.image);
        assert!(!affected.everything && !affected.msrv);
        assert!(!affected.fuzz && !affected.generators);

        // Only the root's: the program reads no other.
        let docs = changing(&["docs/app.toml"]);
        assert!(docs.packages.is_empty() && !docs.image);
    }

    #[test]
    fn the_fuzz_targets_have_files_of_their_own() {
        let affected = changing(&[".clusterfuzzlite/build.sh", ".env.example"]);
        assert!(affected.packages.is_empty());
        assert!(affected.fuzz);
        assert!(!affected.image && !affected.msrv);
        assert_eq!(
            affected.github_output(),
            "packages=\nall=false\nimage=false\nmsrv=false\nfuzz=true\ngenerators=false\n\
             project=false\njourneys=false\n"
        );

        let docs = changing(&["docs/testing.md"]);
        assert!(!docs.fuzz, "nothing they are built from changed");
    }

    #[test]
    fn a_file_belongs_to_the_deepest_package_that_holds_it() {
        let packages = vec![
            package("outer", "tools", &[], &[]),
            package("inner", "tools/inner", &[], &[]),
        ];
        assert_eq!(
            owner(&packages, Path::new("tools/inner/src/lib.rs")),
            Owner::Code("inner")
        );
        assert_eq!(
            owner(&packages, Path::new("tools/src/lib.rs")),
            Owner::Code("outer")
        );
        assert_eq!(
            owner(&packages, Path::new("tools/inner/tests/it.rs")),
            Owner::Tests("inner")
        );
        // Directories match whole names: toolshed is not in tools.
        assert_eq!(
            owner(&packages, Path::new("toolshed/src/lib.rs")),
            Owner::Nothing
        );
        // A file called tests, not a directory of them, is code.
        assert_eq!(
            owner(&packages, Path::new("tools/tests")),
            Owner::Code("outer")
        );
    }

    #[test]
    fn cargo_args_select_the_packages() {
        let some = changing(&["modules/orders/application/src/lib.rs"]);
        assert_eq!(
            some.cargo_args(),
            ["-p", "orders-application", "-p", "server", "-p", "xtask"]
        );
        assert_eq!(
            some.github_output(),
            "packages=-p orders-application -p server -p xtask\nall=false\nimage=false\n\
             msrv=false\nfuzz=true\ngenerators=false\nproject=false\njourneys=true\n"
        );
        let all = changing(&["Cargo.lock"]);
        assert_eq!(all.cargo_args(), ["--workspace"]);
        assert_eq!(
            all.github_output(),
            "packages=--workspace\nall=true\nimage=true\nmsrv=true\nfuzz=true\n\
             generators=true\nproject=false\njourneys=true\n"
        );
    }
}
