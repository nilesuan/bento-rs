//! The integrations: the services that some tests need, such as Postgres or
//! RabbitMQ, and the changes that call for those tests
//! ([ADR 0045](../../docs/adr/0045-test-in-tiers.md)).
//!
//! A test that needs a service is `#[ignore]`d, so that `cargo test` runs
//! without services, with a reason that starts with its integration's
//! [`Integration::reason`]. The integration's name is a segment of the
//! test's path: `credentials::postgres::stores_a_credential` in a port's
//! contract, `rabbitmq::…` in a file of its own. A pull request runs the
//! tests of the integrations its change calls for, and starts their services
//! alone: `cargo test -p jobs-infrastructure -- --ignored rabbitmq::`. A push
//! to `main` runs every one.
//!
//! A change calls for an integration's tests when it changes one of the
//! files the integration lists, or a file that holds one of its tests. A
//! change to code that no integration lists calls for every integration whose
//! tests are built from it, except the binary's, which run for their own
//! files alone. A change to the services, or to the macro that runs each
//! port's contract, calls for every integration, and so does a change to
//! what every build reads, such as `Cargo.lock`.
//!
//! To add one, such as MySQL: add its service to `docker-compose.yml`, add it
//! to [`INTEGRATIONS`], write its adapter in a file named after it
//! (`modules/users/infrastructure/src/mysql.rs`), and put its tests in a
//! module named after it, ignored with its reason.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
};

use crate::{
    affected::{self, Owner, Package},
    metadata::{Target, cargo_metadata},
};

/// A service that tests need, and the files whose change calls for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Integration {
    /// Its name: a segment of the path of each of its tests.
    pub name: &'static str,
    /// The services of `docker-compose.yml` that its tests need.
    pub services: &'static [&'static str],
    /// How the `#[ignore]` reason of each of its tests starts. No other
    /// integration's starts the same way.
    pub reason: &'static str,
    /// The files that hold its code, such as its adapters and its
    /// migrations. A change to one calls for the tests of each integration
    /// that lists it, and for no other's. An entry ending in `/` stands for
    /// what that directory holds, a `*` for any one segment of a path, and an
    /// entry that starts with `!` takes back what it matches.
    pub files: &'static [&'static str],
    /// Whether a change to other code that its tests are built from calls for
    /// them. The binary's tests do not follow code: every crate is built into
    /// the binary, so they would run for every change.
    pub follows_code: bool,
}

/// The integrations, which CI chooses from.
pub const INTEGRATIONS: &[Integration] = &[
    Integration {
        name: "postgres",
        services: &["postgres"],
        reason: "needs DATABASE_URL",
        files: &[
            "modules/*/infrastructure/src/postgres.rs",
            "modules/*/infrastructure/src/postgres/",
            "modules/*/infrastructure/migrations/",
            "modules/*/infrastructure/sqlx.toml",
            "modules/identity/infrastructure/src/service_accounts.rs",
            "shared/platform/src/database.rs",
            "shared/platform/src/testing.rs",
        ],
        follows_code: true,
    },
    Integration {
        name: "s3",
        services: &["s3mock"],
        reason: "needs S3Mock",
        files: &[
            "modules/*/infrastructure/src/s3.rs",
            "modules/*/infrastructure/src/s3/",
        ],
        follows_code: true,
    },
    Integration {
        name: "sqs",
        services: &["elasticmq"],
        reason: "needs ElasticMQ",
        files: &[
            "modules/*/infrastructure/src/sqs.rs",
            "modules/*/infrastructure/src/sqs/",
            "modules/jobs/infrastructure/src/message.rs",
            "docker/elasticmq.conf",
        ],
        follows_code: true,
    },
    Integration {
        name: "rabbitmq",
        services: &["rabbitmq"],
        reason: "needs RabbitMQ",
        files: &[
            "modules/*/infrastructure/src/rabbitmq.rs",
            "modules/*/infrastructure/src/rabbitmq/",
            "modules/jobs/infrastructure/src/message.rs",
        ],
        follows_code: true,
    },
    Integration {
        name: "redis",
        services: &["valkey"],
        reason: "needs Valkey or Redis",
        files: &[
            "modules/*/infrastructure/src/redis.rs",
            "modules/*/infrastructure/src/redis/",
            "modules/identity/infrastructure/src/attempts.rs",
            "modules/identity/infrastructure/src/revoked_tokens.rs",
            "shared/platform/src/cache.rs",
        ],
        follows_code: true,
    },
    // The binary's own tests, which start `bento` against Postgres: its
    // commands, probes, telemetry and shutdown. What its use cases do, the
    // API tests check, with no service.
    Integration {
        name: "binary",
        services: &["postgres"],
        reason: "starts the binary",
        files: &[
            "server/src/",
            "!server/src/bridges/",
            "!server/src/bridges.rs",
            "server/tests/support/",
            "shared/platform/src/config.rs",
            "shared/platform/src/resources.rs",
            "shared/platform/src/telemetry.rs",
        ],
        follows_code: false,
    },
];

/// Files that every integration's tests depend on, unless an integration
/// lists them: the services, and the macro that runs each port's contract
/// against its adapters.
pub const EVERY_INTEGRATION: &[&str] = &[
    "docker-compose.yml",
    "docker/",
    "shared/kernel/src/testing.rs",
];

/// The integration tests that a change calls for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    /// The integrations, by name.
    pub names: BTreeSet<&'static str>,
    /// Whether every ignored test of the workspace runs, whatever it needs:
    /// when the change affects everything, or the services.
    pub everywhere: bool,
    /// Otherwise, the runs of `cargo test -- --ignored` that execute those
    /// tests and no others, in the packages that the change reaches and that
    /// hold them.
    pub runs: Vec<Run>,
}

/// One run of `cargo test -- --ignored`: its packages, and the integrations
/// whose tests it selects in each of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub packages: BTreeSet<String>,
    pub names: BTreeSet<&'static str>,
}

/// The line that ends the value of `runs` in `$GITHUB_OUTPUT`, which holds
/// one line for each run. No run's line can be it: each holds a `|`.
const RUNS_END: &str = "END_OF_RUNS";

impl Selection {
    /// Every ignored test, in every package.
    pub fn everywhere() -> Self {
        Self {
            names: INTEGRATIONS
                .iter()
                .map(|integration| integration.name)
                .collect(),
            everywhere: true,
            runs: Vec::new(),
        }
    }

    /// The services of `docker-compose.yml` that the tests need, each once.
    pub fn services(&self) -> BTreeSet<&'static str> {
        services_of(&self.names)
    }

    /// Each run's arguments for `cargo test`, before `--`, and its filters,
    /// after `--ignored`: one run of `--workspace` and no filter when every
    /// ignored test runs, and no run when none is called for.
    pub fn invocations(&self) -> Vec<(Vec<String>, Vec<String>)> {
        if self.everywhere {
            return vec![(vec!["--workspace".to_owned()], Vec::new())];
        }
        self.runs
            .iter()
            .map(|run| (run.cargo_args(), run.filters()))
            .collect()
    }

    /// The commands that run these tests on a developer's machine, as a pull
    /// request does: start the services, and wait until their health checks
    /// pass, then make each run, with the database of `docker-compose.yml`
    /// when its tests need Postgres. None when no integration test is called
    /// for.
    pub fn commands(&self) -> Option<String> {
        if self.names.is_empty() {
            return None;
        }
        let services = self.services();
        let mut lines = vec![format!(
            "(\n  docker compose up -d --wait {} || exit $?\n  failed=0",
            services.iter().copied().collect::<Vec<_>>().join(" ")
        )];
        let runs: Vec<(Vec<String>, Vec<String>, bool)> = if self.everywhere {
            vec![(
                vec!["--workspace".to_owned()],
                Vec::new(),
                services.contains("postgres"),
            )]
        } else {
            self.runs
                .iter()
                .map(|run| {
                    let postgres = services_of(&run.names).contains("postgres");
                    (run.cargo_args(), run.filters(), postgres)
                })
                .collect()
        };
        for (cargo_args, filters, postgres) in runs {
            let database = if postgres {
                "DATABASE_URL=postgres://bento:bento@localhost:5432/bento "
            } else {
                ""
            };
            let mut test = vec!["cargo test".to_owned()];
            test.extend(cargo_args);
            test.push("-- --ignored".to_owned());
            test.extend(filters);
            lines.push(format!("  {database}{} || failed=1", test.join(" ")));
        }
        lines.push("  exit \"$failed\"\n)".to_owned());
        Some(lines.join("\n"))
    }

    /// Lines for `$GITHUB_OUTPUT`, empty when no integration test is called
    /// for: `integrations`, their names; `services`, what to start with
    /// `docker compose up`; and `runs`, one line for each run of
    /// `cargo test <packages> -- --ignored <filters>`, as
    /// `<packages>|<filters>`.
    pub fn github_output(&self) -> String {
        let runs: Vec<String> = if self.names.is_empty() {
            Vec::new()
        } else {
            self.invocations()
                .into_iter()
                .map(|(cargo_args, filters)| {
                    format!("{}|{}", cargo_args.join(" "), filters.join(" "))
                })
                .collect()
        };
        let runs = if runs.is_empty() {
            "runs=\n".to_owned()
        } else {
            // A value of several lines, which GitHub reads up to the line
            // that holds only the delimiter.
            format!("runs<<{RUNS_END}\n{}\n{RUNS_END}\n", runs.join("\n"))
        };
        format!(
            "integrations={}\nservices={}\n{runs}",
            self.names.iter().copied().collect::<Vec<_>>().join(" "),
            self.services().into_iter().collect::<Vec<_>>().join(" "),
        )
    }
}

impl Run {
    /// `-p <name>` for each package.
    pub fn cargo_args(&self) -> Vec<String> {
        self.packages
            .iter()
            .flat_map(|name| ["-p".to_owned(), name.clone()])
            .collect()
    }

    /// The filters that select the tests from `cargo test -- --ignored`:
    /// `postgres::` matches each test with `postgres` as a segment of its
    /// path. libtest matches a filter anywhere in a test's path, so
    /// [`misnamed`] refuses a module whose name ends with an integration's,
    /// such as `legacy_postgres`.
    pub fn filters(&self) -> Vec<String> {
        self.names.iter().map(|name| format!("{name}::")).collect()
    }
}

/// The services of `docker-compose.yml` that the integrations `names` need,
/// each once.
fn services_of(names: &BTreeSet<&'static str>) -> BTreeSet<&'static str> {
    INTEGRATIONS
        .iter()
        .filter(|integration| names.contains(integration.name))
        .flat_map(|integration| integration.services.iter().copied())
        .collect()
}

/// The runs that execute, in each package of `called`, the tests of the
/// integrations called for there, and no other: one run with every filter
/// in every package, unless a package also holds tests of an integration
/// that the change calls for elsewhere only. Then one run for each set of
/// integrations, with the packages that call for that set: a change to the
/// RabbitMQ adapter and to a users migration runs the RabbitMQ tests of
/// `jobs-infrastructure`, and not its Postgres tests, which a run with both
/// filters would select.
fn runs(
    called: &BTreeMap<String, BTreeSet<&'static str>>,
    held: &BTreeMap<String, BTreeSet<&'static str>>,
) -> Vec<Run> {
    if called.is_empty() {
        return Vec::new();
    }
    let names: BTreeSet<&'static str> = called.values().flatten().copied().collect();
    let exact = called.iter().all(|(package, here)| {
        held.get(package)
            .is_none_or(|held| held.intersection(&names).all(|name| here.contains(name)))
    });
    if exact {
        return vec![Run {
            packages: called.keys().cloned().collect(),
            names,
        }];
    }
    let mut by_names: BTreeMap<BTreeSet<&'static str>, BTreeSet<String>> = BTreeMap::new();
    for (package, here) in called {
        by_names
            .entry(here.clone())
            .or_default()
            .insert(package.clone());
    }
    by_names
        .into_iter()
        .map(|(names, packages)| Run { packages, names })
        .collect()
}

/// Whether `path`, relative to the workspace root, matches `pattern`, as
/// [`Integration::files`] describes it.
pub fn matches(pattern: &str, path: &Path) -> bool {
    let (pattern, directory) = match pattern.strip_suffix('/') {
        Some(pattern) => (pattern, true),
        None => (pattern, false),
    };
    let mut segments = path.components().map(|component| match component {
        Component::Normal(segment) => segment.to_str(),
        _ => None,
    });
    for expected in pattern.split('/') {
        match segments.next() {
            Some(Some(segment)) if expected == "*" || segment == expected => {}
            _ => return false,
        }
    }
    // A directory's entry matches what it holds, not a file of its name.
    segments.next().is_some() == directory
}

/// The integrations that list `path` among their files.
pub fn listing(path: &Path) -> BTreeSet<&'static str> {
    INTEGRATIONS
        .iter()
        .filter(|integration| {
            let mut listed = false;
            for pattern in integration.files {
                match pattern.strip_prefix('!') {
                    Some(excluded) if matches(excluded, path) => return false,
                    Some(_) => {}
                    None => listed |= matches(pattern, path),
                }
            }
            listed
        })
        .map(|integration| integration.name)
        .collect()
}

/// A test that a Rust file ignores, as its syntax declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ignored {
    /// Its path in the file: the modules around it, then its name. The tests
    /// that `kernel::contract_tests!` makes are `<adapter>::<check>`.
    pub path: Vec<String>,
    /// The reason its `#[ignore]` gives, if it gives one.
    pub reason: Option<String>,
}

/// The tests that `contents`, a Rust file, ignores: each function with an
/// `#[ignore]`, and each check that `kernel::contract_tests!` runs against an
/// adapter it ignores. Read from the syntax, so that a comment or a string
/// that shows the attribute holds no test, and a raw string is a reason.
/// `None` when the file, or a call of `kernel::contract_tests!` in it, does
/// not parse: what it ignores is not known.
pub fn ignored_in(contents: &str) -> Option<Vec<Ignored>> {
    let file = syn::parse_file(contents).ok()?;
    let mut tests = Vec::new();
    collect_ignored(&file.items, &mut Vec::new(), &mut tests).then_some(tests)
}

/// Adds to `tests` those that `items`, inside `modules`, ignore. False when a
/// call of `kernel::contract_tests!` does not parse.
fn collect_ignored(
    items: &[syn::Item],
    modules: &mut Vec<String>,
    tests: &mut Vec<Ignored>,
) -> bool {
    for item in items {
        match item {
            syn::Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    modules.push(module.ident.to_string());
                    let read = collect_ignored(items, modules, tests);
                    modules.pop();
                    if !read {
                        return false;
                    }
                }
            }
            syn::Item::Fn(function) => {
                if let Some(reason) = ignore_reason(&function.attrs) {
                    let mut path = modules.clone();
                    path.push(function.sig.ident.to_string());
                    tests.push(Ignored { path, reason });
                }
            }
            syn::Item::Macro(item)
                if item
                    .mac
                    .path
                    .segments
                    .last()
                    .is_some_and(|segment| segment.ident == "contract_tests") =>
            {
                let Ok(contract) = item.mac.parse_body::<ContractTests>() else {
                    return false;
                };
                for adapter in &contract.adapters {
                    let Some(reason) = ignore_reason(&adapter.attrs) else {
                        continue;
                    };
                    for check in &contract.checks {
                        let mut path = modules.clone();
                        path.push(adapter.name.to_string());
                        path.push(check.to_string());
                        tests.push(Ignored {
                            path,
                            reason: reason.clone(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    true
}

/// Whether `attrs` ignore a test: `None` when they do not, and otherwise the
/// reason they give, if any.
fn ignore_reason(attrs: &[syn::Attribute]) -> Option<Option<String>> {
    let attr = attrs.iter().find(|attr| attr.path().is_ident("ignore"))?;
    Some(match &attr.meta {
        syn::Meta::NameValue(syn::MetaNameValue {
            value:
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(reason),
                    ..
                }),
            ..
        }) => Some(reason.value()),
        _ => None,
    })
}

/// A call of `kernel::contract_tests!`, as `shared/kernel/src/testing.rs`
/// defines it: `checks: [<check>, …];`, then each adapter, with its
/// attributes, `<adapter>(<arguments>) => <expression>;`.
struct ContractTests {
    checks: Vec<syn::Ident>,
    adapters: Vec<Adapter>,
}

struct Adapter {
    attrs: Vec<syn::Attribute>,
    name: syn::Ident,
}

impl syn::parse::Parse for ContractTests {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let label: syn::Ident = input.parse()?;
        if label != "checks" {
            return Err(syn::Error::new(label.span(), "expected `checks`"));
        }
        input.parse::<syn::Token![:]>()?;
        let list;
        syn::bracketed!(list in input);
        let checks =
            syn::punctuated::Punctuated::<syn::Ident, syn::Token![,]>::parse_terminated(&list)?
                .into_iter()
                .collect();
        input.parse::<syn::Token![;]>()?;
        let mut adapters = Vec::new();
        while !input.is_empty() {
            let attrs = input.call(syn::Attribute::parse_outer)?;
            let name: syn::Ident = input.parse()?;
            let arguments;
            syn::parenthesized!(arguments in input);
            syn::punctuated::Punctuated::<syn::FnArg, syn::Token![,]>::parse_terminated(
                &arguments,
            )?;
            input.parse::<syn::Token![=>]>()?;
            input.parse::<syn::Expr>()?;
            input.parse::<syn::Token![;]>()?;
            adapters.push(Adapter { attrs, name });
        }
        Ok(Self { checks, adapters })
    }
}

/// The integration whose reason `reason` starts with.
pub fn by_reason(reason: &str) -> Option<&'static Integration> {
    INTEGRATIONS
        .iter()
        .find(|integration| reason.starts_with(integration.reason))
}

/// The integrations whose tests `contents`, a Rust file, holds: those whose
/// reason its ignored tests give. A file whose syntax cannot be read, such
/// as one half written, holds each whose reason its text holds anywhere, so
/// that a change to it runs too many tests rather than too few.
pub fn held_in(contents: &str) -> BTreeSet<&'static str> {
    match ignored_in(contents) {
        Some(tests) => tests
            .iter()
            .filter_map(|test| test.reason.as_deref())
            .filter_map(by_reason)
            .map(|integration| integration.name)
            .collect(),
        None => INTEGRATIONS
            .iter()
            .filter(|integration| contents.contains(integration.reason))
            .map(|integration| integration.name)
            .collect(),
    }
}

/// An ignored test, where a package's file declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declared {
    /// The package.
    pub package: String,
    /// The file, relative to the workspace root.
    pub file: PathBuf,
    /// Its path in its test binary, as `cargo test -- --list` names it: the
    /// modules that its file is, then those around it in the file, then its
    /// name.
    pub path: Vec<String>,
    /// The reason its `#[ignore]` gives, if it gives one.
    pub reason: Option<String>,
}

impl Declared {
    /// Its name, as `cargo test -- --list` gives it.
    pub fn name(&self) -> String {
        self.path.join("::")
    }
}

/// The ignored tests that the Rust files of `packages` declare, read from
/// their syntax, and the files whose syntax cannot be read.
pub fn declared(root: &Path) -> Result<(Vec<Declared>, Vec<PathBuf>), String> {
    let mut tests = Vec::new();
    let mut unread = BTreeSet::new();
    for package in cargo_metadata(root)?.packages {
        for target in package.targets {
            let (found, failed) = declared_in(root, &package.name, &target);
            tests.extend(found);
            unread.extend(failed);
        }
    }
    Ok((tests, unread.into_iter().collect()))
}

/// Read the module tree from this target's crate root. The same file can
/// appear under different module names, or in more than one test target.
fn declared_in(root: &Path, package: &str, target: &Target) -> (Vec<Declared>, Vec<PathBuf>) {
    let mut tree = ModuleTree {
        root,
        package,
        tests: Vec::new(),
        unread: Vec::new(),
        active: BTreeSet::new(),
    };
    let dir = target.src_path.parent().unwrap_or(root);
    tree.file(&target.src_path, dir, &mut Vec::new());
    (tree.tests, tree.unread)
}

struct ModuleTree<'a> {
    root: &'a Path,
    package: &'a str,
    tests: Vec<Declared>,
    unread: Vec<PathBuf>,
    active: BTreeSet<PathBuf>,
}

impl ModuleTree<'_> {
    fn file(&mut self, file: &Path, module_dir: &Path, modules: &mut Vec<String>) {
        let Ok(canonical) = file.canonicalize() else {
            return;
        };
        if !self.active.insert(canonical.clone()) {
            return;
        }
        let relative = canonical.strip_prefix(self.root).unwrap_or(&canonical);
        if let Some(parsed) = fs::read_to_string(file)
            .ok()
            .and_then(|source| syn::parse_file(&source).ok())
        {
            let mut ignored = Vec::new();
            if collect_ignored(&parsed.items, modules, &mut ignored) {
                self.tests.extend(ignored.into_iter().map(|test| Declared {
                    package: self.package.to_owned(),
                    file: relative.to_owned(),
                    path: test.path,
                    reason: test.reason,
                }));
            } else {
                self.unread.push(relative.to_owned());
            }
            self.modules(
                &parsed.items,
                file.parent().unwrap_or(module_dir),
                module_dir,
                modules,
            );
        } else {
            self.unread.push(relative.to_owned());
        }
        self.active.remove(&canonical);
    }

    fn modules(
        &mut self,
        items: &[syn::Item],
        path_attr_dir: &Path,
        module_dir: &Path,
        modules: &mut Vec<String>,
    ) {
        for item in items {
            let syn::Item::Mod(module) = item else {
                continue;
            };
            let name = module.ident.to_string();
            let name_on_disk = name.strip_prefix("r#").unwrap_or(&name);
            let explicit = module.attrs.iter().find_map(|attr| match &attr.meta {
                syn::Meta::NameValue(value) if value.path.is_ident("path") => match &value.value {
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(path),
                        ..
                    }) => Some(path.value()),
                    _ => None,
                },
                _ => None,
            });
            modules.push(name_on_disk.to_owned());
            if let Some((_, nested)) = &module.content {
                let dir = module_dir.join(explicit.as_deref().unwrap_or(name_on_disk));
                self.modules(nested, &dir, &dir, modules);
            } else if let Some(explicit) = explicit {
                // Outside inline modules, #[path] is relative to the file,
                // even for a conventional non-mod.rs child module.
                let path = path_attr_dir.join(explicit);
                if let Some(parent) = path.parent() {
                    self.file(&path, parent, modules);
                }
            } else {
                let dir = module_dir.join(name_on_disk);
                let flat = module_dir.join(format!("{name_on_disk}.rs"));
                let path = if flat.is_file() {
                    flat
                } else {
                    dir.join("mod.rs")
                };
                self.file(&path, &dir, modules);
            }
            modules.pop();
        }
    }
}

/// What is wrong with the reasons of `tests`: each must give the reason of
/// the integration that a module of its path is named after, since a pull
/// request starts the services of the integrations that a change calls for
/// by their reasons, and selects their tests by those names. A test whose
/// path names no integration, or several, is left to [`misnamed`].
pub fn mispaired(tests: &[Declared]) -> Vec<String> {
    let mut problems = Vec::new();
    for test in tests {
        let file = affected::printable(&test.file);
        let name = test.name();
        let Some(reason) = &test.reason else {
            problems.push(format!(
                "{file}: `{name}` is ignored without a reason. A pull request finds the tests \
                 that a change calls for by their reasons: give the one of the integration \
                 whose service it needs, such as \
                 `#[ignore = \"needs DATABASE_URL; run with --include-ignored\"]`"
            ));
            continue;
        };
        let Some(given) = by_reason(reason) else {
            problems.push(format!(
                "{file}: `{name}` is ignored for \"{reason}\", which no integration of \
                 xtask/src/integrations.rs gives, so no pull request would run it. Start the \
                 reason as the integration whose service it needs does ({}), or add the \
                 integration",
                INTEGRATIONS
                    .iter()
                    .map(|integration| format!("{}: \"{}…\"", integration.name, integration.reason))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            continue;
        };
        let modules = &test.path[..test.path.len() - 1];
        let named: Vec<&'static Integration> = INTEGRATIONS
            .iter()
            .filter(|integration| modules.iter().any(|module| module == integration.name))
            .collect();
        if let [module] = named.as_slice()
            && module.name != given.name
        {
            problems.push(format!(
                "{file}: `{name}` is in a module named after {module}, but ignored for \
                 \"{reason}\", the reason of {given}. A pull request that changes its file \
                 would start the services of {given} and run `{given}::`, which does not \
                 select it. Give it the reason of {module}, \"{}…\", or move it into \
                 `mod {given}`",
                module.reason,
                module = module.name,
                given = given.name,
            ));
        }
    }
    problems
}

/// The tests in `list`, the output of `cargo test -- --list --ignored`, that
/// no file of this target's `tests` declares, doc tests left out: a test ignored in a way
/// that xtask does not read, such as through a macro of its own, whose
/// reason no change finds. `unread` are the files whose syntax could not be
/// read, which may declare them.
pub fn undeclared(list: &str, tests: &[Declared], unread: &[PathBuf]) -> Vec<String> {
    let mut declared: BTreeMap<String, usize> = BTreeMap::new();
    for test in tests {
        *declared.entry(test.name()).or_default() += 1;
    }
    let mut problems = Vec::new();
    for listed in listed_tests(list) {
        match declared.get_mut(listed) {
            Some(count) if *count > 0 => *count -= 1,
            _ => problems.push(format!(
                "`{listed}` is ignored, but xtask finds no `#[ignore]` for it in the files of \
                 the packages it checks, so a change to its file would not call for its \
                 integration. Ignore it with an attribute on its function, or through \
                 `kernel::contract_tests!`, which xtask reads{}",
                if unread.is_empty() {
                    String::new()
                } else {
                    format!(
                        ". xtask could not read the syntax of {}",
                        unread
                            .iter()
                            .map(|path| affected::printable(path))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            )),
        }
    }
    problems
}

/// The workspace's Rust files, relative to `root`: those that git tracks,
/// and new ones it does not ignore.
pub fn rust_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let files = affected::git(
        root,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            "*.rs",
        ],
    )?;
    Ok(files
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect())
}

/// Whether a change to `path` calls for every integration.
pub fn calls_for_every_integration(path: &Path) -> bool {
    EVERY_INTEGRATION
        .iter()
        .any(|pattern| matches(pattern, path))
}

/// The integration tests that a change to the files in `changed`, relative
/// to the workspace root, calls for. `held` gives the integrations whose
/// tests each package holds, and `contents` what a changed Rust file holds
/// now: `None` when it is gone.
pub fn select(
    packages: &[Package],
    changed: &[PathBuf],
    held: &BTreeMap<String, BTreeSet<&'static str>>,
    contents: impl Fn(&Path) -> Option<String>,
) -> Selection {
    let held_in_package = |name: &str| held.get(name).cloned().unwrap_or_default();
    // The integrations whose tests the change calls for, in each package.
    let mut called_in: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    for path in changed {
        let owner = affected::owner(packages, path);
        if owner == Owner::Everything {
            return Selection::everywhere();
        }
        let mut called = listing(path);
        let unlisted = called.is_empty();
        if called.is_empty() && calls_for_every_integration(path) {
            return Selection::everywhere();
        }
        if called.is_empty() && path.extension().is_some_and(|extension| extension == "rs") {
            called = contents(path)
                .map(|contents| held_in(&contents))
                .unwrap_or_default();
        }

        // The packages whose tests the change can reach: those built from
        // the code, the package of the tests, or, for a file outside every
        // package, such as a service's settings, all of them.
        let reached: BTreeSet<&str> = match owner {
            Owner::Code(name) => affected::reached_from(packages, BTreeSet::from([name])),
            Owner::Tests(name) => BTreeSet::from([name]),
            Owner::Everything | Owner::Image | Owner::Nothing => packages
                .iter()
                .map(|package| package.name.as_str())
                .collect(),
        };
        if unlisted
            && (matches!(owner, Owner::Code(_))
                || (called.is_empty() && matches!(owner, Owner::Tests(_))))
        {
            // Code that no integration lists: every integration whose tests
            // are built from it, of those that follow code.
            called.extend(
                reached
                    .iter()
                    .flat_map(|name| held_in_package(name))
                    .filter(|name| named(name).is_some_and(|integration| integration.follows_code)),
            );
        }

        for name in reached {
            let here: BTreeSet<&'static str> = held_in_package(name)
                .intersection(&called)
                .copied()
                .collect();
            if !here.is_empty() {
                called_in.entry(name.to_owned()).or_default().extend(here);
            }
        }
    }
    Selection {
        names: called_in.values().flatten().copied().collect(),
        everywhere: false,
        runs: runs(&called_in, held),
    }
}

/// The integrations whose tests each package holds, from what its Rust
/// files hold.
pub fn held_by(
    root: &Path,
    packages: &[Package],
) -> Result<BTreeMap<String, BTreeSet<&'static str>>, String> {
    let mut held: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    for path in rust_files(root)? {
        let (Owner::Code(name) | Owner::Tests(name)) = affected::owner(packages, &path) else {
            continue;
        };
        // A file that git still tracks, but that is gone from the checkout.
        let Ok(contents) = fs::read_to_string(root.join(&path)) else {
            continue;
        };
        let integrations = held_in(&contents);
        if !integrations.is_empty() {
            held.entry(name.to_owned())
                .or_default()
                .extend(integrations);
        }
    }
    Ok(held)
}

/// The integration called `name`.
pub fn named(name: &str) -> Option<&'static Integration> {
    INTEGRATIONS
        .iter()
        .find(|integration| integration.name == name)
}

/// Check the ignored tests selected by Cargo, by package and target. Cargo
/// resolves package selectors (including name@version) before emitting artifacts.
pub fn check(root: &Path, options: &[&str]) -> Result<(usize, Vec<String>), String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into());
    let output = Command::new(cargo)
        .arg("test")
        .args(options)
        .args(["--no-run", "--message-format=json-render-diagnostics"])
        .current_dir(root)
        .output()
        .map_err(|err| format!("could not run cargo test: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "`cargo test {} --no-run` failed:\n{}",
            options.join(" "),
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    #[derive(serde::Deserialize)]
    struct Artifact {
        package_id: String,
        target: Target,
        executable: Option<PathBuf>,
        profile: Profile,
        manifest_path: PathBuf,
    }

    #[derive(serde::Deserialize)]
    struct Profile {
        test: bool,
    }

    let mut count = 0;
    let mut problems = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if message["reason"] != "compiler-artifact" {
            continue;
        }
        let artifact: Artifact = serde_json::from_value(message)
            .map_err(|err| format!("could not read Cargo's test artifacts: {err}"))?;
        let target = artifact.target;
        // Cargo also builds ordinary binaries for integration tests. Keep test
        // executables, including explicit integration targets with a custom harness.
        let Some(executable) = artifact
            .executable
            .filter(|_| artifact.profile.test || target.kind.iter().any(|kind| kind == "test"))
        else {
            continue;
        };
        let context = format!(
            "{} {} in {}",
            target.kind.join("/"),
            target.name,
            artifact.package_id
        );
        let output = Command::new(&executable)
            .args(["--list", "--ignored"])
            .current_dir(artifact.manifest_path.parent().unwrap_or(root))
            .output()
            .map_err(|err| format!("could not list ignored tests for {context}: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "could not list ignored tests for {context}: {}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        let list = String::from_utf8_lossy(&output.stdout);
        let (tests, unread) = declared_in(root, &artifact.package_id, &target);
        count += listed_tests(&list).count();
        let mut here = misnamed(&list);
        here.extend(mispaired(&tests));
        here.extend(undeclared(&list, &tests, &unread));
        problems.extend(
            here.into_iter()
                .map(|problem| format!("{context}: {problem}")),
        );
    }
    Ok((count, problems))
}

/// What is wrong with the names of the tests in `list`, the output of
/// `cargo test -- --list --ignored`: each must have one integration's name
/// as a segment of its path, and only one, so that a pull request that calls
/// for its integration runs it. No other integration's filter may match it
/// either: libtest matches `rabbitmq::` anywhere in a path, so in a module
/// such as `legacy_rabbitmq` it would run without its service. Doc tests are
/// left out: they need no service.
pub fn misnamed(list: &str) -> Vec<String> {
    let names: Vec<&str> = INTEGRATIONS
        .iter()
        .map(|integration| integration.name)
        .collect();
    listed_tests(list)
        .filter_map(|test| {
            // The last segment is the test's own name, not a module.
            let segments: Vec<&str> = test.split("::").collect();
            let found: Vec<&str> = segments[..segments.len() - 1]
                .iter()
                .copied()
                .filter(|segment| names.contains(segment))
                .collect();
            match found.as_slice() {
                [own] => {
                    let stray: Vec<&str> = names
                        .iter()
                        .copied()
                        .filter(|name| name != own && test.contains(&format!("{name}::")))
                        .collect();
                    (!stray.is_empty()).then(|| {
                        format!(
                            "`{test}` is named after {own}, but a module of its path ends with \
                             the name of {}, so {} would select it too: a pull request that \
                             calls for that integration alone would run it without its \
                             service. Rename that module",
                            stray.join(" and "),
                            stray
                                .iter()
                                .map(|name| format!("`{name}::`"))
                                .collect::<Vec<_>>()
                                .join(" and ")
                        )
                    })
                }
                [] => Some(format!(
                    "`{test}` is ignored, so it needs a service, but no module of its path is \
                     named after an integration: a pull request that changes the service's code \
                     would not run it. Put it in a module named after the integration whose \
                     service it needs, such as `mod postgres {{ use super::*; … }}`. The \
                     integrations are {}; a new one is added to xtask/src/integrations.rs and \
                     docker-compose.yml",
                    names.join(", ")
                )),
                several => Some(format!(
                    "`{test}` is in modules named after more than one integration ({}): name \
                     only the one whose service it needs",
                    several.join(", ")
                )),
            }
        })
        .collect()
}

/// The tests that `cargo test -- --list` lists, by path, doc tests left out:
/// `src/lib.rs - module::item (line 12)`.
pub fn listed_tests(list: &str) -> impl Iterator<Item = &str> {
    list.lines()
        .filter_map(|line| line.trim().strip_suffix(": test"))
        .filter(|test| !(test.contains(" - ") && test.ends_with(')')))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(name: &str, dir: &str, dependencies: &[&str]) -> Package {
        Package {
            name: name.to_owned(),
            dir: PathBuf::from(dir),
            dependencies: dependencies.iter().map(|name| (*name).to_owned()).collect(),
            dev_dependencies: Vec::new(),
        }
    }

    /// This workspace's shape, smaller: modules with adapters for Postgres,
    /// S3, SQS and RabbitMQ, a shared crate with Redis's, and `server`,
    /// which depends on them all.
    fn workspace() -> Vec<Package> {
        vec![
            package("kernel", "shared/kernel", &[]),
            package("platform", "shared/platform", &["kernel"]),
            package("users-domain", "modules/users/domain", &["kernel"]),
            package(
                "users-infrastructure",
                "modules/users/infrastructure",
                &["platform", "users-domain"],
            ),
            package("jobs-domain", "modules/jobs/domain", &["kernel"]),
            package(
                "jobs-application",
                "modules/jobs/application",
                &["jobs-domain"],
            ),
            package(
                "jobs-infrastructure",
                "modules/jobs/infrastructure",
                &["platform", "jobs-domain"],
            ),
            package(
                "files-infrastructure",
                "modules/files/infrastructure",
                &["platform"],
            ),
            package(
                "server",
                "server",
                &[
                    "platform",
                    "users-infrastructure",
                    "jobs-application",
                    "jobs-infrastructure",
                    "files-infrastructure",
                ],
            ),
            package("xtask", "xtask", &[]),
        ]
    }

    /// The integrations whose tests each package of [`workspace`] holds.
    fn held() -> BTreeMap<String, BTreeSet<&'static str>> {
        [
            ("users-infrastructure", &["postgres"][..]),
            ("jobs-infrastructure", &["postgres", "rabbitmq", "sqs"]),
            ("files-infrastructure", &["postgres", "s3"]),
            ("platform", &["redis"]),
            ("server", &["binary"]),
        ]
        .into_iter()
        .map(|(name, held)| (name.to_owned(), held.iter().copied().collect()))
        .collect()
    }

    /// An attribute that ignores a test, built so that this file holds none.
    fn ignored(reason: &str) -> String {
        format!("#[ignore = \"{reason}; run with --include-ignored\"]")
    }

    fn select_with(changed: &[(&str, Option<&str>)]) -> Selection {
        let paths: Vec<PathBuf> = changed
            .iter()
            .map(|(path, _)| PathBuf::from(path))
            .collect();
        select(&workspace(), &paths, &held(), |path| {
            changed
                .iter()
                .find(|(changed, _)| Path::new(changed) == path)
                .and_then(|(_, contents)| contents.map(str::to_owned))
        })
    }

    fn changing(paths: &[&str]) -> Selection {
        let changed: Vec<(&str, Option<&str>)> =
            paths.iter().map(|path| (*path, Some(""))).collect();
        select_with(&changed)
    }

    fn names(selection: &Selection) -> Vec<&'static str> {
        selection.names.iter().copied().collect()
    }

    /// The packages of every run.
    fn packages(selection: &Selection) -> Vec<&str> {
        let packages: BTreeSet<&str> = selection
            .runs
            .iter()
            .flat_map(|run| run.packages.iter().map(String::as_str))
            .collect();
        packages.into_iter().collect()
    }

    fn run(packages: &[&str], names: &[&'static str]) -> Run {
        Run {
            packages: packages.iter().map(|name| (*name).to_owned()).collect(),
            names: names.iter().copied().collect(),
        }
    }

    #[test]
    fn a_pattern_matches_a_file_a_directory_or_any_one_segment() {
        let path = Path::new;
        assert!(matches(
            "shared/platform/src/cache.rs",
            path("shared/platform/src/cache.rs")
        ));
        assert!(!matches(
            "shared/platform/src/cache.rs",
            path("shared/platform/src/cache.rs.orig")
        ));
        assert!(matches(
            "modules/*/infrastructure/src/postgres.rs",
            path("modules/users/infrastructure/src/postgres.rs")
        ));
        assert!(!matches(
            "modules/*/infrastructure/src/postgres.rs",
            path("modules/users/application/src/postgres.rs")
        ));
        assert!(matches(
            "modules/*/infrastructure/migrations/",
            path("modules/users/infrastructure/migrations/20261201000000_create_users.sql")
        ));
        assert!(
            !matches(
                "modules/*/infrastructure/migrations/",
                path("modules/users/infrastructure/migrations")
            ),
            "a directory's entry matches what it holds, not a file of its name"
        );
    }

    #[test]
    fn an_adapter_calls_for_its_integration_alone() {
        let rabbitmq = changing(&["modules/jobs/infrastructure/src/rabbitmq.rs"]);
        assert_eq!(names(&rabbitmq), ["rabbitmq"]);
        assert_eq!(packages(&rabbitmq), ["jobs-infrastructure"]);
        assert!(!rabbitmq.everywhere);

        let migration = changing(&["modules/users/infrastructure/migrations/20261201000000_a.sql"]);
        assert_eq!(names(&migration), ["postgres"]);
        assert_eq!(packages(&migration), ["users-infrastructure"]);

        assert_eq!(
            names(&changing(&["modules/jobs/infrastructure/src/message.rs"])),
            ["rabbitmq", "sqs"],
            "both brokers carry the messages it writes"
        );
        assert_eq!(
            names(&changing(&["modules/files/infrastructure/src/s3.rs"])),
            ["s3"]
        );
        assert_eq!(
            names(&changing(&["shared/platform/src/cache.rs"])),
            ["redis"]
        );
    }

    #[test]
    fn a_new_adapter_named_after_its_integration_calls_for_its_tests() {
        assert!(
            changing(&["modules/users/infrastructure/src/redis.rs"])
                .names
                .is_empty(),
            "users-infrastructure holds no Redis test yet: there is nothing to run"
        );

        // `held` is read from the files as the change leaves them: with its
        // tests, the package holds Redis's.
        let mut held = held();
        held.entry("users-infrastructure".to_owned())
            .or_default()
            .insert("redis");
        let contract = ignored("needs Valkey or Redis on localhost:6379");
        let selection = select(
            &workspace(),
            &[
                PathBuf::from("modules/users/infrastructure/src/redis.rs"),
                PathBuf::from("modules/users/infrastructure/tests/contract.rs"),
            ],
            &held,
            |path| path.ends_with("contract.rs").then(|| contract.clone()),
        );
        assert_eq!(names(&selection), ["redis"], "and not Postgres's");
        assert_eq!(packages(&selection), ["users-infrastructure"]);
    }

    #[test]
    fn a_file_that_holds_a_test_calls_for_its_integration() {
        let contract = format!(
            "kernel::contract_tests! {{\n    checks: [claims_a_job];\n    #[tokio::test]\n    \
             in_memory() => queue();\n    #[sqlx::test]\n    {}\n    \
             postgres(pool: PgPool) => PgJobQueue::new(pool);\n    #[tokio::test]\n    {}\n    \
             rabbitmq() => rabbit().await;\n}}",
            ignored("needs DATABASE_URL"),
            ignored("needs RabbitMQ on localhost:5672 (docker compose up -d)"),
        );
        let selection = select_with(&[(
            "modules/jobs/infrastructure/tests/contract.rs",
            Some(&contract),
        )]);
        assert_eq!(names(&selection), ["postgres", "rabbitmq"]);
        assert_eq!(packages(&selection), ["jobs-infrastructure"]);
    }

    #[test]
    fn other_code_calls_for_the_integrations_whose_tests_are_built_from_it() {
        let domain = changing(&["modules/users/domain/src/user.rs"]);
        assert_eq!(names(&domain), ["postgres"]);
        assert_eq!(
            packages(&domain),
            ["users-infrastructure"],
            "the users module's Postgres tests, and no other module's"
        );

        let kernel = changing(&["shared/kernel/src/error.rs"]);
        assert_eq!(
            names(&kernel),
            ["postgres", "rabbitmq", "redis", "s3", "sqs"]
        );
        assert!(!kernel.everywhere);

        assert_eq!(
            names(&changing(&["modules/jobs/infrastructure/src/lib.rs"])),
            ["postgres", "rabbitmq", "sqs"],
            "a file no integration lists calls for each of its package's"
        );
        assert!(
            changing(&["modules/jobs/application/src/run.rs"])
                .names
                .is_empty(),
            "no integration test is built from a use case"
        );
    }

    #[test]
    fn unlisted_shared_code_calls_for_code_following_integrations_even_if_it_holds_a_test() {
        let choice = select_with(&[(
            "modules/jobs/infrastructure/src/lib.rs",
            Some(&ignored("needs DATABASE_URL")),
        )]);
        assert_eq!(names(&choice), ["postgres", "rabbitmq", "sqs"]);
    }

    #[test]
    fn a_test_file_that_names_no_service_calls_for_those_of_its_package() {
        assert_eq!(
            names(&changing(&["modules/jobs/infrastructure/tests/support.rs"])),
            ["postgres", "rabbitmq", "sqs"]
        );
        assert!(
            changing(&["server/tests/api/orders.rs"]).names.is_empty(),
            "the API tests need no service"
        );
        assert_eq!(
            names(&select_with(&[(
                "modules/jobs/infrastructure/tests/sqs.rs",
                None
            )])),
            ["postgres", "rabbitmq", "sqs"],
            "nor does a file that is gone"
        );
    }

    #[test]
    fn the_binary_runs_for_its_own_files_alone() {
        for path in [
            "server/src/main.rs",
            "server/tests/support/database.rs",
            "shared/platform/src/config.rs",
        ] {
            let selection = changing(&[path]);
            assert_eq!(names(&selection), ["binary"], "{path}");
            assert_eq!(packages(&selection), ["server"], "{path}");
        }
        let test = select_with(&[(
            "server/tests/probes.rs",
            Some(&ignored("starts the binary, which needs DATABASE_URL")),
        )]);
        assert_eq!(names(&test), ["binary"]);
        assert!(
            changing(&["server/src/bridges/orders.rs"]).names.is_empty(),
            "a bridge translates between modules: its tests need no service"
        );
        assert!(changing(&["server/src/bridges.rs"]).names.is_empty());
        assert!(
            !changing(&["modules/users/domain/src/user.rs"])
                .names
                .contains("binary")
        );
    }

    #[test]
    fn the_services_and_the_contract_macro_call_for_every_integration() {
        for path in [
            "docker-compose.yml",
            "docker/postgres/init.sql",
            "shared/kernel/src/testing.rs",
            "Cargo.lock",
        ] {
            assert_eq!(changing(&[path]), Selection::everywhere(), "{path}");
        }
    }

    #[test]
    fn a_service_s_settings_call_for_its_tests_in_every_package() {
        let selection = changing(&["docker/elasticmq.conf"]);
        assert_eq!(names(&selection), ["sqs"]);
        assert_eq!(packages(&selection), ["jobs-infrastructure"]);
    }

    #[test]
    fn the_docs_and_the_image_call_for_none() {
        assert_eq!(
            changing(&["README.md", "docs/testing.md", "Dockerfile"]),
            Selection::default()
        );
    }

    #[test]
    fn a_run_selects_in_each_package_what_the_change_calls_for_there() {
        let kernel = changing(&["shared/kernel/src/error.rs"]);
        assert_eq!(
            kernel.runs,
            [run(
                &[
                    "files-infrastructure",
                    "jobs-infrastructure",
                    "platform",
                    "users-infrastructure"
                ],
                &["postgres", "rabbitmq", "redis", "s3", "sqs"]
            )],
            "each package runs each of its integrations: one run does"
        );

        let both = changing(&[
            "modules/jobs/infrastructure/src/rabbitmq.rs",
            "modules/users/infrastructure/migrations/20261201000000_a.sql",
        ]);
        assert_eq!(names(&both), ["postgres", "rabbitmq"]);
        assert_eq!(
            both.runs,
            [
                run(&["users-infrastructure"], &["postgres"]),
                run(&["jobs-infrastructure"], &["rabbitmq"]),
            ],
            "one run with both filters would run the Postgres tests of jobs-infrastructure too"
        );
    }

    #[test]
    fn outputs_name_the_services_and_each_run() {
        let selection = changing(&[
            "modules/jobs/infrastructure/src/rabbitmq.rs",
            "server/src/main.rs",
        ]);
        assert_eq!(
            selection.github_output(),
            "integrations=binary rabbitmq\nservices=postgres rabbitmq\n\
             runs<<END_OF_RUNS\n-p jobs-infrastructure -p server|binary:: rabbitmq::\nEND_OF_RUNS\n"
        );
        assert_eq!(
            changing(&[
                "modules/jobs/infrastructure/src/rabbitmq.rs",
                "modules/users/infrastructure/migrations/20261201000000_a.sql",
            ])
            .github_output(),
            "integrations=postgres rabbitmq\nservices=postgres rabbitmq\n\
             runs<<END_OF_RUNS\n-p users-infrastructure|postgres::\n\
             -p jobs-infrastructure|rabbitmq::\nEND_OF_RUNS\n"
        );
        assert_eq!(
            Selection::everywhere().github_output(),
            "integrations=binary postgres rabbitmq redis s3 sqs\n\
             services=elasticmq postgres rabbitmq s3mock valkey\n\
             runs<<END_OF_RUNS\n--workspace|\nEND_OF_RUNS\n"
        );
        assert_eq!(
            Selection::default().github_output(),
            "integrations=\nservices=\nruns=\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn commands_require_ready_services_but_run_every_selected_test_command() {
        let commands = changing(&[
            "modules/jobs/infrastructure/src/rabbitmq.rs",
            "modules/users/infrastructure/migrations/20261201000000_a.sql",
        ])
        .commands()
        .expect("selected tests");
        for (docker_status, first_test_status, expected, output) in [
            (7, 0, 7, ""),
            (0, 1, 1, "postgres\nrabbitmq\n"),
            (0, 0, 0, "postgres\nrabbitmq\n"),
        ] {
            let result = Command::new("sh")
                .args(["-ec", &format!(
                    r#"
                    docker() {{ [ "$*" = "compose up -d --wait postgres rabbitmq" ] || return 8; return {docker_status}; }}
                    cargo() {{
                        case "$*" in
                            "test -p users-infrastructure -- --ignored postgres::")
                                [ "$DATABASE_URL" = "postgres://bento:bento@localhost:5432/bento" ] || return 9
                                echo postgres
                                return {first_test_status}
                                ;;
                            "test -p jobs-infrastructure -- --ignored rabbitmq::") echo rabbitmq ;;
                            *) return 10 ;;
                        esac
                    }}
                    {commands}
                    "#
                )])
                .output()
                .expect("run printed commands with fixture commands");
            assert_eq!(result.status.code(), Some(expected));
            assert_eq!(String::from_utf8_lossy(&result.stdout), output);
        }
        assert_eq!(Selection::default().commands(), None);
    }

    #[test]
    fn doc_tests_are_not_listed() {
        let list = "jobs::rabbitmq::claims_a_job: test\n\
                    src/testing.rs - contract_tests (line 12): test\n\
                    2 tests, 0 benchmarks\n";
        assert_eq!(
            listed_tests(list).collect::<Vec<_>>(),
            ["jobs::rabbitmq::claims_a_job"]
        );
    }

    #[test]
    fn a_test_is_held_only_where_it_is_ignored_with_the_reason() {
        let test = |attribute: &str| format!("#[tokio::test]\n{attribute}\nasync fn a_test() {{}}");
        assert_eq!(
            held_in(&test(&ignored("needs DATABASE_URL"))),
            BTreeSet::from(["postgres"])
        );
        assert_eq!(
            held_in(&test(&format!(
                "#[ignore=r\"{}\"]",
                "needs S3Mock on localhost:9090"
            ))),
            BTreeSet::from(["s3"]),
            "a raw string is a reason too"
        );
        assert_eq!(
            held_in(&test(&ignored(
                "starts the binary, which needs DATABASE_URL"
            ))),
            BTreeSet::from(["binary"])
        );
        assert!(
            held_in(
                "fn check() -> Result<(), &'static str> { Err(\"needs DATABASE_URL to be set\") }"
            )
            .is_empty(),
            "a message that starts the same way is no test"
        );
        assert!(
            held_in(&format!(
                "/// ```ignore\n/// {}\n/// fn example() {{}}\n/// ```\nfn documented() {{}}",
                ignored("needs DATABASE_URL")
            ))
            .is_empty(),
            "nor is an example in a comment"
        );
        assert_eq!(
            held_in(&format!(
                "{}\nfn half_written(",
                ignored("needs Valkey or Redis on localhost:6379")
            )),
            BTreeSet::from(["redis"]),
            "a file whose syntax cannot be read holds each integration whose reason it holds"
        );
    }

    #[test]
    fn ignored_tests_are_read_from_the_syntax() {
        let file = format!(
            "mod tests {{\n    mod redis {{\n        #[tokio::test]\n        {}\n        \
             async fn counts() {{}}\n    }}\n    #[test]\n    #[ignore]\n    fn bare() {{}}\n    \
             #[test]\n    fn runs() {{}}\n}}\n\
             kernel::contract_tests! {{\n    checks: [claims, gives_back];\n    #[tokio::test]\n    \
             in_memory() => queue();\n    \
             #[sqlx::test(migrator = \"jobs_infrastructure::MIGRATOR\")]\n    {}\n    \
             postgres(pool: PgPool) => {{ PgJobQueue::new(pool) }};\n}}\n",
            ignored("needs Valkey or Redis on localhost:6379"),
            ignored("needs DATABASE_URL"),
        );
        let tests = ignored_in(&file).expect("the file parses");
        let found: Vec<(String, Option<&str>)> = tests
            .iter()
            .map(|test| (test.path.join("::"), test.reason.as_deref()))
            .collect();
        let redis = Some("needs Valkey or Redis on localhost:6379; run with --include-ignored");
        let postgres = Some("needs DATABASE_URL; run with --include-ignored");
        assert_eq!(
            found,
            [
                ("tests::redis::counts".to_owned(), redis),
                ("tests::bare".to_owned(), None),
                ("postgres::claims".to_owned(), postgres),
                ("postgres::gives_back".to_owned(), postgres),
            ]
        );
        assert_eq!(
            ignored_in("kernel::contract_tests! { postgres() => queue(); }"),
            None,
            "a call that does not parse leaves what the file ignores unknown"
        );
        assert_eq!(ignored_in("fn half_written("), None);
    }

    #[test]
    fn cargo_targets_keep_their_declared_modules_and_ignore_reasons_separate() {
        let root = std::env::temp_dir().join(format!("bento-test-targets-{}", std::process::id()));
        fs::create_dir_all(root.join("tests/support")).expect("create test sources");
        let files = [
            (
                "Cargo.toml",
                "[package]\nname = \"queues\"\nversion = \"0.1.0\"\nedition = \"2024\"",
            ),
            (
                "tests/contract.rs",
                "#[path = \"support/checks.rs\"] mod explicit; mod support;",
            ),
            (
                "tests/support/checks.rs",
                "mod postgres { #[test] #[ignore = \"needs DATABASE_URL\"] fn claims() {} }",
            ),
            (
                "tests/support/mod.rs",
                "mod rabbitmq { #[test] #[ignore = \"needs RabbitMQ\"] fn sends() {} }",
            ),
            // An identical libtest name, ignored through a macro xtask does not read.
            (
                "tests/other.rs",
                "mod explicit { mod postgres {
                macro_rules! ignored { () => { #[test] #[ignore] fn claims() {} }; }
                ignored!();
            } }",
            ),
            ("src/lib.rs", ""),
        ];
        fs::create_dir_all(root.join("src")).expect("create library source directory");
        for (path, contents) in files {
            fs::write(root.join(path), contents).expect("write fixture source");
        }
        let target_dir = root.join("target");
        let target_dir = target_dir.to_str().expect("UTF-8 fixture path");
        let one = check(
            &root,
            &[
                "-p",
                "queues@0.1.0",
                "--test",
                "contract",
                "--target-dir",
                target_dir,
                "--offline",
            ],
        );
        let all = check(
            &root,
            &["-p", "queues", "--target-dir", target_dir, "--offline"],
        );
        fs::remove_dir_all(&root).expect("remove fixture");
        assert_eq!(one.expect("list contract ignored tests"), (2, Vec::new()));
        let (count, problems) = all.expect("list ignored tests of both targets");
        assert_eq!(count, 3);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("test other in "));
        assert!(problems[0].contains("`explicit::postgres::claims` is ignored, but"));
    }

    fn declared_as(path: &str, reason: Option<&str>) -> Declared {
        Declared {
            package: "jobs-infrastructure".to_owned(),
            file: PathBuf::from("modules/jobs/infrastructure/tests/contract.rs"),
            path: path.split("::").map(str::to_owned).collect(),
            reason: reason.map(str::to_owned),
        }
    }

    #[test]
    fn each_ignored_test_gives_the_reason_of_its_integration() {
        let postgres = Some("needs DATABASE_URL; run with --include-ignored");
        assert!(
            mispaired(&[
                declared_as("postgres::claims", postgres),
                declared_as(
                    "queue::rabbitmq::claims",
                    Some("needs RabbitMQ on localhost:5672 (docker compose up -d)")
                ),
                declared_as("claims", postgres),
                declared_as("postgres::redis::a_mix_up", postgres),
            ])
            .is_empty(),
            "a path that names no integration, or several, is left to `misnamed`"
        );

        let wrong = mispaired(&[
            declared_as("rabbitmq::claims", postgres),
            declared_as("postgres::bare", None),
            declared_as("postgres::stores", Some("needs MySQL on localhost:3306")),
        ]);
        assert_eq!(wrong.len(), 3, "{wrong:?}");
        assert!(
            wrong[0].contains("`rabbitmq::claims` is in a module named after rabbitmq"),
            "{}",
            wrong[0]
        );
        assert!(wrong[0].contains("\"needs RabbitMQ…\""), "{}", wrong[0]);
        assert!(wrong[1].contains("without a reason"), "{}", wrong[1]);
        assert!(wrong[2].contains("which no integration"), "{}", wrong[2]);
    }

    #[test]
    fn each_listed_test_is_one_that_a_file_declares() {
        let postgres = Some("needs DATABASE_URL; run with --include-ignored");
        let list = "postgres::claims: test\npostgres::claims: test\n\
                    src/lib.rs - doc (line 3): test\n";
        assert!(
            undeclared(
                list,
                &[
                    declared_as("postgres::claims", postgres),
                    declared_as("postgres::claims", postgres)
                ],
                &[]
            )
            .is_empty(),
            "two test binaries may hold a test of the same name"
        );

        let missing = undeclared(
            list,
            &[declared_as("postgres::claims", postgres)],
            &[PathBuf::from("modules/jobs/infrastructure/src/new.rs")],
        );
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert!(missing[0].starts_with("`postgres::claims` is ignored, but"));
        assert!(
            missing[0].contains("modules/jobs/infrastructure/src/new.rs"),
            "{}",
            missing[0]
        );
    }

    #[test]
    fn every_ignored_test_names_one_integration() {
        let list = "\
credentials::postgres::stores_a_credential: test
revoked_tokens::redis::a_revoked_token_stays_revoked: test
rabbitmq::a_queue_of_another_type_is_refused: test
postgres::redis_url::is_read: test
shared/kernel/src/testing.rs - testing::contract_tests (line 325): test

4 tests, 0 benchmarks
";
        assert!(misnamed(list).is_empty(), "{:?}", misnamed(list));

        let wrong = misnamed(
            "reset_link_survives_a_failed_credential_write: test\n\
             postgres::redis::a_mix_up: test\n\
             mysql::stores_a_user: test\n\
             users::postgres: test\n\
             legacy_rabbitmq::postgres::claims: test\n",
        );
        assert_eq!(wrong.len(), 5, "{wrong:?}");
        assert!(wrong[0].contains("no module of its path"), "{}", wrong[0]);
        assert!(wrong[0].contains("mod postgres"), "{}", wrong[0]);
        assert!(wrong[1].contains("more than one integration (postgres, redis)"));
        assert!(
            wrong[2].contains("no module of its path"),
            "an integration that is not registered is none"
        );
        assert!(
            wrong[3].contains("no module of its path"),
            "a test's own name is not a module"
        );
        assert!(
            wrong[4].contains("is named after postgres")
                && wrong[4].contains("so `rabbitmq::` would select it too"),
            "libtest matches a filter anywhere in a path: {}",
            wrong[4]
        );
    }

    #[test]
    fn each_integration_has_a_reason_of_its_own() {
        for integration in INTEGRATIONS {
            for other in INTEGRATIONS
                .iter()
                .filter(|other| other.name != integration.name)
            {
                assert!(
                    !other.reason.starts_with(integration.reason),
                    "{}'s reason starts as {}'s does",
                    other.name,
                    integration.name
                );
            }
        }
    }
}
