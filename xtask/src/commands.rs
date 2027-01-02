//! What `cargo xtask <command>` does, for each command: reads its options,
//! has the library do it, and says what came of it.

use std::{path::Path, process::ExitCode};

use crate::{architecture::MODULES, documents::linked};

const USAGE: &str = "\
usage: cargo xtask <command>

commands:
  affected        the packages a change can affect, which CI checks: prints
                  the arguments that select them, or nothing when none is
                  affected, and explains the choice on stderr. Test them with
                  `if packages=$(cargo xtask affected); then
                  [ -z \"$packages\" ] || cargo test $packages; fi`: a bare
                  `cargo test` would test the whole workspace
    --base <ref>    the change is what differs from <ref>, from where this
                    branch left it, uncommitted and new files included
                    (default: origin/main)
    --all           every package, whatever changed
    --github        print, for $GITHUB_OUTPUT, `packages`, `all`, `image`,
                    `msrv`, `fuzz`, `generators`, `project` and `journeys`,
                    and the integration tests the change calls for:
                    `integrations`, `services` and `runs`
                    (xtask/src/integrations.rs)
  architecture    check crate dependencies and migrations against the rules
                  in docs/architecture.md, that each use case asks its
                  authorizer or names its exception (ADR 0080), the
                  AGENTS.md files, that the Markdown files' relative links
                  resolve, anchors included (ADR 0089), that each job's and
                  step's `uses:` names its action, reusable workflow or
                  docker:// image by commit or digest, or a path in the
                  repository, but not the images that `container:`,
                  `services:` or a script start, nor what a step's local
                  action runs (ADR 0075, ADR 0081), that each step that runs
                  ClusterFuzzLite's images gets no token where it may fuzz a
                  pull request (ADR 0141), and ends its listing of artifacts
                  at the last page (ADR 0095), that nothing hides code that
                  has a contract from Verus (ADR 0091), and, in a project
                  that takes Bento as packages, that those are of one
                  release, that no copy which the project made of one is
                  behind, and that the project was shown what the release
                  asks of it (ADR 0203); also runs as part of `cargo test`
  check           make the checks that CI would make of your change, committed
                  or not, and say how each went, how long it took and the
                  command that makes it alone. It goes on when one fails. What
                  could not run is named, with what it takes: a tool, at the
                  version that CI runs, or a service, such as the Postgres of
                  DATABASE_URL. So is what CI alone does. Fails only if a check
                  that ran did
    --fix           first format the code, and write the snapshots of the API
                    anew: read what changed before you commit it
    --base <ref>    the branch releases are built from, which CI compares a
                    change with, also one that is stacked on another branch
                    (default: origin/main)
    --all           check everything, whatever changed, as CI does on `main`
    --list          say what would run, and run nothing
  copy-dependencies <checkout>
                  copy the dependencies that this checkout has compiled to
                  the empty build folder of another, such as a new worktree,
                  which then compiles only the workspace's own crates
                  (ADR 0114)
  graphql-compatibility
                  check that the change to server/schema.graphql breaks no
                  client that worked before, but for what it declares in
                  server/graphql-breaking.md (ADR 0037, ADR 0238)
    --base <ref>    the change is what differs from <ref>, from where this
                    branch left it, uncommitted files included (default:
                    origin/main)
  integrations    list the integrations: the services that some tests need,
                  and the files whose change calls for their tests
    --check [<cargo test options>]
                    check that each ignored test of the test binaries the
                    options select (default: --workspace) is in a module
                    named after its integration, and ignored for that
                    integration's reason, as CI selects it by both
  journeys [<journey>...]
                  walk through the whole API as its clients do, with the Hurl
                  files in server/tests/journeys/, or those named, such as
                  `sign-up`, on a server that this starts with every service
                  behind it, and takes away again. It needs Docker
                  (docs/testing.md)
  migrations      check that merged migrations are unchanged, or gone with
                  their whole module, and that new ones keep the running
                  release working (docs/guides/change-the-database-schema.md);
                  in a project that takes Bento as packages, also that one
                  deploy can take it from the Bento of <ref> to its own, and
                  that no copy of a package goes with migrations that Bento's
                  own package lacks (ADR 0203)
    --base <ref>    the branch releases are built from: a migration that
                    is on it is merged, and never changes; the others are
                    new (default: origin/main)
    --all           check every migration against the rules, without git,
                    and list the constraints added NOT VALID that no later
                    migration validates
  new-module <module>
                  write a module, such as `invoices`, that keeps one kind of
                  thing, each with an owner and a name: its crates, its
                  tables, its routes and fields, its policy and its tests,
                  wired into the server (docs/guides/add-a-module.md)
    --entity <entity>
                    what it keeps, one of them, such as `line_item`
                    (default: what the module's name is the plural of)
  new-use-case <module> <UseCase>
                  write a use case that acts on one of what the module
                  keeps, named by a verb and what it acts on, such as
                  `GetInvoice`, with its route, its field and its tests
                  (docs/guides/add-a-use-case.md). `Get…` is whole; what
                  another verb does is left for you to write
  new-migration <module> <description>
                  start a migration of the module: a file named by the
                  current time in UTC and its description, such as
                  `add_phone`, for you to fill in. Prints its path
    --no-transaction
                    one that runs outside a transaction, for a statement
                    such as CREATE INDEX CONCURRENTLY
  prove           prove the contracts that crates state in `verus!` blocks,
                  with Verus, which the first run fetches
                  (docs/guides/prove-a-function.md)
    [--workspace | -p <package>...]
                    the packages whose contracts to prove, as `affected`
                    prints them (default: --workspace)
  rename <name>   rename the project: binary, database, URLs and docs";

/// Runs `cargo xtask <command>`, as the program's arguments say, in the
/// workspace of the package that calls it: the whole of an `xtask`'s `main`.
pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let root = crate::workspace_root();

    match args.as_slice() {
        ["affected", options @ ..] => affected(&root, options),
        ["integrations"] => {
            list_integrations();
            ExitCode::SUCCESS
        }
        ["integrations", "--check", options @ ..] => check_integrations(&root, options),
        ["check", options @ ..] => check(&root, options),
        ["copy-dependencies", checkout] => copy_dependencies(&root, checkout),
        ["graphql-compatibility"] => graphql_compatibility(&root, "origin/main"),
        ["graphql-compatibility", "--base", base] => graphql_compatibility(&root, base),
        ["journeys", names @ ..] => journeys(&root, names),
        ["migrations", options @ ..] => migrations(&root, options),
        ["new-migration", module, description] => new_migration(&root, module, description, false),
        ["new-migration", module, description, "--no-transaction"] => {
            new_migration(&root, module, description, true)
        }
        ["new-module", module] => new_module(&root, module, None),
        ["new-module", module, "--entity", entity] => new_module(&root, module, Some(entity)),
        ["new-use-case", module, use_case] => new_use_case(&root, module, use_case),
        ["prove", options @ ..] => prove(&root, options),
        ["architecture"] => match crate::architecture::check(&root) {
            Ok(violations) if violations.is_empty() => {
                println!("architecture: ok");
                ExitCode::SUCCESS
            }
            Ok(violations) => {
                for violation in &violations {
                    eprintln!("- {violation}\n");
                }
                eprintln!("{} architecture violation(s)", violations.len());
                ExitCode::FAILURE
            }
            Err(err) => failed(&root, &err),
        },
        ["rename", name] => match crate::rename::run(&root, name) {
            Ok(renamed) if renamed.files.is_empty() => {
                println!("nothing to do: the project is already called {name}");
                ExitCode::SUCCESS
            }
            Ok(renamed) => {
                for file in &renamed.files {
                    println!("  {}", file.display());
                }
                for (from, to) in &renamed.moved {
                    println!("  {} -> {}", from.display(), to.display());
                }
                println!(
                    "\nrenamed {} -> {name} in {} files, and moved {}. Next: review `git status` \
                     and `git diff`, rewrite README.md for your project, then commit.",
                    renamed.from,
                    renamed.files.len(),
                    renamed.moved.len()
                );
                ExitCode::SUCCESS
            }
            Err(err) => failed(&root, &err),
        },
        _ => usage(&root),
    }
}

fn usage(root: &Path) -> ExitCode {
    eprintln!("{}", linked(root, USAGE));
    ExitCode::FAILURE
}

/// Says that a command failed, and why.
fn failed(root: &Path, why: &str) -> ExitCode {
    eprintln!("error: {}", linked(root, why));
    ExitCode::FAILURE
}

fn check(root: &Path, options: &[&str]) -> ExitCode {
    let mut asked = crate::check::Options::default();
    let mut options = options.iter();
    while let Some(option) = options.next() {
        match *option {
            "--base" => match options.next() {
                Some(value) => asked.base = Some(value),
                None => return usage(root),
            },
            "--all" => asked.all = true,
            "--fix" => asked.fix = true,
            "--list" => asked.list = true,
            _ => return usage(root),
        }
    }
    match crate::check::run(root, &asked) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => failed(root, &err),
    }
}

fn copy_dependencies(root: &Path, checkout: &str) -> ExitCode {
    match crate::dependencies::copy(root, Path::new(checkout)) {
        Ok(copied) => {
            println!(
                "dependencies: {} copied to {} ({:.1} GB)",
                copied.packages,
                copied.to.display(),
                copied.bytes as f64 / 1e9
            );
            if copied.gone > 0 {
                let versions = if copied.gone == 1 {
                    "version"
                } else {
                    "versions"
                };
                println!(
                    "left out: {} {versions} that `Cargo.lock` names, whose source is gone, since \
                     Cargo deletes what nothing has used for a month. Run `cargo fetch` here, \
                     `cargo clean` in {checkout}, and then this again.",
                    copied.gone
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => failed(root, &err),
    }
}

fn journeys(root: &Path, names: &[&str]) -> ExitCode {
    match crate::journeys::run(root, names) {
        Ok(passed) => {
            println!("journeys: ok ({passed} passed)");
            ExitCode::SUCCESS
        }
        Err(err) => failed(root, &err),
    }
}

fn graphql_compatibility(root: &Path, base: &str) -> ExitCode {
    use crate::graphql::{DECLARED, REASON, SCHEMA, check};
    let compared = match check(root, base) {
        Ok(Some(compared)) => compared,
        Ok(None) => {
            println!("graphql: ok (no {SCHEMA} where the change left {base})");
            return ExitCode::SUCCESS;
        }
        Err(err) => return failed(root, &err),
    };
    if compared.breaks.is_empty() {
        println!("graphql: ok ({} declared)", compared.declared.len());
        return ExitCode::SUCCESS;
    }
    for found in &compared.breaks {
        eprintln!("- {}: {}\n", found.what, found.advice);
    }
    let summary = format!(
        "{} change(s) to {SCHEMA} since {base} break a client that worked before \
         (docs/adr/0037-what-the-api-promises-its-clients.md). Declare one that is meant in \
         {DECLARED}, and in the changelog:\n",
        compared.breaks.len()
    );
    eprintln!("{}", linked(root, &summary));
    let today = time::UtcDateTime::now().date();
    for found in &compared.breaks {
        eprintln!("- {today}: {}: {REASON}", found.what);
    }
    ExitCode::FAILURE
}

/// What the check of the migrations looks at.
struct Compared {
    changes: crate::migrations::Changes,
    /// Whether what is added is new. Else it may be merged already, and break a
    /// newer rule that it cannot change to follow: with `--all`, and in a
    /// project, which takes over packages of Bento's that have migrations.
    is_new: bool,
    modules: Vec<String>,
    /// What is wrong with the migrations of those packages, and with what the
    /// change does to the project's Bento.
    lost: Vec<String>,
    refused: Option<String>,
}

impl Compared {
    /// The change to the workspace at `root` since it left `base`, or all of
    /// the workspace.
    fn new(root: &Path, base: Option<&str>) -> Result<Self, String> {
        let modules = crate::migrations::modules(root)?;
        let Some(base) = base else {
            return Ok(Self {
                changes: crate::migrations::Changes {
                    added: crate::migrations::all(root)?,
                    ..Default::default()
                },
                is_new: false,
                modules,
                lost: Vec::new(),
                refused: None,
            });
        };
        let mut changes = crate::migrations::changes(root, base)?;
        // Bento's own migrations come with its packages.
        let project = crate::upgrade::Project::of(root)?;
        let change = project.as_ref().map(|it| it.change(base)).transpose()?;
        let lost = change.as_ref().map(|it| it.of_copies(&mut changes));
        Ok(Self {
            lost: lost.transpose()?.unwrap_or_default(),
            refused: change.as_ref().and_then(|it| it.refused()),
            is_new: project.is_none(),
            changes,
            modules,
        })
    }
}

fn migrations(root: &Path, options: &[&str]) -> ExitCode {
    let mut base = "origin/main";
    let mut all = false;
    let mut options = options.iter();
    while let Some(option) = options.next() {
        match *option {
            "--base" => match options.next() {
                Some(value) => base = value,
                None => return usage(root),
            },
            "--all" => all = true,
            _ => return usage(root),
        }
    }
    let compared = Compared::new(root, (!all).then_some(base));
    let Compared {
        changes,
        is_new,
        mut modules,
        lost,
        refused,
    } = match compared {
        Ok(compared) => compared,
        Err(err) => {
            let why =
                format!("{err}\nPass --base <ref>, the branch releases are built from, or --all.");
            return failed(root, &why);
        }
    };

    // A module that goes leaves its schema, which no other module's migration
    // may read or change, now as before.
    modules.extend(changes.removed.keys().cloned());
    // Nor may one read or change that of a module of Bento's, which every
    // program has, wherever its code is.
    modules.extend(MODULES.iter().map(|module| (*module).to_owned()));

    let mut problems = 0;
    for path in &changes.edited {
        problems += 1;
        // A module's migrations go with the whole module alone (ADR 0126).
        let removal = match crate::migrations::module_of(path) {
            Some(module) if !root.join(path).exists() => {
                format!(" To remove the module, delete the rest of modules/{module} too.")
            }
            _ => String::new(),
        };
        eprintln!(
            "- {}: this migration is merged already, on {base}, and merged migrations never \
             change: a server whose database ran the old one refuses to start, and one that \
             did not runs something else. Restore it from {base}, and make the change in a \
             new migration.{removal}\n",
            path.display()
        );
    }
    for lost in &lost {
        problems += 1;
        eprintln!("- {lost}\n");
    }
    for module in changes.removed.keys() {
        println!(
            "note: this change removes the module {module}, and its migrations with it. Its \
             schema stays in each database that ran them. Drop it by hand once no instance runs \
             a release that has the module, and you will not roll back to one. Give no other \
             module that name while a database holds the schema, or once a release has held the \
             module (ADR 0126)."
        );
    }
    for migration in &changes.added {
        let sql = match std::fs::read_to_string(root.join(&migration.path)) {
            Ok(sql) => sql,
            Err(err) => {
                return failed(root, &format!("{}: {err}", migration.path.display()));
            }
        };
        let findings = if is_new {
            crate::migrations::lint(&migration.module, &modules, &sql)
        } else {
            crate::migrations::lint_merged(migration, &modules, &sql)
        };
        for finding in findings {
            problems += 1;
            eprintln!(
                "- {}:{}: {}\n",
                migration.path.display(),
                finding.line,
                finding.message
            );
        }
    }
    if let Some(refused) = refused {
        problems += 1;
        eprintln!("- {}\n", linked(root, &refused));
    }
    let result = if problems == 0 {
        println!("migrations: ok ({} checked)", changes.added.len());
        ExitCode::SUCCESS
    } else {
        let reasons = linked(root, "docs/guides/change-the-database-schema.md");
        eprintln!("{problems} migration problem(s). The rules and their reasons: {reasons}");
        ExitCode::FAILURE
    };
    if all {
        match crate::migrations::unvalidated(root) {
            Ok(constraints) => {
                for constraint in constraints {
                    println!("note: {constraint}");
                }
            }
            Err(err) => return failed(root, &err),
        }
    }
    result
}

fn new_migration(root: &Path, module: &str, description: &str, no_transaction: bool) -> ExitCode {
    let now = time::UtcDateTime::now();
    match crate::new_migration::write(root, module, description, now, no_transaction) {
        Ok(path) => {
            println!("{}", path.display());
            eprintln!("Next: write what it changes, then run `cargo xtask migrations`.");
            ExitCode::SUCCESS
        }
        Err(err) => failed(root, &err),
    }
}

fn new_module(root: &Path, module: &str, entity: Option<&str>) -> ExitCode {
    let now = time::UtcDateTime::now();
    let made = match crate::new_module::write(root, module, entity, now) {
        Ok(made) => made,
        Err(err) => return failed(root, &err),
    };
    let packages: Vec<String> = ["domain", "application", "infrastructure", "api"]
        .iter()
        .map(|layer| format!("{module}-{layer}"))
        .collect();
    let entity = made.entity;
    generated(
        root,
        &made.written,
        &packages,
        &format!(
            "The module `{module}` keeps `{entity}`s, each with an owner and a name. Next: put \
             what yours has in place of the name, from the migration to the wire types, add use \
             cases, such as with `cargo xtask new-use-case {module} Get{entity}`, and decide who \
             may do what in modules/{module}/domain/policies/ (docs/guides/add-a-module.md). \
             `cargo test --workspace` passes as it is."
        ),
    )
}

fn new_use_case(root: &Path, module: &str, use_case: &str) -> ExitCode {
    let made = match crate::new_use_case::write(root, module, use_case) {
        Ok(made) => made,
        Err(err) => return failed(root, &err),
    };
    let packages: Vec<String> = ["domain", "application", "api"]
        .iter()
        .map(|layer| format!("{module}-{layer}"))
        .collect();
    let action = &made.action;
    let mut next = if made.new_action {
        format!(
            "Only admins may do it, until a policy allows `{action}`: add it to one in \
             modules/{module}/domain/policies/, and raise `revision` in \
             modules/{module}/domain/src/authorization.rs."
        )
    } else {
        format!("It asks for `{action}`, which the module's policies may allow already.")
    };
    if let Some(file) = &made.unfinished {
        next = format!(
            "What it does is not written yet: see the TODO in {}. Until it is, the use case \
             answers with an internal error, and so its row in server/tests/api/refusals.rs \
             fails.\n{next}",
            file.display()
        );
    }
    generated(root, &made.written, &packages, &next)
}

/// Lists what a command wrote, finishes it, and says what is `next`; or
/// says what is left to do by hand.
fn generated(
    root: &Path,
    written: &crate::generate::Written,
    packages: &[String],
    next: &str,
) -> ExitCode {
    for path in &written.new {
        println!("  new      {}", path.display());
    }
    for path in &written.changed {
        println!("  changed  {}", path.display());
    }
    if !written.by_hand.is_empty() {
        eprintln!(
            "\nerror: {} addition(s) had no place, since the files have changed since the \
             command was written. Make them by hand:\n",
            written.by_hand.len()
        );
        for addition in &written.by_hand {
            eprintln!("- {}\n", linked(root, &addition.to_string()));
        }
        eprintln!(
            "Then run `cargo fmt --all`, `UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- \
             schema openapi built_ins` and `cargo xtask architecture`."
        );
        return ExitCode::FAILURE;
    }
    let packages: Vec<String> = ["server".to_owned()]
        .into_iter()
        .chain(packages.iter().cloned())
        .collect();
    match crate::generate::finish(root, &packages) {
        Ok(()) => {
            println!("\n{}", linked(root, next));
            ExitCode::SUCCESS
        }
        Err(err) => {
            let why = format!("{err}\n\nThe files above are written: `git status` lists them.");
            failed(root, &why)
        }
    }
}

fn prove(root: &Path, options: &[&str]) -> ExitCode {
    match crate::prove::run(root, options) {
        Ok(proved) if proved.is_empty() => {
            println!("proofs: none of these packages has a contract");
            ExitCode::SUCCESS
        }
        Ok(proved) => {
            for proved in &proved {
                match proved.verified {
                    Some(count) => println!("{}: {count} verified", proved.name),
                    None => println!("{}: unchanged since it was last proved", proved.name),
                }
            }
            println!("proofs: ok");
            ExitCode::SUCCESS
        }
        Err(err) => failed(root, &err),
    }
}

fn affected(root: &Path, options: &[&str]) -> ExitCode {
    let mut base = "origin/main";
    let mut all = false;
    let mut github = false;
    let mut options = options.iter();
    while let Some(option) = options.next() {
        match *option {
            "--base" => match options.next() {
                Some(value) => base = value,
                None => return usage(root),
            },
            "--all" => all = true,
            "--github" => github = true,
            _ => return usage(root),
        }
    }

    let packages = match crate::affected::load(root) {
        Ok(packages) => packages,
        Err(err) => return failed(root, &err),
    };
    let (affected, selection) = if all {
        (
            crate::affected::Affected::all(&packages),
            crate::integrations::Selection::everywhere(),
        )
    } else {
        let changed = match crate::affected::changed_files(root, base) {
            Ok(changed) => changed,
            Err(err) => {
                let why = format!(
                    "{err}\nPass --base <ref>, the branch the change will be merged into, or \
                     --all."
                );
                return failed(root, &why);
            }
        };
        let called = match crate::integrations::called_for(root, &packages, &changed) {
            Ok(called) => called,
            Err(err) => return failed(root, &err),
        };
        explain(&packages, &changed, base);
        (crate::affected::affected(&packages, &changed), called)
    };

    if affected.everything {
        eprintln!(
            "Every package is affected, and the Docker image, the fuzz targets and the module \
             generators."
        );
    } else if affected.packages.is_empty() {
        eprintln!("No package is affected: nothing to build or test.");
    } else {
        eprintln!(
            "{} of {} packages are affected: {}.",
            affected.packages.len(),
            packages.len(),
            affected
                .packages
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !affected.everything {
        eprintln!(
            "The Docker image {}, and the minimum Rust version {}.",
            if affected.image {
                "is affected"
            } else {
                "is not affected"
            },
            if affected.msrv {
                "is affected"
            } else {
                "is not"
            }
        );
        eprintln!(
            "The fuzz targets {}, and the module generators {}.",
            if affected.fuzz {
                "are built and run"
            } else {
                "are not run"
            },
            if affected.generators {
                "are tried"
            } else {
                "are not"
            }
        );
    }
    if affected.project {
        eprintln!("A new project is made and tried.");
    }
    if affected.journeys {
        eprintln!("The journeys are run: `cargo xtask journeys`.");
    }
    if selection.everywhere {
        eprintln!("Every integration test runs, in every package.");
    } else if selection.names.is_empty() {
        eprintln!("No integration test is called for.");
    } else {
        let runs: Vec<String> = selection
            .runs
            .iter()
            .map(|run| {
                format!(
                    "those of {} in {}",
                    run.names.iter().copied().collect::<Vec<_>>().join(", "),
                    run.packages
                        .iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
            .collect();
        eprintln!(
            "The integration tests run with {}: {}.",
            selection
                .services()
                .into_iter()
                .collect::<Vec<_>>()
                .join(", "),
            runs.join("; ")
        );
    }
    // Its database has the project's name, as docker-compose.yml has it.
    let project = crate::rename::name(root).unwrap_or_default();
    if let Some(commands) = selection.commands(&project) {
        eprintln!("To run them as a pull request does:");
        for command in commands.lines() {
            eprintln!("  {command}");
        }
    }

    if github {
        print!("{}{}", affected.github_output(), selection.github_output());
    } else if !affected.packages.is_empty() {
        println!("{}", affected.cargo_args().join(" "));
    }
    ExitCode::SUCCESS
}

/// Prints each integration: its name, its services, its tests' reason and
/// its files.
fn list_integrations() {
    for integration in crate::integrations::INTEGRATIONS {
        println!(
            "{}: services {}; tests ignored as \"{}…\"{}",
            integration.name,
            integration.services.join(", "),
            integration.reason,
            if integration.follows_code {
                ""
            } else {
                "; runs for its files alone"
            }
        );
        for file in integration.files {
            println!("  {file}");
        }
    }
    println!(
        "every integration: {}",
        crate::integrations::EVERY_INTEGRATION.join(", ")
    );
}

/// Checks the ignored tests of the test binaries that `options` select, as
/// `cargo test` takes them.
fn check_integrations(root: &Path, options: &[&str]) -> ExitCode {
    let options = if options.is_empty() {
        &["--workspace"][..]
    } else {
        options
    };
    let checked = match crate::integrations::check(root, options) {
        Ok(checked) => checked,
        Err(err) => return failed(root, &err),
    };
    for problem in &checked.problems {
        eprintln!("- {problem}\n");
    }
    if checked.problems.is_empty() {
        println!(
            "integrations: ok, {} ignored tests in {} test binaries, each named after its \
             integration and ignored for its reason",
            checked.listed, checked.binaries
        );
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "{} problem(s): a pull request would not select those tests as their changes \
             call for",
            checked.problems.len()
        );
        ExitCode::FAILURE
    }
}

/// Lists the changed files and what each belongs to, on stderr.
fn explain(packages: &[crate::affected::Package], changed: &[std::path::PathBuf], base: &str) {
    use crate::affected::Owner;
    eprintln!("{} files differ from {base}:", changed.len());
    for path in changed {
        let owner = match crate::affected::owner(packages, path) {
            Owner::Everything => "every package: each one's build or checks use it".to_owned(),
            Owner::Image => "the Docker image".to_owned(),
            Owner::Switches(name) => format!("{name}, its tests only, and the Docker image"),
            Owner::Fuzzing => "the fuzz targets".to_owned(),
            Owner::Journey => "the journeys".to_owned(),
            Owner::Code(name) => name.to_owned(),
            Owner::Instructions(name) => format!("{name}, its checks of the Markdown files only"),
            Owner::Tests(name) => format!("{name}, its tests only"),
            Owner::Nothing => "no package".to_owned(),
        };
        eprintln!("  {}  ->  {owner}", crate::affected::printable(path));
    }
}
