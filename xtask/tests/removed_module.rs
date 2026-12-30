//! What `cargo xtask migrations` says of a change that removes a module, or
//! that touches a merged migration of one that stays (ADR 0126), and of one
//! that gives back a package of Bento's (ADR 0204).

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const ORDERS: &str = "modules/orders/infrastructure/migrations/20270101000000_orders.sql";
const NOTES: &str = "modules/orders/infrastructure/migrations/20270102000000_notes.sql";
const USERS: &str = "modules/users/infrastructure/migrations/20270101000001_users.sql";

const XTASK: &str = env!("CARGO_BIN_EXE_xtask");
const CHECK: &[&str] = &["migrations", "--base", "main"];

/// A project whose `main` holds two modules with their migrations. Its
/// folder goes when the test ends, even when it fails.
struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let folder = format!("{name}-{}", std::process::id());
        let project = Self(Path::new(env!("CARGO_TARGET_TMPDIR")).join(folder));
        // Else Cargo would take it for a part of what it is in, if anything.
        project.write("Cargo.toml", "[workspace]\n");
        for migration in [ORDERS, NOTES, USERS] {
            project.write(migration, "SELECT 1;\n");
        }
        project.write("modules/orders/domain/src/lib.rs", "");
        for args in [
            &["init", "--quiet", "--initial-branch", "main"][..],
            &["config", "user.name", "test"],
            &["config", "user.email", "test@example.com"],
        ] {
            project.git(args);
        }
        project.commit();
        project
    }

    fn git(&self, args: &[&str]) {
        let git = self.run("git", args);
        assert!(git.status.success(), "git {args:?}: {git:?}");
    }

    /// Commits all that the project has, on `main`.
    fn commit(&self) {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--message", "As it is"]);
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
        fs::write(path, text).expect("the file");
    }

    fn run(&self, program: &str, args: &[&str]) -> Output {
        let mut command = self.command(program, args);
        command.output().expect("the program runs")
    }

    /// `program`, to run on this project. Git reads no settings but the
    /// project's own, and no variable: a git hook that runs these tests may
    /// name another repository in `GIT_DIR`, and they commit.
    fn command(&self, program: &str, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command
            .args(args)
            .current_dir(&self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("XDG_CONFIG_HOME", self.0.join("none"))
            .env("CARGO_MANIFEST_DIR", self.0.join("xtask"));
        command
    }

    fn check(&self) -> Output {
        self.run(XTASK, CHECK)
    }

    /// What the check says of a change that it passes.
    fn passes(&self) -> String {
        let checked = self.check();
        assert!(checked.status.success(), "{checked:?}");
        String::from_utf8(checked.stdout).expect("UTF-8")
    }

    /// What the check says of a change that it refuses.
    fn refuses(&self) -> String {
        let checked = self.check();
        assert!(!checked.status.success(), "{checked:?}");
        String::from_utf8(checked.stderr).expect("UTF-8")
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_module_that_goes_is_named_with_what_is_left_to_do() {
    let project = Project::new("a-module-goes");
    fs::remove_dir_all(project.0.join("modules/orders")).expect("the module goes");

    let said = project.passes();

    for part in [
        "this change removes the module orders",
        "Drop it by hand once no instance runs a release that has the module",
        "migrations: ok (0 checked)",
    ] {
        assert_eq!(said.matches(part).count(), 1, "{part}\nin: {said}");
    }
}

#[test]
fn migrations_that_go_alone_are_refused_with_how_to_remove_their_module() {
    // One of two goes, then both, while the rest of the module stays.
    for gone in [&[NOTES][..], &[ORDERS, NOTES]] {
        let project = Project::new("migrations-go");
        for migration in gone {
            fs::remove_file(project.0.join(migration)).expect("the migration goes");
        }

        let said = project.refuses();

        for part in [
            "Restore it from main",
            "To remove the module, delete the rest of modules/orders too.",
        ] {
            assert_eq!(said.matches(part).count(), gone.len(), "{part}\nin: {said}");
        }
        for migration in gone {
            assert!(said.contains(migration), "{migration}\nin: {said}");
        }
    }
}

#[test]
fn a_migration_that_is_edited_is_refused_with_no_word_of_removing_its_module() {
    let project = Project::new("a-migration-changes");
    project.write(ORDERS, "SELECT 2;\n");

    let said = project.refuses();

    assert!(said.contains(ORDERS), "{said}");
    assert!(said.contains("Restore it from main"), "{said}");
    assert!(!said.contains("To remove the module"), "{said}");
}

/// A module's schema has its name, so a renamed one starts empty: to the
/// check, one module goes, and another comes with migrations of its own.
#[test]
fn a_module_that_is_renamed_is_one_that_goes_and_another_that_comes() {
    let project = Project::new("a-module-is-renamed");
    fs::rename(
        project.0.join("modules/orders"),
        project.0.join("modules/sales"),
    )
    .expect("the module is renamed");

    let said = project.passes();

    for part in [
        "this change removes the module orders",
        "migrations: ok (2 checked)",
    ] {
        assert!(said.contains(part), "{part}\nin: {said}");
    }
}

/// The schema of a module that goes stays in the database, and is still no
/// other module's to read. On a new database it is not even there.
#[test]
fn a_change_that_removes_a_module_cannot_take_its_tables_over() {
    let project = Project::new("tables-taken-over");
    fs::remove_dir_all(project.0.join("modules/orders")).expect("the module goes");
    project.write(
        "modules/users/infrastructure/migrations/20270102000000_take.sql",
        "INSERT INTO users.totals SELECT customer_id, total FROM orders.orders;\n",
    );

    let said = project.refuses();

    assert!(
        said.contains("another module's data is reached through its contracts"),
        "{said}"
    );
}

/// Each of these variables names another repository to git, or a part of one,
/// as git does to a hook, which may run xtask or its tests. The sixth that
/// xtask leaves out only adds objects to read, which nothing here shows.
#[test]
fn the_repository_that_a_git_hook_is_for_is_not_read_in_place_of_the_projects() {
    let project = Project::new("run-by-a-hook");
    fs::remove_dir_all(project.0.join("modules/orders")).expect("the module goes");
    let said = project.passes();

    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
    ] {
        let mut hooks = project.command(XTASK, CHECK);
        hooks.env(name, project.0.join("another"));
        let checked = hooks.output().expect("the program runs");

        assert!(checked.status.success(), "{name}: {checked:?}");
        assert_eq!(String::from_utf8_lossy(&checked.stdout), said, "{name}");
    }
}

/// Bento's own package runs in its place then, on databases that the copy has
/// migrated.
#[test]
fn a_copy_goes_only_where_the_package_it_came_from_has_its_migrations() {
    let project = Project::new("a-copy-goes");
    let (folder, name) = (
        "modules/access/infrastructure",
        "bento-access-infrastructure",
    );
    let elsewhere = tempfile::tempdir().expect("a folder");
    let theirs = |file: &str, text: &str| {
        let path = elsewhere.path().join(file);
        fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
        fs::write(path, text).expect("the file");
    };
    let package = |name: &str| format!("[package]\nname = \"{name}\"\n");
    theirs("Cargo.toml", &package(name));
    theirs("src/lib.rs", "");
    theirs("migrations/20270101000000_first.sql", "SELECT 1;\n");

    let workspace = |members: &str| {
        let release = env!("CARGO_PKG_VERSION");
        format!(
            "[workspace]\nresolver = \"3\"\nmembers = [{members}]\n\n\
             [workspace.metadata.bento]\nrelease = \"{release}\"\n"
        )
    };
    let uses = format!(
        "\n[dependencies]\n{name} = {{ path = {:?} }}\n",
        elsewhere.path()
    );
    project.write("server/Cargo.toml", &(package("server") + &uses));
    project.write("server/src/lib.rs", "");
    project.write(
        "Cargo.toml",
        &workspace(&format!("\"server\", \"{folder}\"")),
    );
    project.write(&format!("{folder}/Cargo.toml"), &package(name));
    project.write(&format!("{folder}/src/lib.rs"), "");
    let own = format!("{folder}/migrations/20270102000000_ours.sql");
    let first = format!("{folder}/migrations/20270101000000_first.sql");
    for migration in [&first, &own] {
        project.write(migration, "SELECT 1;\n");
    }
    project.commit();

    fs::remove_dir_all(project.0.join(folder)).expect("the copy goes");
    project.write("Cargo.toml", &workspace("\"server\""));

    let said = project.refuses();

    for part in [
        &format!("- {own}: this migration is merged already, on main, and {name}, which takes"),
        "\n1 migration problem(s).",
    ] {
        assert!(said.contains(part), "{part}\nin: {said}");
    }
    assert!(!said.contains(&first), "{said}");

    theirs("migrations/20270102000000_ours.sql", "SELECT 1;\n");
    let said = project.passes();
    assert!(said.contains("migrations: ok (0 checked)"), "{said}");
}
