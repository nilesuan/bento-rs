//! The checks and the generators in a project that takes Bento as packages,
//! from outside its workspace (ADR 0200): one with the example module, and
//! one that has no module of its own yet.
//!
//! The project is laid out from this repository's own files, and nothing of
//! it is compiled, so that these tests stay fast.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::panic)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use checks::{architecture, migrations, new_migration, new_module, new_use_case, workspace_root};
use tempfile::TempDir;
use time::UtcDateTime;

/// What a project calls each of the packages that its crates name, the
/// package, and its folder in this repository.
const NAMED: [(&str, &str, &str); 6] = [
    ("framework", "bento-framework", "framework"),
    ("kernel", "bento-kernel", "shared/kernel"),
    ("platform", "bento-platform", "shared/platform"),
    ("web", "bento-web", "shared/web"),
    ("testing", "bento-testing", "testing"),
    ("checks", "bento-checks", "xtask"),
];

/// The files that a new project has and this repository has not: its `xtask`,
/// and its program's tests.
const TEMPLATE: &str = "cargo-bento/template";

/// The example module, a use case of its, and the program's tests of it.
const EXAMPLE: &str = "modules/orders";
const GET_ORDER: &str = "modules/orders/application/src/get_order.rs";
const ITS_TESTS: &str = "server/tests/api/orders.rs";

/// Whether this repository has the file `path`, of what a project is laid out
/// from. A project that was made from a clone of it may have taken that out,
/// and so has nothing here to test.
fn is_here(path: &str) -> bool {
    let program = fs::read_to_string(workspace_root().join("server/Cargo.toml"));
    let original = program.is_ok_and(|text| text.contains(concat!("name = \"ben", "to\"")));
    let is_here = workspace_root().join(path).is_file();
    assert!(
        is_here || !original,
        "{path} is gone: lay a project out from what took its place"
    );
    is_here
}

/// A project's folder, which goes when the test ends, even when it fails.
struct Project(TempDir);

impl Project {
    /// A project with the example module, `orders`, where it is here.
    fn new() -> Option<Self> {
        if !(is_here(GET_ORDER) && is_here(ITS_TESTS)) {
            return None;
        }
        let project = Self::laid_out(true)?;
        copy(
            &workspace_root().join(EXAMPLE),
            &project.path().join(EXAMPLE),
            &as_a_projects,
        );
        let its_tests = fs::read_to_string(workspace_root().join(ITS_TESTS));
        project.write(ITS_TESTS, &its_tests.expect("the example's tests"));
        let layers = ["domain", "application", "infrastructure", "api"];
        for (line, below) in [
            (
                |layer| format!("    \"modules/orders/{layer}\","),
                "members = [",
            ),
            (
                |layer| format!("orders-{layer} = {{ path = \"modules/orders/{layer}\" }}"),
                "[workspace.dependencies]",
            ),
        ] as [(fn(&str) -> String, &str); 2]
        {
            project.add("Cargo.toml", below, &layers.map(line).join("\n"));
        }
        let uses = layers.map(|layer| format!("orders-{layer}.workspace = true"));
        project.add("server/Cargo.toml", "[dependencies]", &uses.join("\n"));
        Some(project)
    }

    /// A project whose one crate, but for its `xtask`, is the program.
    fn without_the_example() -> Option<Self> {
        Self::laid_out(false)
    }

    /// The program and the `xtask` of a project, whose tests name the
    /// `example` or not.
    fn laid_out(example: bool) -> Option<Self> {
        if !is_here(&format!("{TEMPLATE}/xtask/Cargo.toml")) {
            return None;
        }
        let project = Self(tempfile::tempdir().expect("a folder"));
        let (here, root) = (workspace_root(), project.path());
        copy(&here.join("server"), &root.join("server"), &as_a_projects);
        // This repository's program has tests of its own.
        fs::remove_dir_all(root.join("server/tests")).expect("its tests");
        copy(&here.join(TEMPLATE), root, &|path, text| {
            as_a_projects(path, text).map(|text| marked(&text, example))
        });
        project.write("Cargo.toml", &root_manifest());
        // The program's tests use what Bento gives them, and name none of
        // the crates that this repository's do.
        let server = project.read("server/Cargo.toml");
        let kept: Vec<&str> = server
            .lines()
            .filter(|line| !names_a_module(line))
            .collect();
        project.write("server/Cargo.toml", &(kept.join("\n") + "\n"));
        Some(project)
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path().join(path)).unwrap_or_else(|err| panic!("{path}: {err}"))
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.path().join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
        fs::write(path, text).expect("the file");
    }

    /// Adds `lines` to the file at `path`, below its first line that is
    /// `below`.
    fn add(&self, path: &str, below: &str, lines: &str) {
        let text = self.read(path);
        let below = format!("\n{below}\n");
        let (before, after) = text
            .split_once(&below)
            .unwrap_or_else(|| panic!("{path} has no line `{}`", below.trim()));
        self.write(path, &format!("{before}{below}{lines}\n{after}"));
    }

    /// Has the crate in the folder `krate` name one of Bento's packages in
    /// `section` of its manifest, from a repository, as a project does. The
    /// check asks nobody what is there.
    fn name(&self, krate: &str, section: &str, package: &str) {
        let manifest = format!("{krate}/Cargo.toml");
        let named = format!("\n[{section}.{package}]\ngit = \"https://example.com/repository\"\n");
        self.write(&manifest, &(self.read(&manifest) + &named));
    }

    fn violations(&self) -> Vec<String> {
        architecture::check(self.path()).expect("the project can be read")
    }

    /// Runs `cargo xtask <arguments>` as Cargo starts it here.
    fn xtask(&self, arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args(arguments)
            .env("CARGO_MANIFEST_DIR", self.path().join("xtask"))
            .current_dir(self.path())
            .output()
            .expect("xtask runs")
    }
}

/// Copies the folder `from`, as `text` leaves each of its files that is text,
/// or leaves it out.
fn copy(from: &Path, to: &Path, text: &dyn Fn(&Path, String) -> Option<String>) {
    fs::create_dir_all(to).expect("the folder");
    for entry in fs::read_dir(from).unwrap_or_else(|err| panic!("{}: {err}", from.display())) {
        let entry = entry.expect("an entry");
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if from.is_dir() {
            copy(&from, &to, text);
        } else if let Ok(read) = fs::read_to_string(&from)
            && let Some(kept) = text(&from, read)
        {
            fs::write(&to, kept).expect("the file");
        }
    }
}

/// A file of this repository as a project has it: no document of Bento's, and
/// a manifest that leaves out what is Bento's to say.
fn as_a_projects(path: &Path, text: String) -> Option<String> {
    if path.extension().is_some_and(|extension| extension == "md") {
        return None;
    }
    if path.file_name().is_none_or(|name| name != "Cargo.toml") {
        return Some(text);
    }
    let kept: Vec<&str> = text.lines().filter(|line| !is_ours(line)).collect();
    Some(kept.join("\n") + "\n")
}

/// A file of the template without the lines that mark what goes with the
/// example, and without what they mark where the project has no `example`.
fn marked(text: &str, example: bool) -> String {
    let mut inside = false;
    let mut kept = String::new();
    for line in text.lines() {
        match line.trim() {
            "// example:start" => inside = true,
            "// example:end" => inside = false,
            _ if inside && !example => {}
            _ => kept.extend([line, "\n"]),
        }
    }
    kept
}

/// Whether a line of a manifest names a crate of a module.
fn names_a_module(line: &str) -> bool {
    [
        "-contracts",
        "-domain",
        "-application",
        "-infrastructure",
        "-api",
    ]
    .iter()
    .any(|layer| {
        line.split(['.', ' '])
            .next()
            .is_some_and(|name| name.ends_with(layer))
    })
}

/// Whether a line of a manifest says who may use Bento, or where it is from,
/// which is not a project's to say.
fn is_ours(line: &str) -> bool {
    line.starts_with("license") || line.starts_with("repository")
}

/// The root manifest of a project that has no module: this repository's, with
/// Bento's packages by their path here.
fn root_manifest() -> String {
    let here = workspace_root();
    let ours = fs::read_to_string(here.join("Cargo.toml")).expect("the root manifest");
    let (_, rest) = ours.split_once("\n]\n").expect("the end of `members`");
    let external = rest
        .lines()
        .filter(|line| !line.contains("path = \"") && !is_ours(line))
        .collect::<Vec<_>>()
        .join("\n");
    let packages = NAMED.map(|(name, package, folder)| {
        let folder = here.join(folder);
        format!("{name} = {{ package = \"{package}\", path = {folder:?} }}")
    });
    format!(
        "[workspace]\nresolver = \"3\"\nmembers = [\n    \"server\",\n    \"xtask\",\n]\n{}\n",
        external.replacen(
            "\n[workspace.dependencies]\n",
            &format!("\n[workspace.dependencies]\n{}\n", packages.join("\n")),
            1
        )
    )
}

/// 2027-01-01T12:00:00Z.
fn noon() -> UtcDateTime {
    UtcDateTime::from_unix_timestamp(1_798_804_800).expect("a time")
}

#[test]
fn a_project_passes_the_checks_with_the_example_and_without_a_module() {
    if let Some(project) = Project::new() {
        assert_eq!(project.violations(), [""; 0]);
    }
    if let Some(project) = Project::without_the_example() {
        assert!(!project.path().join("modules").exists());
        assert_eq!(project.violations(), [""; 0]);
    }
}

/// The kernel is where Cargo keeps it, and the check that use cases ask their
/// `Authorizer` reads it there: a trait of its may give a type the function
/// that asks.
#[test]
fn a_use_case_that_asks_nobody_is_refused() {
    let Some(project) = Project::new() else {
        return;
    };
    let text = project.read(GET_ORDER);
    let asks = text
        .lines()
        .find(|line| line.contains("authorize_or_hide"))
        .expect("the example asks");
    project.write(GET_ORDER, &text.replace(asks, "        self"));

    let found = project.violations();

    assert!(
        found.iter().any(|said| said.contains(GET_ORDER)),
        "{found:#?}"
    );
}

/// A project's crates name the few packages that Bento keeps for them, each
/// where its role may, and no other.
#[test]
fn a_projects_crates_name_few_of_the_packages_and_each_in_its_place() {
    let Some(project) = Project::new() else {
        return;
    };
    let (normal, tests) = ("dependencies", "dev-dependencies");
    // In two parts, so that a copy of this repository that has another name
    // keeps them, whatever packages it has.
    let testing = concat!("bento-", "testing");
    let unknown = concat!("bento-", "anything");
    let its_own_port = "Declare the port that orders needs in its own domain";
    let cases = [
        // By the roles that their names give them.
        (
            "modules/orders/domain",
            normal,
            "bento-platform",
            "but domain may only depend on kernel.",
        ),
        (
            "modules/orders/application",
            normal,
            "bento-framework",
            "but application may only depend on kernel and its own module's domain and contracts.",
        ),
        (
            "modules/orders/api",
            normal,
            "bento-framework",
            "but api may only depend on kernel, web and its own module's application.",
        ),
        (
            "xtask",
            normal,
            "bento-kernel",
            "but xtask must not depend on another of these crates than the checks.",
        ),
        // What is for the program's tests, and for `xtask`.
        (
            "server",
            normal,
            testing,
            "but testing is for the tests of the program alone",
        ),
        (
            "modules/orders/infrastructure",
            tests,
            testing,
            "in its tests, but testing is for the tests of the program alone",
        ),
        (
            "modules/orders/api",
            normal,
            "bento-checks",
            "but only xtask and cargo-bento use the checks.",
        ),
        (
            "server",
            tests,
            "bento-checks",
            "in its tests, but only xtask and cargo-bento use the checks.",
        ),
        // The crates of Bento's modules, in tests too, and what is none of
        // its packages.
        (
            "modules/orders/domain",
            normal,
            "bento-users-domain",
            its_own_port,
        ),
        (
            "modules/orders/api",
            tests,
            "bento-users-domain",
            its_own_port,
        ),
        (
            "server",
            normal,
            "bento-users-domain",
            "Use what `framework` passes on of it",
        ),
        (
            "server",
            tests,
            "bento-users-contracts",
            "The program's tests use what bento-testing gives them.",
        ),
        (
            "xtask",
            tests,
            "bento-users-domain",
            "All that xtask needs is in bento-checks.",
        ),
        (
            "server",
            normal,
            unknown,
            "which is none of Bento's packages that a project names",
        ),
    ];
    for (krate, section, package, _) in cases {
        project.name(krate, section, package);
    }
    // And where it may be.
    project.name("server", tests, testing);

    let found = project.violations();

    for (krate, _, package, said) in cases {
        let name = krate.trim_start_matches("modules/").replace('/', "-");
        let start = format!("{name} ({krate}) depends on {package}");
        let matching = found
            .iter()
            .filter(|message| message.starts_with(&start) && message.contains(said))
            .count();
        assert_eq!(matching, 1, "{start} … {said}\n\n{found:#?}");
    }
    assert_eq!(found.len(), cases.len(), "{found:#?}");
}

/// A package of Bento's that a project takes over is a crate of its
/// workspace, where it was in Bento's, and names what it named there.
#[test]
fn a_package_that_a_project_takes_over_names_what_it_did() {
    let Some(project) = Project::new() else {
        return;
    };
    let krate = "modules/users/application";
    let as_it_was = |_: &Path, text| Some(text);
    copy(
        &workspace_root().join(krate),
        &project.path().join(krate),
        &as_it_was,
    );
    project.add("Cargo.toml", "members = [", &format!("    \"{krate}\","));
    let outside = ["contracts", "domain", "infrastructure"].map(|layer| {
        let folder = workspace_root().join("modules/users").join(layer);
        format!("users-{layer} = {{ package = \"bento-users-{layer}\", path = {folder:?} }}")
    });
    project.add(
        "Cargo.toml",
        "[workspace.dependencies]",
        &outside.join("\n"),
    );
    // Its manifest is as it was, and so the root says what it asks of it.
    project.add(
        "Cargo.toml",
        "[workspace.package]",
        "license = \"MIT\"\nrepository = \"https://example.com/shop\"",
    );
    assert_eq!(project.violations(), [""; 0]);

    // It is held to the rules of its role, and the program does not wire it.
    project.name(krate, "dependencies", "bento-users-infrastructure");
    project.write(
        "server/Cargo.toml",
        &(project.read("server/Cargo.toml")
            + "\n[dependencies.bento-users-application]\npath = \"../modules/users/application\"\n"),
    );
    let found = project.violations();
    for said in [
        "bento-users-application (modules/users/application) depends on \
         bento-users-infrastructure, but application may only depend on kernel",
        "server (server) depends on bento-users-application (modules/users/application), but \
         framework depends on users too, and a module is wired in one place",
    ] {
        assert!(
            found.iter().any(|message| message.starts_with(said)),
            "{said}\n\n{found:#?}"
        );
    }
    assert_eq!(found.len(), 2, "{found:#?}");
}

/// What the generators write in `project` is whole, and passes the checks.
fn generates(project: &Project) {
    let root = project.path();

    let made = new_module::write(root, "menagerie", Some("arctic_fox"), noon()).expect("a module");
    assert_eq!(made.written.by_hand, [""; 0]);
    let made = new_use_case::write(root, "menagerie", "GetArcticFox").expect("a use case");
    assert_eq!(made.written.by_hand, [""; 0]);
    let path = new_migration::write(root, "menagerie", "add_notes", noon(), false);
    assert!(
        path.expect_err("the module's first has that second")
            .contains("the version of this second"),
    );
    let later = UtcDateTime::from_unix_timestamp(1_798_804_860).expect("a time");
    new_migration::write(root, "menagerie", "add_notes", later, false).expect("a migration");

    assert_eq!(project.violations(), [""; 0]);
    let modules = migrations::modules(root).expect("the modules");
    let every = migrations::all(root).expect("the migrations");
    let of_the_module: Vec<_> = every.iter().filter(|it| it.module == "menagerie").collect();
    assert_eq!(of_the_module.len(), 2);
    for migration in of_the_module {
        let sql = project.read(&migration.path.to_string_lossy());
        assert_eq!(migrations::lint("menagerie", &modules, &sql), []);
    }
}

#[test]
fn the_generators_write_what_the_checks_accept_beside_the_example() {
    let Some(project) = Project::new() else {
        return;
    };

    generates(&project);

    let manifest = project.read("Cargo.toml");
    assert!(
        manifest.contains("    \"modules/orders/api\",\n    \"modules/menagerie/domain\",\n"),
        "{manifest}"
    );
    assert!(
        manifest.contains(
            "orders-api = { path = \"modules/orders/api\" }\n\
             menagerie-domain = { path = \"modules/menagerie/domain\" }\n"
        ),
        "{manifest}"
    );
}

#[test]
fn the_generators_write_the_first_module_of_a_project() {
    let Some(project) = Project::without_the_example() else {
        return;
    };
    // Its tests count no route, as this repository's do.
    let openapi = project.read("server/tests/api/openapi.rs");
    assert!(!openapi.contains("const "), "{openapi}");

    generates(&project);

    // Its table had no row yet, and has the module's in their places.
    let refusals = project.read("server/tests/api/refusals.rs");
    let (asks, world) = refusals.split_once("async fn world()").expect("both");
    assert!(asks.contains("\"menagerie:GetArcticFox\","), "{refusals}");
    assert!(world.contains("\"<arctic-fox>\","), "{refusals}");
    let manifest = project.read("Cargo.toml");
    let members = manifest.split_once("\n]\n").expect("the members").0;
    assert!(members.contains("\"modules/menagerie/api\","), "{manifest}");
    let written = project.read("modules/menagerie/domain/Cargo.toml");
    assert!(
        !written.contains("license") && !written.contains("repository"),
        "the root gives neither: {written}"
    );
}

/// Its schema, its routes and its actions would be that module's too.
#[test]
fn a_new_module_has_the_name_of_none_that_every_program_has() {
    let Some(project) = Project::new() else {
        return;
    };
    for module in ["users", "identity", "access"] {
        let refused = new_module::write(project.path(), module, Some("thing"), noon())
            .expect_err("Bento has it");
        assert!(
            refused.contains("Bento has a module of that name"),
            "{refused}"
        );
        assert!(!project.path().join("modules").join(module).exists());
    }
}

/// The commands that read the project, and what they say to its developer,
/// who has none of Bento's documents beside the code.
#[test]
fn the_commands_work_in_a_project_and_link_to_the_documents() {
    let document = |path: &str| {
        format!(
            "{}/blob/v{}/{path}",
            env!("CARGO_PKG_REPOSITORY"),
            env!("CARGO_PKG_VERSION")
        )
    };
    let guide = document("docs/guides/change-the-database-schema.md");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();

    let projects = [Project::new(), Project::without_the_example()];
    for project in projects.into_iter().flatten() {
        for (arguments, said) in [
            (&["architecture"][..], "architecture: ok\n"),
            (&["migrations", "--all"], "migrations: ok ("),
            (
                &["prove"],
                "proofs: none of these packages has a contract\n",
            ),
            (&["affected", "--all"], "--workspace\n"),
        ] {
            let output = project.xtask(arguments);
            assert!(output.status.success(), "{arguments:?}: {output:#?}");
            let stdout = text(&output.stdout);
            assert!(stdout.starts_with(said), "{arguments:?}: {stdout}");
        }

        let usage = text(&project.xtask(&[]).stderr);
        for path in ["docs/architecture.md", "docs/guides/add-a-module.md"] {
            assert!(usage.contains(&document(path)), "{usage}");
        }
        assert!(usage.contains(&guide), "{usage}");
    }

    // A migration of a project's that reads a table of a module of Bento's,
    // whose code is not beside it.
    let Some(project) = Project::new() else {
        return;
    };
    project.write(
        "modules/orders/infrastructure/migrations/20270101120000_take.sql",
        "INSERT INTO orders.names SELECT name FROM users.users;\n",
    );
    let refused = project.xtask(&["migrations", "--all"]);
    assert!(!refused.status.success(), "{refused:#?}");
    let said = text(&refused.stderr);
    assert!(
        said.contains("another module's data is reached through its contracts")
            && said.contains(&guide),
        "{said}"
    );
}

/// Its own `xtask` is the package that a change to any crate affects, as the
/// checks are in this repository.
#[test]
fn a_change_to_a_project_affects_its_own_xtask() {
    let Some(project) = Project::new() else {
        return;
    };
    let packages = checks::affected::load(project.path()).expect("the project");
    let affected = |path: &str| {
        let affected = checks::affected::affected(&packages, &[PathBuf::from(path)]);
        affected.packages.into_iter().collect::<Vec<_>>()
    };
    assert_eq!(
        affected("modules/orders/api/src/lib.rs"),
        ["orders-api", "server", "xtask"]
    );
    assert_eq!(affected("README.md"), ["xtask"]);
}
