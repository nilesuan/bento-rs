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
//! files alone. A file of tests that holds none, such as one of helpers,
//! calls for its package's, and for those of each test binary that declares
//! it, the binary's included. A change to the services, or to the macro that
//! runs each port's contract, calls for every integration, and so does a
//! change to what every build reads, such as `Cargo.lock`.
//!
//! To add one, such as MySQL: add its service to `docker-compose.yml`, add it
//! to [`INTEGRATIONS`], write its adapter in a file named after it
//! (`modules/users/infrastructure/src/mysql.rs`), and put its tests in a
//! module named after it, ignored with its reason.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

use serde::Deserialize;

use crate::affected::{self, Owner, Package};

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
    /// when its tests need Postgres. As a pull request does, they stop if
    /// the services do not start, make every run, and fail if any run fails.
    /// None when no integration test is called for.
    pub fn commands(&self) -> Option<String> {
        if self.names.is_empty() {
            return None;
        }
        let services = self.services();
        let start = format!(
            "docker compose up -d --wait {}",
            services.iter().copied().collect::<Vec<_>>().join(" ")
        );
        let mut tests = Vec::new();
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
            tests.push(format!("{database}{}", test.join(" ")));
        }
        Some(match tests.as_slice() {
            [test] => format!("{start} &&\n  {test}"),
            // In a subshell, whose `exit` leaves the shell they are pasted
            // into open.
            tests => format!(
                "{start} && (\n  failed=0\n{}\n  exit \"$failed\"\n)",
                tests
                    .iter()
                    .map(|test| format!("  {test} || failed=1"))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        })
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

/// The tests that `contents`, a Rust file, ignores in any build: each
/// function with an `#[ignore]`, one that a `cfg_attr` gives included, and
/// each check that `kernel::contract_tests!` runs against an adapter it
/// ignores. Read from the syntax, so that a comment or a string that shows
/// the attribute holds no test, and a raw string is a reason. `None` when
/// the file, or a call of `kernel::contract_tests!` in it, does not parse:
/// what it ignores is not known.
pub fn ignored_in(contents: &str) -> Option<Vec<Ignored>> {
    read(contents, Build::Any).map(|read| read.tests.into_iter().map(|test| test.value).collect())
}

/// The builds that the syntax of a Rust file is read for.
#[derive(Debug, Clone, Copy)]
pub enum Build<'a> {
    /// Any build: what a `cfg` leaves out is read too, and so is each
    /// attribute that a `cfg_attr` gives, whatever it tests, and a module's
    /// files are looked for wherever a build can put them. What a change to
    /// a file can call for is what any build of it holds.
    Any,
    /// The build that a configuration describes, such as that of a test
    /// binary that `cargo test` builds: only what rustc compiles there.
    Of(&'a Configuration),
}

impl Build<'_> {
    fn holds(self, predicate: &Predicate) -> bool {
        match self {
            Self::Any => true,
            Self::Of(configuration) => configuration.holds(predicate),
        }
    }
}

/// The options that a build compiles in, as `cfg` tests them: a name, such
/// as `unix` or `test`, or a name and a value, such as
/// `feature = "testing"`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Configuration {
    options: BTreeSet<(String, Option<String>)>,
}

impl Configuration {
    /// The options that `lines` set, written as `rustc --print cfg` prints
    /// them and as a build script sets them: `unix`, `target_os="linux"`.
    pub fn from_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> Self {
        let mut configuration = Self::default();
        for line in lines.into_iter().map(str::trim) {
            match line.split_once('=') {
                Some((name, value)) => {
                    configuration.set(name.trim(), Some(value.trim().trim_matches('"')));
                }
                None if !line.is_empty() => configuration.set(line, None),
                None => {}
            }
        }
        configuration
    }

    /// Sets the option `name`, with `value` if it has one.
    pub fn set(&mut self, name: &str, value: Option<&str>) {
        self.options
            .insert((name.to_owned(), value.map(str::to_owned)));
    }

    /// Takes out each option called `name`.
    pub fn unset(&mut self, name: &str) {
        self.options.retain(|(option, _)| option != name);
    }

    /// It, with the options of `other` too.
    pub fn and(&self, other: &Self) -> Self {
        let mut both = self.clone();
        both.options.extend(other.options.iter().cloned());
        both
    }

    fn holds(&self, predicate: &Predicate) -> bool {
        match predicate {
            Predicate::Literal(value) => *value,
            Predicate::Option(name, value) => self.options.contains(&(name.clone(), value.clone())),
            Predicate::All(all) => all.iter().all(|predicate| self.holds(predicate)),
            Predicate::Any(any) => any.iter().any(|predicate| self.holds(predicate)),
            Predicate::Not(not) => !self.holds(not),
        }
    }
}

/// What a `cfg` tests: an option, `true` or `false`, or `all`, `any` or
/// `not` of others.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Predicate {
    Literal(bool),
    Option(String, Option<String>),
    All(Vec<Predicate>),
    Any(Vec<Predicate>),
    Not(Box<Predicate>),
}

impl syn::parse::Parse for Predicate {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        if input.peek(syn::LitBool) {
            return Ok(Self::Literal(input.parse::<syn::LitBool>()?.value));
        }
        let name: syn::Ident = input.parse()?;
        if input.peek(syn::Token![=]) {
            input.parse::<syn::Token![=]>()?;
            let value: syn::LitStr = input.parse()?;
            return Ok(Self::Option(name.to_string(), Some(value.value())));
        }
        if !input.peek(syn::token::Paren) {
            return Ok(Self::Option(name.to_string(), None));
        }
        let operands;
        syn::parenthesized!(operands in input);
        let mut operands: Vec<Self> =
            syn::punctuated::Punctuated::<Self, syn::Token![,]>::parse_terminated(&operands)?
                .into_iter()
                .collect();
        match name.to_string().as_str() {
            "all" => Ok(Self::All(operands)),
            "any" => Ok(Self::Any(operands)),
            "not" if operands.len() == 1 => Ok(Self::Not(Box::new(operands.remove(0)))),
            _ => Err(syn::Error::new(
                name.span(),
                "expected `all`, `any` or `not` of one",
            )),
        }
    }
}

/// A `cfg_attr`: what it tests, then the attributes it gives where that
/// holds.
struct CfgAttr {
    predicate: Predicate,
    attributes: Vec<syn::Meta>,
}

impl syn::parse::Parse for CfgAttr {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let predicate = input.parse()?;
        input.parse::<syn::Token![,]>()?;
        let attributes =
            syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated(input)?
                .into_iter()
                .collect();
        Ok(Self {
            predicate,
            attributes,
        })
    }
}

/// A value and the conditions under which the build gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Guarded<T> {
    value: T,
    when: Vec<Predicate>,
}

/// Whether conditions can hold together. Treat each cfg option as independent
/// so selection stays conservative about which targets and features can coexist.
fn compatible(conditions: &[Predicate]) -> bool {
    type Term<'a> = (&'a Predicate, bool);

    fn search<'a>(mut pending: Vec<Term<'a>>, mut assigned: Vec<Term<'a>>) -> bool {
        while let Some((predicate, positive)) = pending.pop() {
            match predicate {
                Predicate::Literal(value) if *value != positive => return false,
                Predicate::Literal(_) => {}
                Predicate::Option(..) => {
                    if assigned.contains(&(predicate, !positive)) {
                        return false;
                    }
                    assigned.push((predicate, positive));
                }
                Predicate::Not(inner) => pending.push((inner, !positive)),
                Predicate::All(items) | Predicate::Any(items) => {
                    if matches!(predicate, Predicate::All(_)) == positive {
                        pending.extend(items.iter().map(|item| (item, positive)));
                    } else {
                        return items.iter().any(|item| {
                            let mut branch = pending.clone();
                            branch.push((item, positive));
                            search(branch, assigned.clone())
                        });
                    }
                }
            }
        }
        true
    }

    search(
        conditions
            .iter()
            .map(|predicate| (predicate, true))
            .collect(),
        Vec::new(),
    )
}

/// An attribute that the reader looks for, as an item is given it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Given {
    /// `#[ignore]`, with the reason it gives, if any.
    Ignore(Option<String>),
    /// `#[path = "…"]`.
    Path(String),
}

/// The attributes that `attrs` give an item in `build`, of those the reader
/// looks for: `None` when a `cfg` among them leaves the item out there, and
/// otherwise the others, each `cfg_attr` replaced by what it gives there.
fn attributes_in(attrs: &[syn::Attribute], build: Build<'_>) -> Option<Attributes> {
    let mut attrs_in = Attributes::default();
    attrs
        .iter()
        .all(|attr| give(&attr.meta, build, &[], &mut attrs_in))
        .then_some(attrs_in)
}

#[derive(Default)]
struct Attributes {
    given: Vec<Guarded<Given>>,
    when: Vec<Predicate>,
}

fn give(meta: &syn::Meta, build: Build<'_>, when: &[Predicate], attrs: &mut Attributes) -> bool {
    if let syn::Meta::List(list) = meta {
        if list.path.is_ident("cfg") {
            let Ok(predicate) = list.parse_args::<Predicate>() else {
                return true;
            };
            return match build {
                Build::Of(_) => build.holds(&predicate),
                Build::Any => {
                    let condition = if when.is_empty() {
                        predicate
                    } else {
                        Predicate::Any(vec![
                            Predicate::Not(Box::new(Predicate::All(when.to_vec()))),
                            predicate,
                        ])
                    };
                    attrs.when.push(condition);
                    true
                }
            };
        }
        if list.path.is_ident("cfg_attr") {
            let Ok(cfg_attr) = list.parse_args::<CfgAttr>() else {
                return true;
            };
            if !build.holds(&cfg_attr.predicate) {
                return true;
            }
            let mut when = when.to_vec();
            if matches!(build, Build::Any) {
                when.push(cfg_attr.predicate);
            }
            return cfg_attr
                .attributes
                .iter()
                .all(|meta| give(meta, build, &when, attrs));
        }
    }
    let value = if meta.path().is_ident("ignore") {
        Some(Given::Ignore(string_of(meta)))
    } else if meta.path().is_ident("path") {
        string_of(meta).map(Given::Path)
    } else {
        None
    };
    if let Some(value) = value {
        attrs.given.push(Guarded {
            value,
            when: when.to_vec(),
        });
    }
    true
}

/// What the syntax of a Rust file says of its tests, in a build.
#[derive(Debug, Default)]
struct Read {
    /// The tests it ignores.
    tests: Vec<Guarded<Ignored>>,
    when: Vec<Predicate>,
    /// The modules it declares whose items are in files of their own.
    modules: Vec<Declaration>,
}

/// A module whose items are in a file of its own: `mod queue;`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Declaration {
    /// The inline modules around it in its file, outermost first.
    within: Vec<Inline>,
    /// Its name.
    name: String,
    /// The files that its `#[path]` names: the one rustc reads in the build,
    /// or in any build, each that a `cfg_attr` can give.
    paths: Vec<Guarded<String>>,
    when: Vec<Predicate>,
    /// Whether rustc can read it from where it looks without a `#[path]`,
    /// `queue.rs` or `queue/mod.rs`.
    conventional: Option<Vec<Predicate>>,
}

/// An inline module, `mod tests { … }`, and the directories, in the one
/// around it, that hold the files of the modules it declares: the one that
/// its `#[path]` names, or the one named after it, or in any build each
/// that it can be.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Inline {
    name: String,
    directories: Vec<Guarded<String>>,
}

/// `contents`, read as a Rust file in `build`: `None` when it, or a call of
/// `kernel::contract_tests!` in it, does not parse. A file that its own
/// `#![cfg]` leaves out holds nothing there.
fn read(contents: &str, build: Build<'_>) -> Option<Read> {
    let file = syn::parse_file(contents).ok()?;
    let mut read = Read::default();
    let Some(attrs) = attributes_in(&file.attrs, build) else {
        return Some(read);
    };
    read.when = attrs.when;
    collect(&file.items, build, &mut Vec::new(), &[], &mut read).then_some(read)
}

/// Adds to `read` what `items`, inside the inline modules `within`, ignore
/// and declare in `build`. False when a call of `kernel::contract_tests!`
/// does not parse.
fn collect(
    items: &[syn::Item],
    build: Build<'_>,
    within: &mut Vec<Inline>,
    enclosing: &[Predicate],
    read: &mut Read,
) -> bool {
    for item in items {
        match item {
            syn::Item::Mod(module) => {
                let Some(attrs) = attributes_in(&module.attrs, build) else {
                    continue;
                };
                let name = module.ident.to_string();
                let (paths, conventional) = first_given(&attrs, |attr| match attr {
                    Given::Path(path) => Some(path.clone()),
                    Given::Ignore(_) => None,
                });
                let when = combined(enclosing, &attrs.when);
                match &module.content {
                    Some((_, items)) => {
                        let directories = paths
                            .into_iter()
                            .chain(conventional.map(|when| Guarded {
                                value: name.clone(),
                                when,
                            }))
                            .collect();
                        within.push(Inline { name, directories });
                        let parsed = collect(items, build, within, &when, read);
                        within.pop();
                        if !parsed {
                            return false;
                        }
                    }
                    None => {
                        read.modules.push(Declaration {
                            within: within.clone(),
                            name,
                            paths,
                            when,
                            conventional,
                        });
                    }
                }
            }
            syn::Item::Fn(function) => {
                let Some(attrs) = attributes_in(&function.attrs, build) else {
                    continue;
                };
                for reason in ignore_reasons(&attrs) {
                    let mut path = names(within);
                    path.push(function.sig.ident.to_string());
                    record(read, path, reason, enclosing, &attrs.when);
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
                let Some(attrs) = attributes_in(&item.attrs, build) else {
                    continue;
                };
                let enclosing = combined(enclosing, &attrs.when);
                let Ok(contract) = item.mac.parse_body::<ContractTests>() else {
                    return false;
                };
                for adapter in &contract.adapters {
                    // The macro gives each check its adapter's attributes.
                    let Some(attrs) = attributes_in(&adapter.attrs, build) else {
                        continue;
                    };
                    for reason in ignore_reasons(&attrs) {
                        for check in &contract.checks {
                            let mut path = names(within);
                            path.push(adapter.name.to_string());
                            path.push(check.to_string());
                            record(read, path, reason.clone(), &enclosing, &attrs.when);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    true
}

/// The names of the modules `within`.
fn names(within: &[Inline]) -> Vec<String> {
    within.iter().map(|inline| inline.name.clone()).collect()
}

fn combined(first: &[Predicate], second: &[Predicate]) -> Vec<Predicate> {
    first.iter().chain(second).cloned().collect()
}

fn record(
    read: &mut Read,
    path: Vec<String>,
    reason: Guarded<Option<String>>,
    enclosing: &[Predicate],
    item: &[Predicate],
) {
    // Selection also reads plain ignores in cfg-disabled source. For a
    // conditional reason, track its route so it isn't paired with a module
    // that can only include the test in a different configuration.
    let when = if reason.when.is_empty() {
        Vec::new()
    } else {
        combined(&combined(enclosing, item), &reason.when)
    };
    read.tests.push(Guarded {
        value: Ignored {
            path,
            reason: reason.value,
        },
        when,
    });
}

fn ignore_reasons(attrs: &Attributes) -> Vec<Guarded<Option<String>>> {
    first_given(attrs, |attr| match attr {
        Given::Ignore(reason) => Some(reason.clone()),
        Given::Path(_) => None,
    })
    .0
}

/// Rustc uses the first attribute it receives for both `ignore` and
/// `path`. In any build, a candidate applies only if earlier ones don't.
fn first_given<T>(
    attrs: &Attributes,
    value_of: impl Fn(&Given) -> Option<T>,
) -> (Vec<Guarded<T>>, Option<Vec<Predicate>>) {
    let mut values = Vec::new();
    let mut none_active = Vec::new();
    for attr in &attrs.given {
        if let Some(value) = value_of(&attr.value) {
            values.push(Guarded {
                value,
                when: combined(&none_active, &attr.when),
            });
            if attr.when.is_empty() {
                return (values, None);
            }
            none_active.push(Predicate::Not(Box::new(Predicate::All(attr.when.clone()))));
        }
    }
    (values, Some(none_active))
}

/// The string that `attr` gives, as `#[ignore = "…"]` does.
fn string_of(attr: &syn::Meta) -> Option<String> {
    match attr {
        syn::Meta::NameValue(syn::MetaNameValue {
            value:
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(value),
                    ..
                }),
            ..
        }) => Some(value.value()),
        _ => None,
    }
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

/// An ignored test, where a file declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declared {
    /// The file, relative to the workspace root.
    pub file: PathBuf,
    /// Its path in its test binary, as `cargo test -- --list` names it: the
    /// module that its file is, then those around it in the file, then its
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

/// What [`declared`] reads of a test binary.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Declarations {
    /// Its ignored tests.
    pub tests: Vec<Declared>,
    /// The files whose syntax cannot be read, which may declare more.
    pub unread: Vec<PathBuf>,
    /// The files it is built from: the one its modules start from, and each
    /// that one of their `mod`s brings in.
    pub files: Vec<PathBuf>,
}

/// The ignored tests of one test binary in `build`, as its files declare
/// them, and the files they are in. `root` is the file its modules start
/// from, such as `src/lib.rs` or `tests/contract.rs`, relative to the
/// workspace root. Each `mod` it declares is read from the file that rustc
/// reads it from, the one its `#[path]` names included, and so on down, so
/// each test has the path that its module's declaration gives it, wherever
/// its file is. In a build, what a `cfg` leaves out is not read, and a
/// `cfg_attr` gives what it gives there. `read` gives a file's contents:
/// `None` when there is no such file.
pub fn declared(
    root: &Path,
    build: Build<'_>,
    read: impl Fn(&Path) -> Option<String>,
) -> Declarations {
    let mut walk = Walk {
        read: &read,
        build,
        found: Declarations::default(),
        open: Vec::new(),
    };
    // A crate's root file is a `mod.rs`: its modules are beside it.
    walk.file(root, Vec::new(), parent(root), &[]);
    walk.found
}

/// A test binary's modules, as [`declared`] reads them.
struct Walk<'a> {
    read: &'a dyn Fn(&Path) -> Option<String>,
    build: Build<'a>,
    found: Declarations,
    /// The files being read, outermost first. One that a `#[path]` makes a
    /// module of itself, which rustc refuses unless a `cfg` leaves the
    /// module out, is not read again.
    open: Vec<PathBuf>,
}

impl Walk<'_> {
    /// Reads `file`, the module `modules`, whose own modules, `mod x;`, are
    /// `x.rs` or `x/mod.rs` in `dir`.
    fn file(&mut self, file: &Path, modules: Vec<String>, dir: PathBuf, when: &[Predicate]) {
        if self.open.iter().any(|open| open == file) {
            return;
        }
        let Some(contents) = (self.read)(file) else {
            return;
        };
        if !self.found.files.iter().any(|found| found == file) {
            self.found.files.push(file.to_path_buf());
        }
        let Some(read) = read(&contents, self.build) else {
            self.found.unread.push(file.to_path_buf());
            return;
        };
        let when = combined(when, &read.when);
        self.found
            .tests
            .extend(read.tests.into_iter().filter_map(|test| {
                (test.when.is_empty() || compatible(&combined(&when, &test.when))).then(|| {
                    Declared {
                        file: file.to_path_buf(),
                        path: modules.iter().cloned().chain(test.value.path).collect(),
                        reason: test.value.reason,
                    }
                })
            }));
        self.open.push(file.to_path_buf());
        for module in read.modules {
            let mut path = modules.clone();
            path.extend(names(&module.within));
            path.push(module.name.clone());
            // Inside inline modules, a module's file is in their
            // directories, and so is a file that `#[path]` names. In any
            // build, each of them may be in several.
            let mut inners = vec![(dir.clone(), combined(&when, &module.when))];
            for inline in &module.within {
                inners = inners
                    .iter()
                    .flat_map(|(inner, when)| {
                        inline.directories.iter().map(move |directory| {
                            (
                                inner.join(&directory.value),
                                combined(when, &directory.when),
                            )
                        })
                    })
                    .collect();
            }
            for (inner, when) in inners {
                for named in &module.paths {
                    // Outside them, a file that `#[path]` names is beside
                    // this one. rustc reads it as a `mod.rs`: its modules
                    // are beside it.
                    let base = if module.within.is_empty() {
                        parent(file)
                    } else {
                        inner.clone()
                    };
                    let found = tidy(&base.join(&named.value));
                    let dir = parent(&found);
                    self.file(&found, path.clone(), dir, &combined(&when, &named.when));
                }
                if let Some(conventional) = &module.conventional {
                    let flat = tidy(&inner.join(format!("{}.rs", module.name)));
                    let nested = tidy(&inner.join(&module.name));
                    let found = if (self.read)(&flat).is_some() {
                        flat
                    } else {
                        nested.join("mod.rs")
                    };
                    self.file(&found, path.clone(), nested, &combined(&when, conventional));
                }
            }
        }
        self.open.pop();
    }
}

/// The directory that holds `path`.
fn parent(path: &Path) -> PathBuf {
    path.parent().unwrap_or(Path::new("")).to_path_buf()
}

/// `path` without `.`, nor a `..` that a directory before it cancels.
fn tidy(path: &Path) -> PathBuf {
    let mut tidy = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(tidy.components().next_back(), Some(Component::Normal(_))) =>
            {
                tidy.pop();
            }
            other => tidy.push(other),
        }
    }
    tidy
}

/// The files that the workspace's test binaries start from, relative to
/// `root`, as `cargo metadata` lists its packages' targets: each library,
/// binary, test, benchmark and example, and no build script.
pub fn test_roots(root: &Path) -> Result<Vec<PathBuf>, String> {
    Ok(package_test_roots(root)?
        .into_iter()
        .map(|(_, path)| path)
        .collect())
}

fn package_test_roots(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let metadata = crate::metadata::cargo_metadata(root)?;
    let workspace_root = &metadata.workspace_root;
    Ok(metadata
        .packages
        .iter()
        .flat_map(|package| {
            package
                .targets
                .iter()
                .filter(|target| !target.kind.iter().any(|kind| kind == "custom-build"))
                .map(move |target| {
                    let path = target
                        .src_path
                        .strip_prefix(workspace_root)
                        .unwrap_or(&target.src_path);
                    (package.name.clone(), path.to_path_buf())
                })
        })
        .collect())
}

/// For each file of a test binary, the packages that declare the file and
/// the integrations their binaries build from it.
pub type BuiltFrom = BTreeMap<PathBuf, BTreeMap<String, BTreeSet<&'static str>>>;

/// The integrations whose tests are built from each file of the workspace's
/// test binaries, by declaring package, in any build.
pub fn built_from(root: &Path) -> Result<BuiltFrom, String> {
    Ok(built_from_roots(&package_test_roots(root)?, |path| {
        fs::read_to_string(root.join(path)).ok()
    }))
}

/// What [`built_from`] gives for the test binaries whose modules start from
/// `roots`, with `read` giving a file's contents.
fn built_from_roots(
    roots: &[(String, PathBuf)],
    read: impl Fn(&Path) -> Option<String>,
) -> BuiltFrom {
    let mut built = BuiltFrom::new();
    for (package, root) in roots {
        let declarations = declared(root, Build::Any, &read);
        let mut held: BTreeSet<&'static str> = declarations
            .tests
            .iter()
            .filter_map(|test| test.reason.as_deref())
            .filter_map(by_reason)
            .map(|integration| integration.name)
            .collect();
        // A file whose syntax cannot be read holds each integration whose
        // reason its text holds.
        for file in &declarations.unread {
            if let Some(contents) = read(file) {
                held.extend(held_in(&contents));
            }
        }
        for file in declarations.files {
            built
                .entry(file)
                .or_default()
                .entry(package.clone())
                .or_default()
                .extend(held.iter().copied());
        }
    }
    built
}

/// A test binary that `cargo test` builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestBinary {
    /// The file its modules start from, as cargo names it.
    pub root: PathBuf,
    /// The binary.
    pub executable: PathBuf,
    /// Its package's directory, where cargo runs it.
    pub dir: PathBuf,
    /// What its build sets beyond what the target does: `test`, its
    /// profile's `debug_assertions`, its package's features, and what its
    /// package's build script sets.
    pub configuration: Configuration,
}

/// The test binaries that `messages`, what `cargo test --no-run
/// --message-format=json` prints, say were built: one for each library,
/// binary and test that the options select. Doc tests have none.
pub fn test_binaries(messages: &str) -> Result<Vec<TestBinary>, String> {
    #[derive(Deserialize)]
    struct Message {
        reason: String,
        package_id: Option<String>,
        manifest_path: Option<PathBuf>,
        target: Option<Target>,
        profile: Option<Profile>,
        #[serde(default)]
        features: Vec<String>,
        executable: Option<PathBuf>,
        /// What a build script sets, as it prints it: `has_queues`,
        /// `queue="rabbitmq"`.
        #[serde(default)]
        cfgs: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Target {
        src_path: PathBuf,
    }
    #[derive(Deserialize)]
    struct Profile {
        test: bool,
        #[serde(default)]
        debug_assertions: bool,
    }
    let mut read = Vec::new();
    for line in messages.lines().filter(|line| line.starts_with('{')) {
        let message: Message = serde_json::from_str(line)
            .map_err(|err| format!("could not read cargo's message `{line}`: {err}"))?;
        read.push(message);
    }
    // What each package's build script sets holds in each of its targets.
    let set: BTreeMap<&str, &[String]> = read
        .iter()
        .filter(|message| message.reason == "build-script-executed")
        .filter_map(|message| Some((message.package_id.as_deref()?, message.cfgs.as_slice())))
        .collect();
    let mut binaries = Vec::new();
    for message in &read {
        if message.reason != "compiler-artifact" {
            continue;
        }
        let (Some(target), Some(profile), Some(executable)) =
            (&message.target, &message.profile, &message.executable)
        else {
            continue;
        };
        if !profile.test {
            continue;
        }
        let mut configuration = Configuration::from_lines(
            message
                .package_id
                .as_deref()
                .and_then(|package| set.get(package))
                .into_iter()
                .flat_map(|options| options.iter().map(String::as_str)),
        );
        configuration.set("test", None);
        if profile.debug_assertions {
            configuration.set("debug_assertions", None);
        }
        for feature in &message.features {
            configuration.set("feature", Some(feature));
        }
        binaries.push(TestBinary {
            root: target.src_path.clone(),
            executable: executable.clone(),
            dir: message
                .manifest_path
                .as_deref()
                .map(parent)
                .unwrap_or_default(),
            configuration,
        });
    }
    Ok(binaries)
}

/// The options that rustc sets for the target that `options`, as `cargo
/// test` takes them, build for, with those that cargo's configuration and
/// `RUSTFLAGS` add, such as `--cfg tokio_unstable`, as `--print=cfg` prints
/// them. cargo gives them, run where the tests were built so that it reads
/// the same configuration, for a package of no code made for the purpose.
/// `debug_assertions` is left to each test binary's profile.
fn target_configuration(
    cargo: &OsStr,
    root: &Path,
    options: &[&str],
) -> Result<Configuration, String> {
    static PROBES: AtomicUsize = AtomicUsize::new(0);
    // A directory of its own, which no other check shares.
    let probe = loop {
        let path = std::env::temp_dir().join(format!(
            "xtask-cfg-{}-{}",
            std::process::id(),
            PROBES.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => break path,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("could not make {}: {err}", path.display())),
        }
    };
    let output = print_cfg(cargo, root, &probe, options);
    // What is left of it in the temporary directory does no harm.
    let _ = fs::remove_dir_all(&probe);
    let output =
        output.map_err(|err| format!("could not ask cargo for the target's options: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "`cargo rustc -- --print=cfg` failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let mut configuration =
        Configuration::from_lines(String::from_utf8_lossy(&output.stdout).lines());
    configuration.unset("debug_assertions");
    Ok(configuration)
}

/// Runs `cargo rustc -- --print=cfg` from `root` for a package of no code
/// in `probe`, with those of `options` that choose the target or set
/// cargo's configuration.
fn print_cfg(
    cargo: &OsStr,
    root: &Path,
    probe: &Path,
    options: &[&str],
) -> std::io::Result<std::process::Output> {
    fs::write(
        probe.join("Cargo.toml"),
        "[package]\nname = \"xtask-cfg-probe\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n\
         [lib]\npath = \"probe.rs\"\n\n[workspace]\n",
    )?;
    fs::write(probe.join("probe.rs"), "")?;
    let mut command = Command::new(cargo);
    command
        .current_dir(root)
        .args(["rustc", "--quiet", "--offline", "--manifest-path"])
        .arg(probe.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(probe.join("target"));
    let mut options = options.iter().copied().take_while(|option| *option != "--");
    while let Some(option) = options.next() {
        if matches!(option, "--target" | "--config") {
            command.arg(option).args(options.next());
        } else if option.starts_with("--target=") || option.starts_with("--config=") {
            command.arg(option);
        }
    }
    command.args(["--", "--print=cfg"]).output()
}

/// What [`check`] finds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// How many test binaries it checks.
    pub binaries: usize,
    /// How many ignored tests they list.
    pub listed: usize,
    /// What is wrong with those tests' names, reasons and declarations, each
    /// once.
    pub problems: Vec<String>,
}

/// Builds the tests that `options` select, as `cargo test` takes them, so
/// that `-p <name>@<version>` selects what it does there, and checks the
/// ignored tests of each test binary: their names ([`misnamed`]), their
/// reasons ([`mispaired`]), and that xtask reads each from the binary's own
/// files, as rustc compiles them for it ([`undeclared`]): in the options
/// that cargo gives the target, its configuration's included, and those
/// that the binary's build sets.
pub fn check(root: &Path, options: &[&str]) -> Result<Checked, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into());
    // Its messages name each test binary, and the file its modules start
    // from. rustc's own are written as a build writes them.
    let output = Command::new(&cargo)
        .args([
            "test",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ])
        .args(options)
        .current_dir(root)
        .output()
        .map_err(|err| format!("could not run cargo test: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "`cargo test --no-run {}` failed:\n{}",
            options.join(" "),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let binaries = test_binaries(&String::from_utf8_lossy(&output.stdout))?;
    let target = target_configuration(&cargo, root, options)?;
    // cargo names files from the directory's own path, which a link to it,
    // such as macOS's /var, is not.
    let real = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut listed = 0;
    let mut problems = Vec::new();
    for binary in &binaries {
        // Where `cargo test` runs it.
        let dir = if binary.dir.as_os_str().is_empty() {
            root
        } else {
            &binary.dir
        };
        let output = Command::new(&binary.executable)
            .args(["--list", "--ignored"])
            .current_dir(dir)
            .output()
            .map_err(|err| format!("could not run {}: {err}", binary.executable.display()))?;
        if !output.status.success() {
            return Err(format!(
                "`{} --list --ignored` failed:\n{}",
                binary.executable.display(),
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        let list = String::from_utf8_lossy(&output.stdout);
        listed += listed_tests(&list).count();
        let file = binary
            .root
            .strip_prefix(root)
            .or_else(|_| binary.root.strip_prefix(&real))
            .unwrap_or(&binary.root);
        // What rustc compiles for this binary, and nothing that a `cfg`
        // leaves out, which may name a test that a macro makes.
        let configuration = target.and(&binary.configuration);
        let declarations = declared(file, Build::Of(&configuration), |path| {
            fs::read_to_string(root.join(path)).ok()
        });
        problems.extend(
            misnamed(&list)
                .into_iter()
                .map(|problem| format!("{}: {problem}", affected::printable(file))),
        );
        problems.extend(mispaired(&declarations.tests));
        problems.extend(undeclared(
            &list,
            file,
            &declarations.tests,
            &declarations.unread,
        ));
    }
    // A file that several binaries hold, such as a module of helpers, is
    // read for each of them.
    let mut seen = BTreeSet::new();
    problems.retain(|problem| seen.insert(problem.clone()));
    Ok(Checked {
        binaries: binaries.len(),
        listed,
        problems,
    })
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

/// The tests in `list`, what one test binary lists for `--list --ignored`,
/// that `tests`, what [`declared`] reads from `root`, the file its modules
/// start from, do not declare, doc tests left out: a test ignored in a way
/// that xtask does not read, such as through a macro of its own, whose
/// reason no change finds. `unread` are the files whose syntax could not be
/// read, which may declare them.
pub fn undeclared(list: &str, root: &Path, tests: &[Declared], unread: &[PathBuf]) -> Vec<String> {
    let mut declared: BTreeMap<String, usize> = BTreeMap::new();
    for test in tests {
        *declared.entry(test.name()).or_default() += 1;
    }
    let mut problems = Vec::new();
    for listed in listed_tests(list) {
        match declared.get_mut(listed) {
            Some(count) if *count > 0 => *count -= 1,
            _ => problems.push(format!(
                "`{listed}` is ignored, but xtask finds no `#[ignore]` for it in the modules \
                 of {}, that file and those its `mod`s declare, so a change to its file would \
                 not call for its integration. Ignore it with an attribute on its function, or \
                 through `kernel::contract_tests!`, which xtask reads{}",
                affected::printable(root),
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
/// tests each package holds, `built` those whose tests each file of a test
/// binary is built into ([`built_from`]), and `contents` what a changed Rust
/// file holds now: `None` when it is gone.
pub fn select(
    packages: &[Package],
    changed: &[PathBuf],
    held: &BTreeMap<String, BTreeSet<&'static str>>,
    built: &BuiltFrom,
    contents: impl Fn(&Path) -> Option<String>,
) -> Selection {
    // Files pulled in via `#[path]` can declare tests outside their package.
    // Include those in the inventory used to group runs without extra filters.
    let mut held = held.clone();
    for (package, integrations) in built.values().flatten() {
        if !integrations.is_empty() {
            held.entry(package.clone())
                .or_default()
                .extend(integrations);
        }
    }
    let held_in_package = |name: &str| held.get(name).cloned().unwrap_or_default();
    // The integrations whose tests the change calls for, in each package.
    let mut called_in: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    let follows_code =
        |name: &&str| named(name).is_some_and(|integration| integration.follows_code);
    for path in changed {
        let owner = affected::owner(packages, path);
        if owner == Owner::Everything {
            return Selection::everywhere();
        }
        let listed = listing(path);
        if listed.is_empty() && calls_for_every_integration(path) {
            return Selection::everywhere();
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
        let called = if listed.is_empty() {
            let direct = (path.extension().is_some_and(|extension| extension == "rs"))
                .then(|| contents(path))
                .flatten()
                .map(|contents| held_in(&contents))
                .unwrap_or_default();
            // A file can be compiled into another package via `#[path]`,
            // even if Cargo's dependency graph cannot reach that package.
            for (package, integrations) in built.get(path).into_iter().flatten() {
                let here: BTreeSet<_> = match owner {
                    Owner::Tests(_) if direct.is_empty() => integrations.clone(),
                    Owner::Code(_) => integrations
                        .iter()
                        .copied()
                        .filter(|name| *name == "binary" || follows_code(name))
                        .collect(),
                    _ => integrations.intersection(&direct).copied().collect(),
                };
                if !here.is_empty() {
                    called_in.entry(package.clone()).or_default().extend(here);
                }
            }

            // Retain the package fallback for test helpers and deleted test
            // files; code also reaches packages through Cargo dependencies.
            let mut called = direct;
            if matches!(owner, Owner::Code(_))
                || (called.is_empty() && matches!(owner, Owner::Tests(_)))
            {
                called.extend(
                    reached
                        .iter()
                        .flat_map(|name| held_in_package(name))
                        .filter(follows_code),
                );
            }
            called
        } else {
            listed
        };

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
        runs: runs(&called_in, &held),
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

    /// The integrations whose tests some files of [`workspace`]'s test
    /// binaries are built into, as [`built_from`] gives them.
    fn built() -> BuiltFrom {
        [
            (
                "modules/jobs/infrastructure/tests/support.rs",
                &["postgres"][..],
            ),
            ("server/tests/commands.rs", &["binary"]),
            ("server/tests/common/mod.rs", &["binary"]),
            ("server/tests/api/main.rs", &[]),
            ("server/tests/api/orders.rs", &[]),
        ]
        .into_iter()
        .map(|(path, built)| {
            let package = if path.starts_with("server/") {
                "server"
            } else {
                "jobs-infrastructure"
            };
            (
                PathBuf::from(path),
                BTreeMap::from([(package.to_owned(), built.iter().copied().collect())]),
            )
        })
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
        select(&workspace(), &paths, &held(), &built(), |path| {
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
            &built(),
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
        let holding = format!(
            "pub fn claim() {{}}\n\n#[cfg(test)]\nmod tests {{\n    mod postgres {{\n        \
             #[test]\n        {}\n        fn claims() {{}}\n    }}\n}}\n",
            ignored("needs DATABASE_URL")
        );
        assert_eq!(
            names(&select_with(&[(
                "modules/jobs/infrastructure/src/lib.rs",
                Some(&holding)
            )])),
            ["postgres", "rabbitmq", "sqs"],
            "code that holds a test is still built into the others"
        );
        assert!(
            changing(&["modules/jobs/application/src/run.rs"])
                .names
                .is_empty(),
            "no integration test is built from a use case"
        );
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
    fn shared_files_call_for_tests_in_their_declaring_packages() {
        let helper = PathBuf::from("modules/users/infrastructure/tests/helper.rs");
        let code = PathBuf::from("modules/users/infrastructure/src/helper.rs");
        let roots = [
            (
                "jobs-infrastructure",
                "modules/jobs/infrastructure/tests/queue.rs",
                "rabbitmq",
                "needs RabbitMQ",
            ),
            (
                "server",
                "server/tests/commands.rs",
                "binary",
                "starts the binary",
            ),
        ];
        let mut files = BTreeMap::from([
            (helper.clone(), String::new()),
            (code.clone(), String::new()),
        ]);
        let targets: Vec<_> = roots
            .into_iter()
            .map(|(package, path, module, reason)| {
                let prefix = if package == "server" {
                    "../../modules"
                } else {
                    "../../.."
                };
                files.insert(
                    PathBuf::from(path),
                    format!(
                        "#[path = \"{prefix}/users/infrastructure/tests/helper.rs\"] mod helper;
\
                 #[path = \"{prefix}/users/infrastructure/src/helper.rs\"] mod code;
\
                 mod {module} {{ #[test] {} fn runs() {{}} }}",
                        ignored(reason)
                    ),
                );
                (package.to_owned(), PathBuf::from(path))
            })
            .collect();
        let built = built_from_roots(&targets, |path| files.get(path).cloned());
        for path in [helper, code] {
            let selection = select(&workspace(), &[path], &held(), &built, |_| {
                Some(String::new())
            });
            assert_eq!(names(&selection), ["binary", "postgres", "rabbitmq"]);
            for (package, integration) in [
                ("jobs-infrastructure", "rabbitmq"),
                ("server", "binary"),
                ("users-infrastructure", "postgres"),
            ] {
                let actual: BTreeSet<_> = selection
                    .runs
                    .iter()
                    .filter(|run| run.packages.contains(package))
                    .flat_map(|run| run.names.iter().copied())
                    .collect();
                assert_eq!(actual, BTreeSet::from([integration]), "{package}");
            }
        }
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
        let helper = changing(&["server/tests/common/mod.rs"]);
        assert_eq!(
            names(&helper),
            ["binary"],
            "a helper of the binary's tests runs them, wherever it is"
        );
        assert_eq!(packages(&helper), ["server"]);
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

    #[test]
    fn commands_start_the_services_then_run_the_tests() {
        assert_eq!(
            changing(&["modules/jobs/infrastructure/src/rabbitmq.rs"])
                .commands()
                .as_deref(),
            Some(
                "docker compose up -d --wait rabbitmq &&\n  \
                 cargo test -p jobs-infrastructure -- --ignored rabbitmq::"
            )
        );
        assert_eq!(
            Selection::everywhere().commands().as_deref(),
            Some(
                "docker compose up -d --wait elasticmq postgres rabbitmq s3mock valkey &&\n  \
                 DATABASE_URL=postgres://bento:bento@localhost:5432/bento \
                 cargo test --workspace -- --ignored"
            ),
            "Postgres's tests need the database's address"
        );
        assert_eq!(
            changing(&[
                "modules/jobs/infrastructure/src/rabbitmq.rs",
                "modules/users/infrastructure/migrations/20261201000000_a.sql",
            ])
            .commands()
            .as_deref(),
            Some(
                "docker compose up -d --wait postgres rabbitmq && (\n  \
                 failed=0\n  \
                 DATABASE_URL=postgres://bento:bento@localhost:5432/bento \
                 cargo test -p users-infrastructure -- --ignored postgres:: || failed=1\n  \
                 cargo test -p jobs-infrastructure -- --ignored rabbitmq:: || failed=1\n  \
                 exit \"$failed\"\n)"
            ),
            "a run of its own for each package that calls for other integrations, each made \
             whatever the one before it gave"
        );
        assert_eq!(Selection::default().commands(), None);
    }

    /// The commands, as `sh` runs them, with stand-ins for docker and cargo:
    /// what they end with, and what the runs print.
    #[cfg(unix)]
    #[test]
    fn the_commands_need_their_services_and_fail_if_any_run_fails() {
        let run = |selection: &Selection, docker: i32, postgres: i32| {
            let services = selection
                .services()
                .into_iter()
                .collect::<Vec<_>>()
                .join(" ");
            let commands = selection.commands().expect("tests to run");
            let script = format!(
                r#"
docker() {{ [ "$*" = "compose up -d --wait {services}" ] || return 8; return {docker}; }}
cargo() {{
    case "$*" in
        "test -p users-infrastructure -- --ignored postgres::")
            [ "$DATABASE_URL" = "postgres://bento:bento@localhost:5432/bento" ] || return 9
            echo postgres
            return {postgres}
            ;;
        "test -p jobs-infrastructure -- --ignored rabbitmq::") echo rabbitmq ;;
        *) return 10 ;;
    esac
}}
{commands}
"#
            );
            let output = Command::new("sh")
                .args(["-c", &script])
                .output()
                .expect("could not run sh");
            (
                output.status.code(),
                String::from_utf8_lossy(&output.stdout).into_owned(),
            )
        };
        let printed = |lines: &str| lines.to_owned();
        let migration = "modules/users/infrastructure/migrations/20261201000000_a.sql";
        let one = changing(&[migration]);
        assert_eq!(
            run(&one, 7, 0),
            (Some(7), printed("")),
            "no run without its services"
        );
        assert_eq!(run(&one, 0, 101), (Some(101), printed("postgres\n")));
        assert_eq!(run(&one, 0, 0), (Some(0), printed("postgres\n")));

        let two = changing(&["modules/jobs/infrastructure/src/rabbitmq.rs", migration]);
        assert_eq!(run(&two, 7, 0), (Some(7), printed("")));
        assert_eq!(
            run(&two, 0, 101),
            (Some(1), printed("postgres\nrabbitmq\n")),
            "every run, and the failure of any"
        );
        assert_eq!(run(&two, 0, 0), (Some(0), printed("postgres\nrabbitmq\n")));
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
    fn a_module_is_named_where_it_is_declared() {
        let test = |module: &str, name: &str, reason: &str| {
            format!(
                "mod {module} {{\n    #[test]\n    {}\n    fn {name}() {{}}\n}}\n",
                ignored(reason)
            )
        };
        let files: BTreeMap<PathBuf, String> = [
            (
                "tests/queue.rs",
                "#[path = \"support/queue_checks.rs\"]\nmod checks;\nmod helpers;\n\
                 mod inline {\n    mod nested;\n    #[path = \"elsewhere.rs\"]\n    mod moved;\n}\n\
                 #[cfg(windows)]\nmod missing;\nmod broken;\n\
                 #[cfg(any())]\n#[path = \"queue.rs\"]\nmod again;\n"
                    .to_owned(),
            ),
            (
                "tests/support/queue_checks.rs",
                format!(
                    "{}mod sibling;\n",
                    test("postgres", "claims", "needs DATABASE_URL")
                ),
            ),
            (
                "tests/support/sibling.rs",
                test("redis", "counts", "needs Valkey or Redis"),
            ),
            (
                "tests/helpers/mod.rs",
                format!("{}mod deeper;\n", test("sqs", "sends", "needs ElasticMQ")),
            ),
            (
                "tests/helpers/deeper.rs",
                test("s3", "stores", "needs S3Mock"),
            ),
            (
                "tests/inline/nested.rs",
                test("rabbitmq", "claims", "needs RabbitMQ"),
            ),
            (
                "tests/inline/elsewhere.rs",
                test("postgres", "moved", "needs DATABASE_URL"),
            ),
            ("tests/broken.rs", "fn half_written(".to_owned()),
            ("src/lib.rs", "mod queue;\n".to_owned()),
            (
                "src/queue.rs",
                "mod inner {\n    mod deep;\n}\n#[path = \"x.rs\"]\nmod top;\n".to_owned(),
            ),
            (
                "src/queue/inner/deep.rs",
                test("postgres", "deep", "needs DATABASE_URL"),
            ),
            ("src/x.rs", test("redis", "top", "needs Valkey or Redis")),
        ]
        .into_iter()
        .map(|(path, contents)| (PathBuf::from(path), contents))
        .collect();
        let read = |path: &Path| files.get(path).cloned();
        let found = |root: &str| {
            let found = declared(Path::new(root), Build::Any, read);
            let tests: Vec<(String, String)> = found
                .tests
                .iter()
                .map(|test| (test.name(), test.file.display().to_string()))
                .collect();
            (tests, found.unread)
        };
        let pair = |name: &str, file: &str| (name.to_owned(), file.to_owned());

        let (tests, unread) = found("tests/queue.rs");
        assert_eq!(
            tests,
            [
                pair("checks::postgres::claims", "tests/support/queue_checks.rs"),
                pair("checks::sibling::redis::counts", "tests/support/sibling.rs"),
                pair("helpers::sqs::sends", "tests/helpers/mod.rs"),
                pair("helpers::deeper::s3::stores", "tests/helpers/deeper.rs"),
                pair("inline::nested::rabbitmq::claims", "tests/inline/nested.rs"),
                pair(
                    "inline::moved::postgres::moved",
                    "tests/inline/elsewhere.rs"
                ),
            ],
            "each module is named by its declaration, and its file is where rustc finds it"
        );
        assert_eq!(unread, [PathBuf::from("tests/broken.rs")]);

        let (tests, unread) = found("src/lib.rs");
        assert_eq!(
            tests,
            [
                pair(
                    "queue::inner::deep::postgres::deep",
                    "src/queue/inner/deep.rs"
                ),
                pair("queue::top::redis::top", "src/x.rs"),
            ],
            "the modules of a file that is not a `mod.rs` are in its own directory, but for \
             a `#[path]` outside an inline module"
        );
        assert!(unread.is_empty());
    }

    #[test]
    fn a_cfg_holds_as_rustc_reads_it() {
        let configuration = Configuration::from_lines([
            "unix",
            "test",
            "target_os=\"linux\"",
            "feature=\"testing\"",
            "",
        ]);
        let given = |attributes: &str, build: Build<'_>| {
            let function: syn::ItemFn = syn::parse_str(&format!("{attributes}\nfn f() {{}}"))
                .expect("the attributes are a function's");
            attributes_in(&function.attrs, build).map(|attrs| {
                attrs
                    .given
                    .into_iter()
                    .map(|attr| attr.value)
                    .collect::<Vec<_>>()
            })
        };
        for attributes in [
            "#[cfg(unix)]",
            "#[cfg(target_os = \"linux\")]",
            "#[cfg(any(windows, feature = \"testing\"))]",
            "#[cfg(all(test, not(windows)))]",
            "#[cfg(all())]",
            "#[cfg(true)]",
            "#[cfg(not(any()))]",
            "#[cfg(unix)]\n#[cfg(test)]",
            "#[cfg_attr(windows, cfg(windows))]",
        ] {
            assert!(
                given(attributes, Build::Of(&configuration)).is_some(),
                "{attributes}"
            );
        }
        for attributes in [
            "#[cfg(windows)]",
            "#[cfg(target_os = \"macos\")]",
            "#[cfg(feature = \"other\")]",
            "#[cfg(any())]",
            "#[cfg(false)]",
            "#[cfg(not(unix))]",
            "#[cfg(unix)]\n#[cfg(windows)]",
            "#[cfg_attr(unix, cfg(windows))]",
            "#[cfg_attr(test, cfg_attr(unix, cfg(any())))]",
        ] {
            assert!(
                given(attributes, Build::Of(&configuration)).is_none(),
                "{attributes}"
            );
            assert!(
                given(attributes, Build::Any).is_some(),
                "any build reads {attributes}"
            );
        }
        assert_eq!(
            given(
                "#[cfg_attr(unix, ignore = \"needs DATABASE_URL\")]\n\
                 #[cfg_attr(windows, path = \"windows.rs\")]\n#[path = \"unix.rs\"]",
                Build::Of(&configuration)
            ),
            Some(vec![
                Given::Ignore(Some("needs DATABASE_URL".to_owned())),
                Given::Path("unix.rs".to_owned()),
            ]),
            "a `cfg_attr` gives its attributes where it holds"
        );
    }

    #[test]
    fn a_build_reads_what_its_configuration_compiles() {
        let test = |module: &str, name: &str, reason: &str| {
            format!(
                "mod {module} {{\n    #[test]\n    {}\n    fn {name}() {{}}\n}}\n",
                ignored(reason)
            )
        };
        let files: BTreeMap<PathBuf, String> = [
            (
                "tests/configured.rs",
                format!(
                    "#![cfg(unix)]\n#[cfg(any())]\nmod cases {{\n{}}}\n#[cfg(not(any()))]\n\
                     mod cases {{\n{}}}\n#[cfg_attr(feature = \"split\", path = \
                     \"support/split.rs\")]\nmod checks;\n#[cfg(windows)]\nmod windows_only;\n\
                     kernel::contract_tests! {{\n    checks: [claims];\n    #[tokio::test]\n    \
                     #[cfg_attr(feature = \"split\", ignore = \"needs RabbitMQ\")]\n    \
                     rabbitmq() => queue();\n    #[tokio::test]\n    #[cfg(windows)]\n    {}\n    \
                     sqs() => queue();\n}}\n",
                    test("postgres", "claims", "needs DATABASE_URL"),
                    test("postgres", "stores", "needs DATABASE_URL"),
                    ignored("needs ElasticMQ"),
                ),
            ),
            (
                "tests/support/split.rs",
                test("redis", "counts", "needs Valkey or Redis"),
            ),
            ("tests/checks.rs", test("s3", "stores", "needs S3Mock")),
            (
                "tests/windows_only.rs",
                test("postgres", "windows", "needs DATABASE_URL"),
            ),
        ]
        .into_iter()
        .map(|(path, contents)| (PathBuf::from(path), contents))
        .collect();
        let root = Path::new("tests/configured.rs");
        let read = |path: &Path| files.get(path).cloned();
        let names = |build: Build<'_>| -> Vec<String> {
            declared(root, build, read)
                .tests
                .iter()
                .map(Declared::name)
                .collect()
        };
        let unix = Configuration::from_lines(["unix", "test"]);
        let split = Configuration::from_lines(["unix", "test", "feature=\"split\""]);
        let windows = Configuration::from_lines(["windows", "test"]);

        assert_eq!(
            names(Build::Of(&split)),
            [
                "cases::postgres::stores",
                "rabbitmq::claims",
                "checks::redis::counts"
            ],
            "a build reads what its options keep, and the file a `cfg_attr` names"
        );
        assert_eq!(
            names(Build::Of(&unix)),
            ["cases::postgres::stores", "checks::s3::stores"]
        );
        assert_eq!(
            declared(root, Build::Of(&unix), read).files,
            [
                PathBuf::from("tests/configured.rs"),
                PathBuf::from("tests/checks.rs")
            ]
        );
        assert!(
            names(Build::Of(&windows)).is_empty(),
            "a file that its own `cfg` leaves out holds nothing"
        );
        assert_eq!(
            names(Build::Any),
            [
                "cases::postgres::claims",
                "cases::postgres::stores",
                "rabbitmq::claims",
                "sqs::claims",
                "checks::redis::counts",
                "checks::s3::stores",
                "windows_only::postgres::windows",
            ],
            "any build reads all of it"
        );
    }

    #[test]
    fn conditional_reasons_stay_with_the_module_that_compiles_them() {
        let root = Path::new("tests/root.rs");
        let source = r#"
            #[cfg(feature = "remote")]
            #[path = "shared.rs"]
            mod redis;

            #[cfg(not(feature = "remote"))]
            #[path = "shared.rs"]
            mod postgres;
        "#;
        let shared = r#"
            #[test]
            #[cfg_attr(feature = "remote", ignore = "needs Valkey or Redis")]
            #[cfg_attr(not(feature = "remote"), ignore = "needs DATABASE_URL")]
            fn stores() {}

            kernel::contract_tests! {
                checks: [claims];
                #[test]
                #[cfg_attr(feature = "remote", ignore = "needs Valkey or Redis")]
                #[cfg_attr(not(feature = "remote"), ignore = "needs DATABASE_URL")]
                queue() => adapter();
            }
        "#;
        let read = |path: &Path| match path.to_str()? {
            "tests/root.rs" => Some(source.to_owned()),
            "tests/shared.rs" => Some(shared.to_owned()),
            _ => None,
        };
        assert_eq!(held_in(shared), BTreeSet::from(["postgres", "redis"]));
        let any = declared(root, Build::Any, read);
        assert_eq!(any.tests.len(), 4);
        assert!(mispaired(&any.tests).is_empty());
        for (options, integration) in [
            (&["feature=\"remote\""][..], "redis"),
            (&[][..], "postgres"),
        ] {
            let config = Configuration::from_lines(options.iter().copied());
            let active = declared(root, Build::Of(&config), read);
            assert_eq!(active.tests.len(), 2);
            assert!(mispaired(&active.tests).is_empty());
            assert!(active.tests.iter().all(|test| test.path[0] == integration));
        }
    }

    #[test]
    fn an_inline_modules_files_are_where_its_build_puts_them() {
        let test = |module: &str, name: &str, reason: &str| {
            format!(
                "mod {module} {{\n    #[test]\n    {}\n    fn {name}() {{}}\n}}\n",
                ignored(reason)
            )
        };
        let files: BTreeMap<PathBuf, String> = [
            (
                "tests/root.rs",
                "#[cfg_attr(feature = \"alt\", path = \"alt\")]\nmod cases {\n    mod checks;\n}\n\
                 #[path = \"fixed\"]\nmod pinned {\n    mod checks;\n}\n"
                    .to_owned(),
            ),
            (
                "tests/alt/checks.rs",
                test("redis", "counts", "needs Valkey or Redis"),
            ),
            (
                "tests/cases/checks.rs",
                test("s3", "stores", "needs S3Mock"),
            ),
            (
                "tests/fixed/checks.rs",
                test("sqs", "sends", "needs ElasticMQ"),
            ),
            (
                "tests/pinned/checks.rs",
                test("postgres", "claims", "needs DATABASE_URL"),
            ),
        ]
        .into_iter()
        .map(|(path, contents)| (PathBuf::from(path), contents))
        .collect();
        let names = |build: Build<'_>| -> Vec<String> {
            declared(Path::new("tests/root.rs"), build, |path: &Path| {
                files.get(path).cloned()
            })
            .tests
            .iter()
            .map(Declared::name)
            .collect()
        };
        let plain = Configuration::from_lines(["test"]);
        let alt = Configuration::from_lines(["test", "feature=\"alt\""]);

        assert_eq!(
            names(Build::Of(&plain)),
            ["cases::checks::s3::stores", "pinned::checks::sqs::sends"],
            "without a `#[path]`, an inline module's modules are in the directory named after it"
        );
        assert_eq!(
            names(Build::Of(&alt)),
            ["cases::checks::redis::counts", "pinned::checks::sqs::sends"],
            "a `#[path]` that a `cfg_attr` gives moves them"
        );
        assert_eq!(
            names(Build::Any),
            [
                "cases::checks::redis::counts",
                "cases::checks::s3::stores",
                "pinned::checks::sqs::sends"
            ],
            "any build reads each directory that an inline module can have, and only the one \
             that its own `#[path]` names"
        );
    }

    #[test]
    fn a_file_is_built_into_the_tests_of_each_binary_that_declares_it() {
        let files: BTreeMap<PathBuf, String> = [
            (
                "tests/commands.rs",
                format!(
                    "mod common;\n#[path = \"support/database.rs\"]\nmod database;\n\
                     #[cfg_attr(feature = \"alt\", path = \"alt\")]\nmod cases {{\n    \
                     mod shared;\n}}\n\
                     mod binary {{\n    #[test]\n    {}\n    fn starts() {{}}\n}}\n",
                    ignored("starts the binary, which needs DATABASE_URL")
                ),
            ),
            ("tests/common/mod.rs", "pub fn helper() {}\n".to_owned()),
            ("tests/alt/shared.rs", "pub fn helper() {}\n".to_owned()),
            ("tests/cases/shared.rs", "pub fn helper() {}\n".to_owned()),
            ("tests/support/database.rs", "pub fn url() {}\n".to_owned()),
            (
                "tests/api/main.rs",
                "mod orders;\n#[path = \"../support/database.rs\"]\nmod database;\n".to_owned(),
            ),
            (
                "tests/api/orders.rs",
                "#[test]\nfn orders() {}\n".to_owned(),
            ),
            (
                "tests/postgres.rs",
                format!(
                    "#[cfg(windows)]\nmod helpers;\nmod postgres {{\n    #[test]\n    {}\n    \
                     fn stores() {{}}\n}}\n",
                    ignored("needs DATABASE_URL")
                ),
            ),
            ("tests/helpers.rs", String::new()),
            (
                "tests/redis.rs",
                format!(
                    "mod redis {{\n    {}\n    fn half_written(",
                    ignored("needs Valkey or Redis")
                ),
            ),
        ]
        .into_iter()
        .map(|(path, contents)| (PathBuf::from(path), contents))
        .collect();
        let roots: Vec<_> = [
            "tests/commands.rs",
            "tests/api/main.rs",
            "tests/postgres.rs",
            "tests/redis.rs",
        ]
        .into_iter()
        .map(|file| (file.to_owned(), PathBuf::from(file)))
        .collect();
        let built = built_from_roots(&roots, |path| files.get(path).cloned());
        let into = |file: &str| -> Vec<&'static str> {
            built
                .get(Path::new(file))
                .map(|held| held.values().flatten().copied().collect())
                .unwrap_or_default()
        };
        assert_eq!(into("tests/common/mod.rs"), ["binary"]);
        assert_eq!(
            (into("tests/alt/shared.rs"), into("tests/cases/shared.rs")),
            (vec!["binary"], vec!["binary"]),
            "a module inside an inline one is in each directory that a build can give that one"
        );
        assert_eq!(
            into("tests/support/database.rs"),
            ["binary"],
            "a file that several binaries declare is built into the tests of each"
        );
        assert!(into("tests/api/orders.rs").is_empty());
        assert_eq!(
            into("tests/helpers.rs"),
            ["postgres"],
            "in any build: a module that a `cfg` leaves out here is one elsewhere"
        );
        assert_eq!(
            into("tests/redis.rs"),
            ["redis"],
            "a file whose syntax cannot be read holds each integration whose reason it holds"
        );
    }

    #[test]
    fn each_test_binary_is_read_from_the_build_s_messages() {
        let messages = r#"{"reason":"compiler-artifact","package_id":"path+file:///w/modules/jobs/infrastructure#jobs-infrastructure@0.1.0","manifest_path":"/w/modules/jobs/infrastructure/Cargo.toml","target":{"kind":["lib"],"crate_types":["lib"],"name":"jobs_infrastructure","src_path":"/w/modules/jobs/infrastructure/src/lib.rs","edition":"2024","doctest":true,"test":true},"profile":{"opt_level":"0","debuginfo":2,"debug_assertions":true,"overflow_checks":true,"test":false},"features":[],"filenames":["/w/target/debug/deps/libjobs_infrastructure-a.rlib"],"executable":null,"fresh":true}
{"reason":"compiler-artifact","package_id":"path+file:///w/modules/jobs/infrastructure#jobs-infrastructure@0.1.0","manifest_path":"/w/modules/jobs/infrastructure/Cargo.toml","target":{"kind":["lib"],"crate_types":["lib"],"name":"jobs_infrastructure","src_path":"/w/modules/jobs/infrastructure/src/lib.rs","edition":"2024","doctest":true,"test":true},"profile":{"opt_level":"0","debuginfo":2,"debug_assertions":true,"overflow_checks":true,"test":true},"features":[],"filenames":["/w/target/debug/deps/jobs_infrastructure-b"],"executable":"/w/target/debug/deps/jobs_infrastructure-b","fresh":true}
{"reason":"compiler-artifact","package_id":"path+file:///w/modules/jobs/infrastructure#jobs-infrastructure@0.1.0","manifest_path":"/w/modules/jobs/infrastructure/Cargo.toml","target":{"kind":["test"],"crate_types":["bin"],"name":"contract","src_path":"/w/modules/jobs/infrastructure/tests/contract.rs","edition":"2024","doctest":false,"test":true},"profile":{"opt_level":"0","debuginfo":2,"debug_assertions":true,"overflow_checks":true,"test":true},"features":["testing"],"filenames":["/w/target/debug/deps/contract-c"],"executable":"/w/target/debug/deps/contract-c","fresh":false}
{"reason":"build-script-executed","package_id":"path+file:///w/shared/platform#0.1.0","linked_libs":[],"linked_paths":[],"cfgs":[],"env":[],"out_dir":"/w/target/debug/build/platform-d/out"}
{"reason":"build-script-executed","package_id":"path+file:///w/modules/jobs/infrastructure#jobs-infrastructure@0.1.0","linked_libs":[],"linked_paths":[],"cfgs":["has_queues","queue=\"rabbitmq\""],"env":[],"out_dir":"/w/target/debug/build/jobs-infrastructure-e/out"}
{"reason":"build-finished","success":true}
"#;
        let binary = |root: &str, executable: &str, configuration: &[&str]| TestBinary {
            root: PathBuf::from(root),
            executable: PathBuf::from(executable),
            dir: PathBuf::from("/w/modules/jobs/infrastructure"),
            configuration: Configuration::from_lines(configuration.iter().copied()),
        };
        let set = [
            "test",
            "debug_assertions",
            "has_queues",
            "queue=\"rabbitmq\"",
        ];
        assert_eq!(
            test_binaries(messages),
            Ok(vec![
                binary(
                    "/w/modules/jobs/infrastructure/src/lib.rs",
                    "/w/target/debug/deps/jobs_infrastructure-b",
                    &set,
                ),
                binary(
                    "/w/modules/jobs/infrastructure/tests/contract.rs",
                    "/w/target/debug/deps/contract-c",
                    &[&set[..], &["feature=\"testing\""]].concat(),
                ),
            ]),
            "the library's tests and the test, not the library itself, each with what its \
             build sets: `test`, its profile's options, its features, and what its package's \
             build script sets"
        );
        assert!(test_binaries("{\"reason\": 1}").is_err());
    }

    /// `check` on a package of its own, which cargo builds in a directory of
    /// its own.
    #[test]
    fn the_check_reads_each_test_binary_on_its_own() {
        let root = std::env::temp_dir().join(format!("xtask-check-{}", std::process::id()));
        let module = |name: &str, test: &str, reason: &str| {
            format!(
                "mod {name} {{\n    #[test]\n    {}\n    fn {test}() {{}}\n}}\n",
                ignored(reason)
            )
        };
        let files = [
            (
                "Cargo.toml",
                "[package]\nname = \"queues\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
                 [features]\ndefault = [\"slow\"]\nslow = []\n\n[workspace]\n"
                    .to_owned(),
            ),
            (
                "build.rs",
                "fn main() {\n    println!(\"cargo::rustc-check-cfg=cfg(queues_built)\");\n    \
                 println!(\"cargo::rustc-check-cfg=cfg(queues_configured)\");\n    \
                 println!(\"cargo::rustc-cfg=queues_built\");\n}\n"
                    .to_owned(),
            ),
            // What cargo's configuration sets, which cargo reads where it
            // runs.
            (
                ".cargo/config.toml",
                "[build]\nrustflags = [\"--cfg\", \"queues_configured\"]\n".to_owned(),
            ),
            ("src/lib.rs", String::new()),
            (
                "tests/contract.rs",
                "#[path = \"support/checks.rs\"]\nmod explicit;\nmod support;\n".to_owned(),
            ),
            (
                "tests/support/checks.rs",
                module("postgres", "claims", "needs DATABASE_URL"),
            ),
            (
                "tests/support/mod.rs",
                module("rabbitmq", "sends", "needs RabbitMQ"),
            ),
            // A test of the same name in another binary, ignored through a
            // macro that xtask does not read.
            (
                "tests/other.rs",
                "mod explicit {\n    mod postgres {\n        macro_rules! hidden {\n            \
                 () => {\n                #[test]\n                #[ignore]\n                \
                 fn claims() {}\n            };\n        }\n        hidden!();\n    }\n}\n"
                    .to_owned(),
            ),
            // The same, beside a module that a `cfg` leaves out, which
            // declares it; a module that a `cfg_attr` puts elsewhere; one
            // that the package's feature and its build script keep in; and
            // one that cargo's configuration does.
            (
                "tests/configured.rs",
                format!(
                    "#[cfg(any())]\nmod cases {{\n{}}}\n\
                     #[cfg(not(any()))]\nmod cases {{\nmod postgres {{\n    \
                     macro_rules! hidden {{\n        () => {{\n            #[test]\n            \
                     #[ignore]\n            fn claims() {{}}\n        }};\n    }}\n    \
                     hidden!();\n\n    #[test]\n    {}\n    fn stores() {{}}\n}}\n}}\n\
                     #[cfg_attr(test, path = \"support/configured_checks.rs\")]\nmod checks;\n\
                     #[cfg(all(feature = \"slow\", queues_built))]\nmod slow {{\n{}}}\n\
                     #[cfg(queues_configured)]\nmod configured {{\n{}}}\n",
                    module("postgres", "claims", "needs DATABASE_URL"),
                    ignored("needs DATABASE_URL"),
                    module("rabbitmq", "waits", "needs RabbitMQ"),
                    module("sqs", "sends", "needs ElasticMQ"),
                ),
            ),
            (
                "tests/support/configured_checks.rs",
                module("postgres", "checked", "needs DATABASE_URL"),
            ),
        ];
        for (path, contents) in &files {
            let path = root.join(path);
            fs::create_dir_all(parent(&path)).expect("could not make the fixture's directories");
            fs::write(&path, contents).expect("could not write the fixture");
        }
        let target = root.join("target");
        let target = target
            .to_str()
            .expect("a temporary directory's path is UTF-8");
        let contract = check(
            &root,
            &[
                "-p",
                "queues@0.1.0",
                "--test",
                "contract",
                "--offline",
                "--target-dir",
                target,
            ],
        );
        let every = check(
            &root,
            &["-p", "queues", "--offline", "--target-dir", target],
        );
        fs::remove_dir_all(&root).expect("could not remove the fixture");

        let contract = contract.expect("could not check the contract");
        assert_eq!(
            (contract.binaries, contract.listed),
            (1, 2),
            "`-p` with a version selects what cargo selects"
        );
        assert_eq!(
            contract.problems,
            Vec::<String>::new(),
            "a module that `#[path]` puts elsewhere is named by its declaration"
        );
        let every = every.expect("could not check every test");
        assert_eq!((every.binaries, every.listed), (4, 8));
        let reported = |test: &str, root: &str| {
            every.problems.iter().any(|problem| {
                problem.starts_with(&format!("`{test}` is ignored, but"))
                    && problem.contains(&format!("in the modules of {root}"))
            })
        };
        assert!(
            reported("explicit::postgres::claims", "tests/other.rs"),
            "a test of the same name in another binary declares none of its tests: {:?}",
            every.problems
        );
        assert!(
            reported("cases::postgres::claims", "tests/configured.rs"),
            "nor does a module that a `cfg` leaves out: {:?}",
            every.problems
        );
        assert_eq!(
            every.problems.len(),
            2,
            "a test beside it, a module that a `cfg_attr` puts elsewhere, and those that the \
             build's feature, its build script and cargo's configuration keep in, are read: {:?}",
            every.problems
        );
    }

    fn declared_as(path: &str, reason: Option<&str>) -> Declared {
        Declared {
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
        let root = Path::new("modules/jobs/infrastructure/tests/contract.rs");
        let list = "postgres::claims: test\npostgres::gives_back: test\n\
                    src/lib.rs - doc (line 3): test\n";
        assert!(
            undeclared(
                list,
                root,
                &[
                    declared_as("postgres::claims", postgres),
                    declared_as("postgres::gives_back", postgres)
                ],
                &[]
            )
            .is_empty()
        );

        let missing = undeclared(
            list,
            root,
            &[declared_as("postgres::claims", postgres)],
            &[PathBuf::from("modules/jobs/infrastructure/tests/new.rs")],
        );
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert!(missing[0].starts_with("`postgres::gives_back` is ignored, but"));
        assert!(
            missing[0].contains("in the modules of modules/jobs/infrastructure/tests/contract.rs"),
            "{}",
            missing[0]
        );
        assert!(
            missing[0].contains("modules/jobs/infrastructure/tests/new.rs"),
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
