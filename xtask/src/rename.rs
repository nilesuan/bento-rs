//! `cargo xtask rename <name>`: gives a new project its name, in the copy of
//! Bento's repository that it starts as.
//!
//! The current name is the binary's name in `server/Cargo.toml`. Every
//! occurrence of `<current>-rs` and `<current>` in files tracked by git
//! becomes `<name>`, in their paths too, so that what links to a file still
//! finds it. If the `origin` remote points somewhere new, the repository
//! URL is rewritten to it too.
//!
//! What is Bento's own in every project keeps its name ([`Names`]). So do
//! the files in [`KEEP`], which describe Bento itself, and the migrations:
//! Bento's are merged already, and a merged migration never changes. They
//! hold the name in comments alone.
//!
//! A project that is made from Bento's packages, not as a copy, gets its name
//! by the same rules: [`check_name`] says whether it can have it, and
//! [`Names::rename`] writes it into each file.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use crate::{affected::git, migrations};

/// What [`run`] changed.
#[derive(Debug)]
pub struct Renamed {
    pub from: String,
    /// The files whose text held the name, by the path they have now.
    pub files: Vec<PathBuf>,
    /// The files whose path held the name: the one they had, and the new one.
    pub moved: Vec<(PathBuf, PathBuf)>,
}

/// Files that are left as they are.
const KEEP: &[&str] = &["docs/guides/new-project.md"];

/// The most characters that a name may have.
const LONGEST: usize = 64;

/// Names that a crate of every project's has, or that its code calls one of
/// Bento's packages; the binary must not take one.
const RESERVED: &[&str] = &[
    "checks",
    "framework",
    "kernel",
    "platform",
    "server",
    "testing",
    "web",
    "xtask",
];

/// Names that Cargo refuses for a binary, since its build directory has
/// folders called that. It would then run no command in the project, not
/// even this one, to pick another.
const FORBIDDEN: &[&str] = &["build", "deps", "examples", "incremental"];

pub fn run(root: &Path, new_name: &str) -> Result<Renamed, String> {
    check_name(new_name)?;
    let manifest = read(&root.join("server/Cargo.toml"))?;
    let current =
        binary_name(&manifest).ok_or("could not find the [[bin]] name in server/Cargo.toml")?;
    if current == new_name {
        return Ok(Renamed {
            from: current,
            files: Vec::new(),
            moved: Vec::new(),
        });
    }

    let old_url = repository_url(&read(&root.join("Cargo.toml"))?);
    let new_url = origin_url(root);
    let urls = match (old_url.as_deref(), new_url.as_deref()) {
        (Some(old), Some(new)) if old != new => Some((old, new)),
        _ => None,
    };

    let packages = packages(root, &current)?;
    let names = Names::new(&current, new_name, &packages);

    // Files move before any text changes, so that a rename that a move
    // stopped can run again: `server/Cargo.toml` holds the old name still.
    // Where the new name holds the old one, what had moved must go back
    // first, or its path would be renamed twice.
    let moved = moves(root, &names)?;
    for (from, to) in &moved {
        root.join(to)
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .map_err(|err| format!("could not move {}: {err}", from.display()))?;
        // Git moves it, so that it tracks the new path as it did the old, and
        // `git diff` and `git commit --all` don't pass the file over.
        git(
            root,
            &["mv", "--", &from.to_string_lossy(), &to.to_string_lossy()],
        )?;
    }

    let mut files = Vec::new();
    for relative in files_to_rename(root)? {
        let path = root.join(&relative);
        // Skips binary files, and files deleted but not yet committed.
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let renamed = names.rename(&text, urls);
        if renamed != text {
            fs::write(&path, renamed)
                .map_err(|err| format!("could not write {}: {err}", relative.display()))?;
            files.push(relative);
        }
    }
    Ok(Renamed {
        from: current,
        files,
        moved,
    })
}

/// Whether a file is left as it is: one in [`KEEP`], or a migration.
fn is_kept(relative: &Path) -> bool {
    KEEP.iter().any(|kept| relative == Path::new(kept)) || migrations::module_of(relative).is_some()
}

/// The files whose path holds the name, each with the path it gets. Refuses
/// one that would replace another file.
fn moves(root: &Path, names: &Names) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let exists = |path: &Path| fs::symlink_metadata(root.join(path)).is_ok();
    let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
    for from in files_to_rename(root)? {
        let to = PathBuf::from(names.rename(&from.to_string_lossy(), None));
        // A file deleted but not yet committed has nothing to move.
        if to == from || !exists(&from) {
            continue;
        }
        if exists(&to) || moves.iter().any(|(_, taken)| *taken == to) {
            return Err(format!(
                "{} would become {}, which is another file's path; move one of them first",
                from.display(),
                to.display()
            ));
        }
        moves.push((from, to));
    }
    Ok(moves)
}

/// Whether a project may be called `name`, which names its binary, its
/// database, its image and more: an error says what is wrong with it.
pub fn check_name(name: &str) -> Result<(), String> {
    let well_formed = name.len() <= LONGEST
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if !well_formed {
        return Err(format!(
            "{name:?} is not a valid name: use lowercase letters, digits and single dashes, starting with a letter (for example `acme-api`)"
        ));
    }
    if RESERVED.contains(&name) {
        return Err(format!(
            "{name:?} is already the name of a crate that every project has; pick another"
        ));
    }
    if FORBIDDEN.contains(&name) {
        return Err(format!(
            "{name:?} is a folder of Cargo's build directory, so Cargo refuses a binary called that; pick another"
        ));
    }
    Ok(())
}

/// The name that a project goes by now, and the one that comes in its place.
///
/// While the first is Bento's, some of what holds it is Bento's own, the same
/// in every project, and keeps it (ADR 0117, ADR 0200):
///
/// - each of its packages, such as the kernel's;
/// - the start of each resource's name, `urn:<current>:`, which its built-in
///   policies hold;
/// - the command that makes and updates a project, `cargo <current>`, and its
///   package, `cargo-<current>`;
/// - its table in the root `Cargo.toml`, `[workspace.metadata.<current>]`,
///   which that command and the checks read;
/// - the address of its website, `<current>-rs.dev`: with a project's name in
///   it, the README would send its readers to whoever has that address.
pub struct Names<'a> {
    current: &'a str,
    new: &'a str,
    packages: &'a BTreeSet<String>,
}

impl<'a> Names<'a> {
    /// `new` takes the place of `current`, but in the names of `packages`,
    /// Bento's, which [`packages()`] reads from a copy of its repository.
    pub fn new(current: &'a str, new: &'a str, packages: &'a BTreeSet<String>) -> Self {
        Self {
            current,
            new,
            packages,
        }
    }

    /// `text`, a file's or its path, with the new name: rewrites `urls.0` to
    /// `urls.1`, then every `<current>-rs` and `<current>` that is not
    /// Bento's own to the new name, in a single pass, so that a new name
    /// which holds the old one is safe. A URL given twice stays as it is.
    pub fn rename(&self, text: &str, urls: Option<(&str, &str)>) -> String {
        // A placeholder that cannot occur in a text file, so the new URL is
        // never itself renamed.
        const URL: &str = "\u{0}repository-url\u{0}";
        let text = match urls {
            Some((old, _)) => text.replace(old, URL),
            None => text.to_owned(),
        };

        let mut out = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some(index) = rest.find(self.current) {
            let (before, found) = rest.split_at(index);
            out.push_str(before);
            let kept = self.kept(before, found);
            if kept > 0 {
                out.push_str(&found[..kept]);
                rest = &found[kept..];
                continue;
            }
            out.push_str(self.new);
            let after = &found[self.current.len()..];
            rest = after.strip_prefix("-rs").unwrap_or(after);
        }
        out.push_str(rest);

        match urls {
            Some((_, new_url)) => out.replace(URL, new_url),
            None => out,
        }
    }

    /// How many bytes of `found`, which starts with the old name and follows
    /// `before`, are the name of something of Bento's own.
    fn kept(&self, before: &str, found: &str) -> usize {
        let after = &found[self.current.len()..];
        let ends =
            |rest: &str| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || "-_".contains(c));
        let resource = before.ends_with("urn:") && after.starts_with(':');
        let command_or_table = ["cargo ", "cargo-", "workspace.metadata."]
            .iter()
            .any(|start| before.ends_with(start));
        let website = after.strip_prefix("-rs.dev").is_some_and(ends);
        if resource || website || ends(after) && command_or_table {
            self.current.len()
        } else {
            self.package_at(found).map_or(0, str::len)
        }
    }

    /// The package's name that `text` starts with, or the part of one that a
    /// dash ends, as in `cargo test -p 'bento-users-*'`. Not a longer word
    /// that starts with a package's name.
    fn package_at<'t>(&self, text: &'t str) -> Option<&'t str> {
        let word = text
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .map_or(text, |end| &text[..end]);
        let names_one = if word.ends_with('-') {
            self.packages
                .iter()
                .any(|package| package.starts_with(word))
        } else {
            self.packages.contains(word)
        };
        names_one.then_some(word)
    }
}

/// The names of the packages that start with `<current>-`: Bento's own, in a
/// copy that still has its name. A project's have no such start. It reads the
/// manifests that git tracks under `root`.
pub fn packages(root: &Path, current: &str) -> Result<BTreeSet<String>, String> {
    let start = format!("{current}-");
    let mut packages = BTreeSet::new();
    for path in files_to_rename(root)? {
        if path.file_name().is_none_or(|name| name != "Cargo.toml") {
            continue;
        }
        // One deleted but not yet committed names no package.
        let Ok(manifest) = fs::read_to_string(root.join(&path)) else {
            continue;
        };
        packages.extend(name_in(&manifest, "[package]").filter(|name| name.starts_with(&start)));
    }
    Ok(packages)
}

/// What the project at `root` is called: the name of its binary.
pub(crate) fn name(root: &Path) -> Option<String> {
    binary_name(&read(&root.join("server/Cargo.toml")).ok()?)
}

/// Bento's name, in two parts, so that `rename` leaves it as it is.
const ORIGINAL: &str = concat!("ben", "to");

/// Whether `root` is a checkout of Bento's own repository, which projects are
/// copied from, and not a project's.
pub(crate) fn is_the_original(root: &Path) -> bool {
    name(root).as_deref() == Some(ORIGINAL)
}

/// The `name` of the `[[bin]]` target in a Cargo manifest.
pub fn binary_name(manifest: &str) -> Option<String> {
    name_in(manifest, "[[bin]]")
}

/// The `name` in the first `table` of a Cargo manifest that has one.
fn name_in(manifest: &str, table: &str) -> Option<String> {
    let mut inside = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == table;
        } else if inside && let Some(value) = toml_value(line, "name") {
            return Some(value);
        }
    }
    None
}

/// The workspace `repository` URL in the root manifest.
fn repository_url(manifest: &str) -> Option<String> {
    manifest
        .lines()
        .find_map(|line| toml_value(line.trim(), "repository"))
}

/// The string value of `key = "value"`, if `line` is that.
fn toml_value(line: &str, key: &str) -> Option<String> {
    let value = line
        .strip_prefix(key)?
        .trim_start()
        .strip_prefix('=')?
        .trim();
    Some(value.strip_prefix('"')?.strip_suffix('"')?.to_owned())
}

/// The `origin` remote as an `https://` URL without credentials or `.git`.
fn origin_url(root: &Path) -> Option<String> {
    let output = crate::git_command(root)
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    normalize_remote(String::from_utf8(output.stdout).ok()?.trim())
}

fn normalize_remote(url: &str) -> Option<String> {
    let https = if let Some(rest) = url.strip_prefix("git@") {
        let (host, path) = rest.split_once(':')?;
        format!("https://{host}/{path}")
    } else {
        let rest = url.strip_prefix("https://")?;
        let (authority, path) = rest.split_once('/')?;
        // Drop credentials: https://user:token@host/path.
        let host = authority.rsplit('@').next().unwrap_or(authority);
        format!("https://{host}/{path}")
    };
    let https = https.trim_end_matches('/');
    Some(https.strip_suffix(".git").unwrap_or(https).to_owned())
}

/// The files that git tracks, but for those that keep Bento's name.
fn files_to_rename(root: &Path) -> Result<Vec<PathBuf>, String> {
    let output = crate::git_command(root)
        .args(["ls-files", "-z"])
        .output()
        .map_err(|err| format!("could not run git: {err}"))?;
    if !output.status.success() {
        return Err("`git ls-files` failed; run this inside the project's git checkout".to_owned());
    }
    Ok(output
        .stdout
        .split(|&byte| byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
        .filter(|path| !is_kept(path))
        .collect())
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|err| format!("could not read {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Fixture, agents};

    /// A project called `alpha` that holds `files` too, all tracked by git.
    fn project(files: &[(&str, &str)]) -> Fixture {
        let project = Fixture::new();
        project.write("Cargo.toml", "[workspace]\nmembers = [\"server\"]\n");
        project.write("server/Cargo.toml", "[[bin]]\nname = \"alpha\"\n");
        for (path, text) in files {
            project.write(path, text);
        }
        git(&project.0, &["init", "--quiet"]).expect("a repository");
        git(&project.0, &["add", "--all"]).expect("tracked files");
        project
    }

    fn text(project: &Fixture, path: &str) -> String {
        fs::read_to_string(project.0.join(path)).expect("a file")
    }

    #[test]
    fn leaves_every_migration_as_it_is() {
        let migration = "modules/users/infrastructure/migrations/20261201000000_alpha.sql";
        let sql = "-- What it acted on: urn:alpha::users:user/<id>.\nSELECT 1;\n";
        let project = project(&[(migration, sql), ("README.md", "# alpha\n")]);

        let renamed = run(&project.0, "shop").expect("a rename");

        assert_eq!(text(&project, "README.md"), "# shop\n");
        assert_eq!(text(&project, migration), sql);
        assert_eq!(
            renamed.files,
            ["README.md", "server/Cargo.toml"].map(PathBuf::from)
        );
        assert!(renamed.moved.is_empty());
    }

    /// A project would keep Bento's name where SQL holds it: in the name of
    /// a database role, say, which it does not have.
    #[test]
    fn the_originals_migrations_hold_its_name_in_comments_alone() {
        let root = crate::workspace_root();
        if !is_the_original(&root) {
            return; // A project's migrations may say what they like.
        }
        for migration in migrations::all(&root).expect("the migrations") {
            let sql = read(&root.join(&migration.path)).expect("a migration");
            for (line, sql) in (1..).zip(sql.lines()) {
                let code = sql.split("--").next().unwrap_or(sql);
                assert!(
                    !code.contains(ORIGINAL),
                    "{}:{line} holds Bento's name outside a comment, and a project would \
                     keep it, since `cargo xtask rename` leaves migrations as they are: leave the \
                     name out",
                    migration.path.display()
                );
            }
        }
    }

    /// The `AGENTS.md` files hold the name, and a longer one takes room that
    /// they have here: a project's first `cargo test` would then fail.
    #[test]
    fn the_originals_instructions_leave_room_for_the_longest_name() {
        let root = crate::workspace_root();
        if !is_the_original(&root) {
            return; // A project's hold its own name, and `agents` counts them.
        }
        let longest = "x".repeat(LONGEST);
        check_name(&longest).expect("a name that a project may have");
        let (mut files, unreadable) = agents::read(&root);
        assert_eq!(unreadable, Vec::<String>::new());
        assert!(files.iter().any(|file| file.path == agents::AGENTS));
        let packages = packages(&root, ORIGINAL).expect("the manifests");
        let names = Names::new(ORIGINAL, &longest, &packages);
        for file in &mut files {
            file.text = names.rename(&file.text, None);
        }

        let problems = agents::problems(&files);

        assert!(
            problems.is_empty(),
            "`cargo xtask architecture` would refuse a new project whose name has {LONGEST} \
             characters, the most that `cargo xtask rename` takes: {problems:#?}"
        );
    }

    #[test]
    fn moves_a_file_that_has_the_name_to_where_its_links_point() {
        let project = project(&[
            (
                "docs/README.md",
                "[1](1-ship-alpha.md), [2](alpha-rs/2.md)\n",
            ),
            ("docs/1-ship-alpha.md", "# Ship alpha\n"),
            ("docs/alpha-rs/2.md", "# Two\n"),
        ]);

        let mut renamed = run(&project.0, "shop").expect("a rename");

        assert_eq!(
            text(&project, "docs/README.md"),
            "[1](1-ship-shop.md), [2](shop/2.md)\n"
        );
        assert_eq!(text(&project, "docs/1-ship-shop.md"), "# Ship shop\n");
        assert_eq!(text(&project, "docs/shop/2.md"), "# Two\n");
        assert!(!project.0.join("docs/1-ship-alpha.md").exists());
        assert!(!project.0.join("docs/alpha-rs/2.md").exists());
        renamed.moved.sort();
        assert_eq!(
            renamed.moved,
            [
                ("docs/1-ship-alpha.md", "docs/1-ship-shop.md"),
                ("docs/alpha-rs/2.md", "docs/shop/2.md"),
            ]
            .map(|(from, to)| (PathBuf::from(from), PathBuf::from(to)))
        );
        // An untracked file is one that `git commit --all` leaves out.
        assert_eq!(
            git(&project.0, &["ls-files", "docs"]).expect("the tracked files"),
            "docs/1-ship-shop.md\ndocs/README.md\ndocs/shop/2.md\n"
        );
    }

    #[test]
    fn a_file_deleted_but_not_yet_committed_stays_deleted() {
        let project = project(&[("docs/alpha.md", "One\n")]);
        fs::remove_file(project.0.join("docs/alpha.md")).expect("a file to delete");

        let renamed = run(&project.0, "shop").expect("a rename");

        assert!(renamed.moved.is_empty());
        assert!(!project.0.join("docs/shop.md").exists());
    }

    #[test]
    fn refuses_to_put_a_file_in_anothers_place_and_changes_nothing() {
        for other in ["docs/shop.md", "docs/alpha-rs.md"] {
            let files = [
                ("README.md", "# alpha\n"),
                // Git lists it first, and it is free to move.
                ("docs/1-alpha.md", "First\n"),
                ("docs/alpha.md", "One\n"),
                (other, "Another\n"),
            ];
            let project = project(&files);

            let refusal = run(&project.0, "shop").expect_err("two files, one path");

            assert!(refusal.contains("docs/shop.md"), "{refusal}");
            for (path, unchanged) in files {
                assert_eq!(text(&project, path), unchanged);
            }
        }
    }

    #[test]
    fn a_rename_that_a_move_stopped_changed_no_text_and_can_run_again() {
        let project = project(&[("README.md", "# alpha\n"), ("docs/alpha.md", "One\n")]);
        // Git moves nothing while another of its commands holds this file, or
        // left it behind.
        let lock = project.0.join(".git/index.lock");
        fs::write(&lock, "").expect("a lock");

        run(&project.0, "shop").expect_err("a repository in use");

        assert_eq!(text(&project, "README.md"), "# alpha\n");
        assert_eq!(text(&project, "docs/alpha.md"), "One\n");

        fs::remove_file(&lock).expect("a lock to remove");
        run(&project.0, "shop").expect("a rename");

        assert_eq!(text(&project, "README.md"), "# shop\n");
        assert_eq!(text(&project, "docs/shop.md"), "One\n");
    }

    /// `text`, once a project called `alpha`, with two packages of its own
    /// name, is called `new`.
    fn renamed(text: &str, new: &str, urls: Option<(&str, &str)>) -> String {
        let packages = ["alpha-kernel", "alpha-users-domain"]
            .map(str::to_owned)
            .into();
        Names::new("alpha", new, &packages).rename(text, urls)
    }

    #[test]
    fn renames_both_forms_in_one_pass() {
        assert_eq!(
            renamed("alpha-rs uses alpha; ALPHA stays", "beta", None),
            "beta uses beta; ALPHA stays"
        );
        // A new name that contains the old one is not renamed twice.
        assert_eq!(
            renamed("alpha alpha-rs", "alpha-two", None),
            "alpha-two alpha-two"
        );
    }

    #[test]
    fn a_resources_name_starts_as_it_did() {
        assert_eq!(
            renamed("urn:alpha::orders:order/* of alpha", "beta", None),
            "urn:alpha::orders:order/* of beta"
        );
        // Another scheme's name, or one that only starts the same way.
        assert_eq!(
            renamed("urn:alpha-rs: postgres:alpha: alpha:", "beta", None),
            "urn:beta: postgres:beta: beta:"
        );
    }

    /// A project has them whatever it is called, and its updates come by them.
    #[test]
    fn the_command_and_its_table_keep_their_names() {
        assert_eq!(
            renamed(
                "`cargo alpha new alpha`, cargo-alpha/README.md, \"cargo-alpha\"",
                "beta",
                None
            ),
            "`cargo alpha new beta`, cargo-alpha/README.md, \"cargo-alpha\""
        );
        assert_eq!(
            renamed(
                "[workspace.metadata.alpha]\n[workspace.metadata.alpha.crates]\n",
                "beta",
                None
            ),
            "[workspace.metadata.alpha]\n[workspace.metadata.alpha.crates]\n"
        );
        assert_eq!(
            renamed(
                "cargo alphas, cargo-alpha-rs, metadata.alpha, cargo run -- alpha",
                "beta",
                None
            ),
            "cargo betas, cargo-beta, metadata.beta, cargo run -- beta"
        );
    }

    /// It is Bento's in every project. The one with a project's name in it
    /// may be anyone's.
    #[test]
    fn the_websites_address_stays() {
        assert_eq!(
            renamed(
                "[Docs](https://alpha-rs.dev/docs/) of alpha-rs, on alpha-rs.dev.",
                "beta",
                None
            ),
            "[Docs](https://alpha-rs.dev/docs/) of beta, on alpha-rs.dev."
        );
        // Others that only start the same way.
        assert_eq!(
            renamed("alpha.dev, alpha-rs.device, alpha-rs.dev-1", "beta", None),
            "beta.dev, beta.device, beta.dev-1"
        );
    }

    #[test]
    fn a_url_given_twice_stays() {
        let url = "https://github.com/someone/alpha-rs";
        assert_eq!(
            renamed(
                &format!("alpha is made with {url}"),
                "shop",
                Some((url, url))
            ),
            format!("shop is made with {url}")
        );
    }

    #[test]
    fn a_package_keeps_its_name_and_a_word_that_starts_with_one_does_not() {
        assert_eq!(
            renamed(
                "`cargo test -p alpha-kernel`, \"alpha-kernel\"; alpha-kernels, alpha-kernel-2",
                "beta",
                None
            ),
            "`cargo test -p alpha-kernel`, \"alpha-kernel\"; beta-kernels, beta-kernel-2"
        );
        assert_eq!(
            renamed(
                "-p 'alpha-users-*', `alpha-<module>`; alpha-users, alpha-files-*, alpha",
                "beta",
                None
            ),
            "-p 'alpha-users-*', `alpha-<module>`; beta-users, beta-files-*, beta"
        );
    }

    /// The lock file holds its packages in order, and `--locked` refuses one
    /// that does not.
    #[test]
    fn the_packages_that_are_kept_are_those_of_the_manifests() {
        let kernel = "[package]\nname = \"alpha-kernel\"\n\n[lib]\nname = \"kernel\"\n";
        let lock = "[[package]]\nname = \"alpha-kernel\"\n\n[[package]]\nname = \"zeta\"\n";
        let project = project(&[
            ("kernel/Cargo.toml", kernel),
            ("Cargo.lock", lock),
            ("compose.yml", "bucket: alpha-files\n"),
        ]);

        run(&project.0, "shop").expect("a rename");

        assert_eq!(text(&project, "kernel/Cargo.toml"), kernel);
        assert_eq!(text(&project, "Cargo.lock"), lock);
        assert_eq!(text(&project, "compose.yml"), "bucket: shop-files\n");
        assert_eq!(
            text(&project, "server/Cargo.toml"),
            "[[bin]]\nname = \"shop\"\n"
        );
    }

    #[test]
    fn rewrites_the_repository_url_first() {
        let urls = Some((
            "https://github.com/someone/alpha-rs",
            "https://github.com/me/shop",
        ));
        assert_eq!(
            renamed(
                "see https://github.com/someone/alpha-rs/issues, alpha",
                "shop",
                urls
            ),
            "see https://github.com/me/shop/issues, shop"
        );
    }

    #[test]
    fn reads_names_from_manifests() {
        let manifest =
            "[package]\nname = \"server\"\n\n[[bin]]\nname = \"alpha\"\npath = \"src/main.rs\"\n";
        assert_eq!(binary_name(manifest).as_deref(), Some("alpha"));
        assert_eq!(
            repository_url(
                "[workspace.package]\nrepository = \"https://github.com/someone/alpha-rs\"\n"
            )
            .as_deref(),
            Some("https://github.com/someone/alpha-rs")
        );
    }

    #[test]
    fn normalizes_remotes() {
        for (remote, expected) in [
            ("git@github.com:me/shop.git", "https://github.com/me/shop"),
            (
                "https://github.com/me/shop.git",
                "https://github.com/me/shop",
            ),
            (
                "https://x-access-token:secret@github.com/me/shop",
                "https://github.com/me/shop",
            ),
        ] {
            assert_eq!(
                normalize_remote(remote).as_deref(),
                Some(expected),
                "{remote}"
            );
        }
        assert_eq!(normalize_remote("/local/path"), None);
    }

    #[test]
    fn keeps_the_guide_that_starts_a_project() {
        assert!(is_kept(Path::new("docs/guides/new-project.md")));
        assert!(!is_kept(Path::new("README.md")));
    }

    #[test]
    fn validates_names() {
        for good in ["shop", "acme-api", "app2"] {
            assert!(check_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Shop",
            "2shop",
            "shop-",
            "shop--api",
            "shop_api",
            "server",
            "framework",
            "checks",
            "testing",
        ] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
        assert!(check_name(&"x".repeat(64)).is_ok());
        assert!(check_name(&"x".repeat(65)).is_err());
    }

    #[test]
    fn refuses_what_cargo_forbids_a_binary_to_be_called() {
        for name in ["build", "deps", "examples", "incremental"] {
            let refusal = check_name(name).unwrap_err();
            assert!(refusal.contains("Cargo refuses"), "{name}: {refusal}");
        }
        // Only the whole name is a folder's.
        assert!(check_name("build-api").is_ok());
    }
}
