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
//! alone: `cargo test -p bento-jobs-infrastructure -- --ignored rabbitmq::`. A push
//! to `main` runs every one.
//!
//! A change calls for an integration's tests when it changes one of the
//! files the integration lists, or a file that holds one of its tests, in
//! that file's package, whichever integrations list the file
//! ([ADR 0160](../../docs/adr/0160-run-the-tests-that-a-listed-file-holds.md)).
//! A change to code that no integration lists calls for every integration
//! whose tests are built from it, except the binary's, which run for their
//! own files alone. A file of tests that holds none, such as one of helpers,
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
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

use serde::Deserialize;
use syn::ext::IdentExt;

use crate::{
    affected::{self, Owner, Package},
    agents::NEW_PROJECT,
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
    /// that lists it, and, in the file's package, for those of each
    /// integration whose tests the file holds, but for no other's. An entry
    /// ending in `/` stands for what that directory holds, a `*` for any one
    /// segment of a path, and an entry that starts with `!` takes back what
    /// it matches.
    pub files: &'static [&'static str],
    /// Whether a change to other code that its tests are built from calls for
    /// them. The binary's tests do not follow code: every crate is built into
    /// the binary, so they would run for every change.
    pub follows_code: bool,
}

/// Where tests look for a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// Where this environment variable says.
    Variable(&'static str),
    /// At this port of the machine that they run on.
    Port(u16),
}

/// The services of `docker-compose.yml` that tests need, each with where they
/// look for it.
pub const SERVICES: &[(&str, Found)] = &[
    ("postgres", Found::Variable("DATABASE_URL")),
    ("s3mock", Found::Port(9090)),
    ("elasticmq", Found::Port(9324)),
    ("rabbitmq", Found::Port(5672)),
    ("valkey", Found::Port(6379)),
];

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
            // How many queries each list makes is also how the modules are
            // put together (ADR 0235).
            "framework/src/",
            "!framework/src/bridges/",
            "!framework/src/bridges.rs",
            "server/src/",
            "shared/platform/src/crypto.rs",
            "shared/platform/src/crypto/",
            "shared/platform/src/database.rs",
            "shared/platform/src/database/",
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
            "framework/src/",
            "!framework/src/bridges/",
            "!framework/src/bridges.rs",
            "server/src/",
            "server/tests/support/",
            "shared/platform/src/config.rs",
            "shared/platform/src/crypto.rs",
            "shared/platform/src/crypto/",
            "shared/platform/src/resources.rs",
            "shared/platform/src/switches.rs",
            "shared/platform/src/telemetry.rs",
        ],
        follows_code: false,
    },
    // An upgrade from the last release, and the way back (ADR 0240). A pull
    // request goes through one when it changes what the servers of two
    // releases share: the tables, how each reads and writes them, and what
    // they keep in the cache. Or what its tests share with the binary's.
    Integration {
        name: "upgrade",
        services: &["postgres", "valkey"],
        reason: "starts the last release",
        files: &[
            "modules/*/infrastructure/migrations/",
            "modules/*/infrastructure/src/postgres.rs",
            "modules/*/infrastructure/src/postgres/",
            "modules/identity/infrastructure/src/attempts.rs",
            "modules/identity/infrastructure/src/revoked_tokens.rs",
            "modules/identity/infrastructure/src/service_accounts.rs",
            "server/tests/support/",
            "shared/platform/src/cache.rs",
            "shared/platform/src/crypto.rs",
            "shared/platform/src/crypto/",
            "shared/platform/src/database.rs",
            "shared/platform/src/database/",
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
    /// when its tests need Postgres, which is called `project`, as its user
    /// is. As a pull request does, they stop if the services do not start,
    /// make every run, and fail if any run fails. None when no integration
    /// test is called for.
    pub fn commands(&self, project: &str) -> Option<String> {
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
                format!("DATABASE_URL=postgres://{project}:{project}@localhost:5432/{project} ")
            } else {
                String::new()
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
    read(contents, Build::Any).map(|read| read.tests)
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
    /// Any build without `test`, as `cargo build` makes one, whatever else
    /// it sets: what only a build with `test` compiles is left out, and what
    /// a `cfg` on any other option gives, such as a feature or the target's,
    /// is read, since some build sets it. A module's files are looked for,
    /// and read, only where such a build can put them.
    OutsideTests,
}

impl Build<'_> {
    fn holds(self, predicate: &Predicate) -> bool {
        match self {
            Self::Any => true,
            Self::Of(configuration) => configuration.holds(predicate),
            Self::OutsideTests => predicate.outside_tests() != Some(false),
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
        predicate.holds(&|name, value| self.options.iter().any(|it| is_option(it, name, value)))
    }
}

/// Whether `option` is the one of this name and value.
fn is_option(option: &(String, Option<String>), name: &str, value: Option<&str>) -> bool {
    option.0 == name && option.1.as_deref() == value
}

/// What a `cfg` tests: an option, `true` or `false`, or `all`, `any` or
/// `not` of others.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Predicate {
    Literal(bool),
    Option(String, Option<String>),
    All(Vec<Predicate>),
    Any(Vec<Predicate>),
    Not(Box<Predicate>),
    /// A `cfg` or a `cfg_attr` that the check cannot read, as rustc 1.97.0
    /// and 1.100.1 refuse one of no predicate or two, `cfg()` or `cfg(a,
    /// b)`, by its text: it may hold in some builds and not in others, as
    /// an option that no build names does, and holds wherever another of
    /// that text does. A `mod` under one is missing, never skipped
    /// ([`Missing::unread`]).
    Unread(String),
}

impl Predicate {
    /// Whether it holds in the build that sets the options, by their names and
    /// values, of which `is_set` is true.
    fn holds(&self, is_set: &impl Fn(&str, Option<&str>) -> bool) -> bool {
        match self {
            Self::Literal(value) => *value,
            Self::Option(name, value) => is_set(name, value.as_deref()),
            Self::All(each) => each.iter().all(|predicate| predicate.holds(is_set)),
            Self::Any(each) => each.iter().any(|predicate| predicate.holds(is_set)),
            Self::Not(not) => !not.holds(is_set),
            Self::Unread(text) => is_set(text, None),
        }
    }

    /// Adds to `options` each that it tests.
    fn options(&self, options: &mut BTreeSet<(String, Option<String>)>) {
        match self {
            Self::Literal(_) => {}
            Self::Option(name, value) => {
                options.insert((name.clone(), value.clone()));
            }
            Self::All(each) | Self::Any(each) => {
                for predicate in each {
                    predicate.options(options);
                }
            }
            Self::Not(not) => not.options(options),
            // No option is named so: its name is no identifier.
            Self::Unread(text) => {
                options.insert((text.clone(), None));
            }
        }
    }

    /// Whether it holds a `cfg` or a `cfg_attr` that the check cannot read.
    fn unread(&self) -> bool {
        match self {
            Self::Literal(_) | Self::Option(..) => false,
            Self::All(each) | Self::Any(each) => each.iter().any(Self::unread),
            Self::Not(not) => not.unread(),
            Self::Unread(_) => true,
        }
    }

    /// What it is in every build without `test`, where it can tell: `None`
    /// when it may depend on another option, which some builds set and
    /// others do not. `Some(false)` only when no such build holds it.
    fn outside_tests(&self) -> Option<bool> {
        match self {
            Self::Literal(value) => Some(*value),
            Self::Option(name, None) if name == "test" => Some(false),
            Self::Option(..) | Self::Unread(_) => None,
            Self::All(all) => {
                let values: Vec<Option<bool>> = all.iter().map(Self::outside_tests).collect();
                if values.contains(&Some(false)) {
                    Some(false)
                } else if values.iter().all(|value| *value == Some(true)) {
                    Some(true)
                } else {
                    None
                }
            }
            Self::Any(any) => {
                let values: Vec<Option<bool>> = any.iter().map(Self::outside_tests).collect();
                if values.contains(&Some(true)) {
                    Some(true)
                } else if values.iter().all(|value| *value == Some(false)) {
                    Some(false)
                } else {
                    None
                }
            }
            Self::Not(not) => not.outside_tests().map(|value| !value),
        }
    }
}

impl syn::parse::Parse for Predicate {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        if input.peek(syn::LitBool) {
            return Ok(Self::Literal(input.parse::<syn::LitBool>()?.value));
        }
        // rustc reads `r#test` as `test`, `r#all(…)` as `all(…)`, and
        // `\u{212a}elvin` as `Kelvin`: it compares names after NFC.
        let ident: syn::Ident = input.parse()?;
        let name = name_of(&ident);
        if input.peek(syn::Token![=]) {
            input.parse::<syn::Token![=]>()?;
            let value: syn::LitStr = input.parse()?;
            return Ok(Self::Option(name, Some(value.value())));
        }
        if !input.peek(syn::token::Paren) {
            return Ok(Self::Option(name, None));
        }
        let operands;
        syn::parenthesized!(operands in input);
        let mut operands: Vec<Self> =
            syn::punctuated::Punctuated::<Self, syn::Token![,]>::parse_terminated(&operands)?
                .into_iter()
                .collect();
        match name.as_str() {
            "all" => Ok(Self::All(operands)),
            "any" => Ok(Self::Any(operands)),
            "not" if operands.len() == 1 => Ok(Self::Not(Box::new(operands.remove(0)))),
            _ => Err(syn::Error::new(
                ident.span(),
                "expected `all`, `any` or `not` of one",
            )),
        }
    }
}

/// A `cfg`'s input, as rustc 1.97.0 and 1.100.1 read it: one predicate,
/// and a comma after it or none, `cfg(not(test),)` as `cfg(not(test))`.
/// They refuse any other, as `cfg()` or `cfg(a, b)`. Inside `all`, `any`
/// and `not`, a comma may follow each operand too.
struct Cfg(Predicate);

impl syn::parse::Parse for Cfg {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let predicate = input.parse()?;
        if !input.is_empty() {
            input.parse::<syn::Token![,]>()?;
        }
        Ok(Self(predicate))
    }
}

/// What `cfg!(tokens)` is in every build without `test`: `None` where it
/// may depend on another option, such as a feature or the target, or where
/// the check cannot read it.
pub(crate) fn outside_tests(tokens: proc_macro2::TokenStream) -> Option<bool> {
    let Cfg(predicate) = syn::parse2(tokens).ok()?;
    predicate.outside_tests()
}

/// A `cfg_attr`: what it tests, then the attributes it gives where that
/// holds, each with a comma after it, but the last, after which one may be:
/// `cfg_attr(unix,)` gives none, as rustc 1.97.0 and 1.100.1 read it.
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

/// An attribute that the reader looks for, as an item is given it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Given {
    /// `#[ignore]`, with the reason it gives, if any.
    Ignore(Option<String>),
    /// `#[path = "…"]`.
    Path(String),
}

/// Whether `attrs` leave their item in `build`, in a crate that may take
/// the names that `taken` says: false when a `cfg` among them, or one that a
/// `cfg_attr` gives, leaves it out there, or the built-in `#[test]` does.
pub(crate) fn compiled(attrs: &[syn::Attribute], build: Build<'_>, taken: &Taken) -> bool {
    attributes_in(attrs, build, taken).is_some()
}

/// Which of the names that lead to the built-in `#[test]` a crate may take
/// for its own, so that an attribute written with them may be another's:
/// rustc 1.97.0 reads `#[test]` as the `test` that a `use` brings into the
/// module or a block, or that `#[macro_use] extern crate` loads, and
/// `#[core::prelude::v1::test]` as a path through the `core` that the
/// module declares or brings in. A glob that brings in a `test`, or a macro
/// that writes a `use` of one, makes the attribute ambiguous, and rustc
/// refuses it. And the names by which the crate may bring in the built-in
/// one under another name, as `use std::prelude::rust_2024::test as
/// only_in_tests;` does: rustc 1.97.0 reads `#[only_in_tests]` there as
/// `#[test]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Taken {
    /// Whether the crate brings in a `test` by a `use`, or loads macros by
    /// `#[macro_use] extern crate`, anywhere.
    pub(crate) test: bool,
    /// Whether it declares, brings in, or names by `extern crate … as`, a
    /// `core` or a `std` anywhere.
    pub(crate) prelude: bool,
    /// The names, as [`name_of`] gives them, that a `use` of the crate
    /// brings in, anywhere, for a path whose last name is `test`, or is one
    /// of these, renamed or not: `only_in_tests` after `use
    /// std::prelude::rust_2024::test as only_in_tests;`, and after `use
    /// shim::only_in_tests;` too, or a glob of `shim`, which brings it in by
    /// that name. Each may be the built-in `#[test]`.
    pub(crate) tests: BTreeSet<String>,
}

impl Taken {
    /// Whether `name`, an attribute's last, as [`name_of`] gives it, may be
    /// the built-in `#[test]` that a `use` brings in under another name
    /// ([`Self::tests`]): one of those names, or one that is not all ASCII
    /// where one of them is not either, since rustc compares names after
    /// Unicode's normalization, NFC, which the check does not do.
    pub(crate) fn may_name_a_test(&self, name: &str) -> bool {
        self.tests.contains(name)
            || !name.is_ascii() && self.tests.iter().any(|test| !test.is_ascii())
    }
}

/// The preludes of `core` and `std` that hold the built-in `#[test]` in
/// Rust 1.97.0, as `core::prelude::v1`. A path through another one names
/// no attribute of rustc's, so the check takes it for another crate's.
const PRELUDES: [&str; 6] = [
    "v1",
    "rust_2015",
    "rust_2018",
    "rust_2021",
    "rust_2024",
    "rust_future",
];

/// Whether `path`, an attribute's, names the built-in `#[test]`, which
/// leaves the item it marks out of every build without `test`: `test`, or
/// `r#test`, unless the crate takes that name ([`Taken::test`]), or a path
/// to it through a prelude of `core` or `std`, such as
/// `core::prelude::v1::test` or `::std::prelude::rust_2024::test`, unless
/// the crate takes `core` or `std` ([`Taken::prelude`]). Another crate's
/// attribute of that name, such as `#[tokio::test]` or a `test` that a `use`
/// brings in, may leave the item in, whatever it writes.
fn is_the_test_attribute(path: &syn::Path, taken: &Taken) -> bool {
    if path
        .segments
        .iter()
        .any(|segment| !segment.arguments.is_none())
    {
        return false;
    }
    let names: Vec<String> = path
        .segments
        .iter()
        .map(|segment| name_of(&segment.ident))
        .collect();
    match names.as_slice() {
        [name] => path.leading_colon.is_none() && name == "test" && !taken.test,
        [krate, prelude, edition, name] => {
            ["core", "std"].contains(&krate.as_str())
                && prelude == "prelude"
                && PRELUDES.contains(&edition.as_str())
                && name == "test"
                && !taken.prelude
        }
        _ => false,
    }
}

/// Whether `attrs` leave their item in every build without `test`, in a
/// crate that may take the names that `taken` says, as far as their syntax
/// shows: each `cfg` among them holds in all of them, and so does each that
/// a `cfg_attr` gives where its own condition may hold, and none marks a
/// test. False where that depends on another option, such as a feature or
/// the target, and for a `cfg` or `cfg_attr` that does not parse.
pub(crate) fn always_compiled(attrs: &[syn::Attribute], taken: &Taken) -> bool {
    attrs
        .iter()
        .all(|attr| kept_outside_tests(&attr.meta, taken))
}

/// The builds that keep an item, as the `cfg`s and `cfg_attr`s among its
/// attributes, and those of the items around it, say: each where its
/// predicate holds.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Condition(Predicate);

impl Condition {
    /// That of an item whose attributes are `attrs`, in a crate that may
    /// take the names that `taken` says: the builds known to keep it, of
    /// which an attribute that may mark a test leaves those with `test`
    /// ([`Kept::Known`]). A `cfg` or a `cfg_attr` that the check cannot read
    /// may keep it in some builds and not in others ([`Predicate::Unread`]).
    pub(crate) fn of(attrs: &[syn::Attribute], taken: &Taken) -> Self {
        Self::kept(attrs, taken, Kept::Known)
    }

    /// The builds that may keep an item whose attributes are `attrs`, in a
    /// crate that may take the names that `taken` says, as the `within` of
    /// [`one_always_within`] takes them: those of [`Self::of`], and any that
    /// an attribute that may mark a test, but is not the built-in `#[test]`,
    /// may keep it in, which are all, since what it writes is not known
    /// ([`Kept::Possibly`]). A caller needs what it calls in each of them.
    pub(crate) fn within(attrs: &[syn::Attribute], taken: &Taken) -> Self {
        Self::kept(attrs, taken, Kept::Possibly)
    }

    /// That of an item whose attributes are `attrs`, as `kept` reads a test's.
    fn kept(attrs: &[syn::Attribute], taken: &Taken, kept: Kept) -> Self {
        Self(Predicate::All(
            attrs
                .iter()
                .map(|attr| keeps(&attr.meta, taken, kept))
                .collect(),
        ))
    }

    /// That of an item without attributes, which every build keeps where it
    /// keeps the items around it.
    pub(crate) fn everywhere() -> Self {
        Self(Predicate::All(Vec::new()))
    }

    /// That of an item inside another, whose condition is `self`, with
    /// `inner` its own.
    pub(crate) fn and(&self, inner: &Self) -> Self {
        Self(Predicate::All(vec![self.0.clone(), inner.0.clone()]))
    }

    /// The builds that leave out an item whose condition is `self`.
    fn absent(&self) -> Self {
        Self(Predicate::Not(Box::new(self.0.clone())))
    }

    /// Whether every build without `test` keeps the item.
    #[cfg(test)]
    pub(crate) fn always(&self) -> bool {
        one_always([self])
    }

    /// Whether a `cfg` or a `cfg_attr` that the check cannot read is among
    /// those that give it ([`Predicate::Unread`]).
    fn unread(&self) -> bool {
        self.0.unread()
    }

    /// Whether some build without `test` may keep the item, as far as
    /// [`one_always`] tells: false only where it shows that none does, so
    /// true past [`OPTIONS`] options.
    fn possible(&self) -> bool {
        !one_always([&self.absent()])
    }

    /// That of an item that a build keeps where it keeps one of the items
    /// whose conditions are `each`.
    fn any(each: impl IntoIterator<Item = Self>) -> Self {
        Self(Predicate::Any(
            each.into_iter().map(|condition| condition.0).collect(),
        ))
    }
}

impl Default for Condition {
    fn default() -> Self {
        Self::everywhere()
    }
}

/// How many options, other than `test`, [`one_always`] tries every value
/// of. Past them it does not tell.
const OPTIONS: usize = 10;

/// How many places [`Walk::places`] tries for a module: those that its own
/// attributes may give it, in each directory that the inline modules around
/// its `mod` may be in, which each multiplies by those that its own
/// attributes may give it, for each place of the file that declares it,
/// which the `mod`s on its way from the root multiply alike. Past them it
/// tries none, and does not tell where rustc reads the module from
/// ([`Missing::many`]), as [`one_always`] does not tell past [`OPTIONS`]
/// options: as many as ten `cfg_attr`s on their own options give.
pub(crate) const PLACES: usize = 1 << OPTIONS;

/// How much [`declared`] reads again, in any build or in those without
/// `test`: each file that it reads again, and each `mod` in it, counts one.
/// It reads each file once for each module that it may be and each way
/// down to it that the `cfg_attr`s of the `mod`s on its way may give, since
/// what a file declares depends on where it is read from. Past them it
/// reads no more, and does not tell which files the modules that it has
/// yet to read are in ([`Missing::stopped`]). Each way is one that some
/// build may take, but when the modules beside each other may be read from
/// the same files, each of which declares more, the ways multiply: two
/// `mod`s in each file, each read from one of two files, 8 deep, are 4^8
/// ways to 16 files, though rustc reads each module once in a build. A
/// crate whose files each are one module, on one way, reads none again; in
/// one build, the walk reads the modules that rustc does.
pub(crate) const READS: usize = 1 << 10;

/// Whether every build without `test` keeps one of the items whose
/// conditions are `each`, whatever else it sets: as for `#[cfg(unix)]` and
/// `#[cfg(not(unix))]`. It tries each value of each option that they test,
/// as if any could be set without the others, so it never answers yes
/// where some build keeps none; false past [`OPTIONS`] options, and for
/// none.
pub(crate) fn one_always<'a>(each: impl IntoIterator<Item = &'a Condition>) -> bool {
    let any = Predicate::Any(each.into_iter().map(|each| each.0.clone()).collect());
    let mut options = BTreeSet::new();
    any.options(&mut options);
    options.remove(&("test".to_owned(), None));
    if options.len() > OPTIONS {
        return false;
    }
    let options: Vec<(String, Option<String>)> = options.into_iter().collect();
    (0..1_u32 << options.len()).all(|set| {
        any.holds(&|name, value| {
            let bit = options.iter().position(|it| is_option(it, name, value));
            bit.is_some_and(|bit| set >> bit & 1 == 1)
        })
    })
}

/// Whether every build without `test` that may keep an item, such as a
/// function, whose builds `within` gives ([`Condition::within`]), keeps one
/// of the items whose conditions are `each` ([`Condition::of`]), such as the
/// versions of what it calls, as [`one_always`] tells: Rust needs what a
/// function calls only where it compiles the function, so a caller under
/// `#[cfg(feature = "x")]` may call a helper under it too. True wherever
/// [`one_always`] is for `each` alone.
pub(crate) fn one_always_within<'a>(
    each: impl IntoIterator<Item = &'a Condition>,
    within: &Condition,
) -> bool {
    let each: Vec<&Condition> = each.into_iter().collect();
    let absent = within.absent();
    one_always(each.iter().copied()) || one_always(each.into_iter().chain([&absent]))
}

/// The name that `ident` writes, as Rust compares names: `check` for
/// `r#check` too, which takes the same name, and `K` for the Kelvin sign,
/// `\u{212a}`, which rustc reads as `K`, as it compares names after
/// Unicode's normalization, NFC. Of the characters that a name may hold, NFC
/// makes no other ASCII, in Unicode 15.1, so a name that is not all ASCII
/// here is no ASCII name to rustc either; but two that are not may be one,
/// which the checks do not tell, as `che\u{301}ck`, written with a
/// combining accent, and `ch\u{e9}ck`.
pub(crate) fn name_of(ident: &syn::Ident) -> String {
    ident.unraw().to_string().replace('\u{212a}', "K")
}

/// Whether `path`, an attribute's, is `name`, as rustc reads it: `cfg` is
/// `#[r#cfg(…)]` too. `cfg`, `cfg_attr`, `ignore` and `path` are named by
/// their name alone, never by a path to them, and rustc 1.97.0 refuses a
/// `use` that brings in `cfg` or `cfg_attr` for an attribute.
fn is_named(path: &syn::Path, name: &str) -> bool {
    path.get_ident().is_some_and(|ident| name_of(ident) == name)
}

/// Whether `path`, an attribute's, may mark a test, in a crate that may take
/// the names that `taken` says: `#[test]`, however a path names it, as
/// `#[r#test]` or `#[core::prelude::v1::test]` do, or another attribute
/// whose last name is `test`, such as `#[tokio::test]`, which puts `#[test]`
/// on the function it writes, or one whose last name a `use` of the crate
/// may bring in for the built-in one ([`Taken::tests`]), as
/// `#[only_in_tests]` or `#[shim::only_in_tests]` after `use
/// std::prelude::rust_2024::test as only_in_tests;`. rustc compiles a test
/// only in a build with `test`, as if `#[cfg(test)]` were on it, so no
/// build without `test` is known to keep an item that such an attribute
/// marks; but only the built-in one, by the names that
/// [`is_the_test_attribute`] reads, is known to leave it out.
fn marks_a_test(path: &syn::Path, taken: &Taken) -> bool {
    path.segments.last().is_some_and(|segment| {
        let name = name_of(&segment.ident);
        name == "test" || taken.may_name_a_test(&name)
    })
}

/// What a `cfg` on an item that `#[test]` marks would test.
fn test() -> Predicate {
    Predicate::Option("test".to_owned(), None)
}

/// Which builds a [`Condition`] gives for an item that an attribute that may
/// mark a test, but is not the built-in `#[test]`, marks, as `#[tokio::test]`
/// or `#[my_macros::test]` do: such an attribute may leave the item in any
/// build, or in none without `test`, whatever it writes. The built-in one
/// keeps it where `test` holds, in both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// Those known to keep it: those with `test`, as no build without it is
    /// known to. A call reaches it only there, so that no call to it counts.
    Known,
    /// Those that may keep it: all. What it calls must be in each of them.
    Possibly,
}

/// Where `meta`, an attribute, keeps its item, in a crate that may take the
/// names that `taken` says: everywhere, but for a `cfg` or a `cfg_attr` that
/// may give one, and a test's: the built-in `#[test]`'s keeps it where `test`
/// holds, and another's as `kept` says. One that the check cannot read, which
/// rustc refuses, may keep it in some builds and not in others
/// ([`Predicate::Unread`]).
fn keeps(meta: &syn::Meta, taken: &Taken, kept: Kept) -> Predicate {
    let path = meta.path();
    if is_the_test_attribute(path, taken) {
        return test();
    }
    if marks_a_test(path, taken) {
        return match kept {
            Kept::Known => test(),
            Kept::Possibly => Predicate::Literal(true),
        };
    }
    let cfg = is_named(path, "cfg");
    if !cfg && !is_named(path, "cfg_attr") {
        return Predicate::Literal(true);
    }
    let name = if cfg { "cfg" } else { "cfg_attr" };
    let syn::Meta::List(list) = meta else {
        return Predicate::Unread(name.to_owned());
    };
    let unread = || Predicate::Unread(format!("{name}({})", list.tokens));
    if cfg {
        return list
            .parse_args::<Cfg>()
            .map_or_else(|_| unread(), |cfg| cfg.0);
    }
    match list.parse_args::<CfgAttr>() {
        Ok(cfg_attr) => Predicate::Any(vec![
            Predicate::Not(Box::new(cfg_attr.predicate)),
            Predicate::All(
                cfg_attr
                    .attributes
                    .iter()
                    .map(|meta| keeps(meta, taken, kept))
                    .collect(),
            ),
        ]),
        Err(_) => unread(),
    }
}

/// Whether `meta`, an attribute, leaves its item in every build without
/// `test`, in a crate that may take the names that `taken` says: not a
/// test's.
fn kept_outside_tests(meta: &syn::Meta, taken: &Taken) -> bool {
    let path = meta.path();
    if marks_a_test(path, taken) {
        return false;
    }
    if !is_named(path, "cfg") && !is_named(path, "cfg_attr") {
        return true;
    }
    let syn::Meta::List(list) = meta else {
        return false;
    };
    if is_named(path, "cfg") {
        return list
            .parse_args::<Cfg>()
            .is_ok_and(|cfg| cfg.0.outside_tests() == Some(true));
    }
    list.parse_args::<CfgAttr>().is_ok_and(|cfg_attr| {
        cfg_attr.predicate.outside_tests() == Some(false)
            || cfg_attr
                .attributes
                .iter()
                .all(|meta| kept_outside_tests(meta, taken))
    })
}

/// The attributes that `attrs` give an item in `build`, of those the reader
/// looks for, in a crate that may take the names that `taken` says: `None`
/// when a `cfg` among them leaves the item out there, and otherwise the
/// others, each `cfg_attr` replaced by what it gives there.
fn attributes_in(attrs: &[syn::Attribute], build: Build<'_>, taken: &Taken) -> Option<Vec<Given>> {
    let mut given = Vec::new();
    attrs
        .iter()
        .all(|attr| give(&attr.meta, build, taken, &mut given))
        .then_some(given)
}

/// Adds to `given` what `meta` gives in `build`, in a crate that may take
/// the names that `taken` says: itself, or for a `cfg_attr`, the attributes
/// it gives there. False for a `cfg` that does not hold there, and for the
/// built-in `#[test]` where `test` does not; another attribute named `test`
/// holds, since what it writes is not known. One that does not parse, which
/// rustc refuses, holds.
fn give(meta: &syn::Meta, build: Build<'_>, taken: &Taken, given: &mut Vec<Given>) -> bool {
    if is_the_test_attribute(meta.path(), taken) {
        return build.holds(&test());
    }
    if let syn::Meta::List(list) = meta {
        if is_named(&list.path, "cfg") {
            return match list.parse_args::<Cfg>() {
                Ok(cfg) => build.holds(&cfg.0),
                Err(_) => true,
            };
        }
        if is_named(&list.path, "cfg_attr") {
            return match list.parse_args::<CfgAttr>() {
                Ok(cfg_attr) if build.holds(&cfg_attr.predicate) => {
                    let kept = cfg_attr
                        .attributes
                        .iter()
                        .all(|meta| give(meta, build, taken, given));
                    // Without `test`, a build where its condition does not
                    // hold compiles the item, whatever `cfg` it gives.
                    kept || matches!(build, Build::OutsideTests)
                        && cfg_attr.predicate.outside_tests() != Some(true)
                }
                _ => true,
            };
        }
    }
    if is_named(meta.path(), "ignore") {
        given.push(Given::Ignore(string_of(meta)));
    } else if is_named(meta.path(), "path")
        && let Some(path) = string_of(meta)
    {
        given.push(Given::Path(path));
    }
    true
}

/// What the syntax of a Rust file says of its tests, in a build.
#[derive(Debug, Default)]
struct Read {
    /// The tests it ignores.
    tests: Vec<Ignored>,
    /// The modules it declares whose items are in files of their own.
    modules: Vec<Declaration>,
    /// Where its own `#![cfg]`s and `#![cfg_attr]`s keep what it holds.
    kept: Condition,
    /// The line of the first of them that the check cannot read, if one is
    /// ([`Predicate::Unread`]).
    unread: Option<usize>,
}

/// A module whose items are in a file of its own: `mod queue;`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Declaration {
    /// The inline modules around it in its file, outermost first.
    within: Vec<Inline>,
    /// Its name, as Rust compares it ([`name_of`]): `match` for `mod
    /// r#match;`, which rustc reads from match.rs, and `Kelvin` for `mod
    /// \u{212a}elvin;`, which rustc 1.97.0 reads from Kelvin.rs.
    name: String,
    /// Its name as written, `r#match`, as `cargo test -- --list` names the
    /// tests in it.
    written: String,
    /// The line of its `mod`.
    line: usize,
    /// Where its `cfg`s and `cfg_attr`s keep it.
    kept: Condition,
    /// Where rustc may read it from: in a build, the file that its first
    /// `#[path]` names, or its usual place, `queue.rs` or `queue/mod.rs`;
    /// in any build, or any without `test`, each of them that some such
    /// build may give it.
    places: Vec<Place>,
}

/// A place that rustc may read a module from, or, for an inline module,
/// the directory that holds the files of the modules it declares.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    /// The file, or the directory, that a `#[path]` names; `None` for the
    /// place named after the module, which rustc names after its name's
    /// NFC.
    path: Option<String>,
    /// Where rustc reads the module from there, among the builds that keep
    /// it, in any build without `test`: where the `cfg_attr` that gives its
    /// `#[path]` holds and none that gives an earlier one does, or where
    /// none gives one, for the place named after it. Every build in
    /// another.
    condition: Condition,
}

/// An inline module, `mod tests { … }`, and the directories, in the one
/// around it, that hold the files of the modules it declares: the one that
/// its `#[path]` names, or the one named after it, or in any build each
/// that it can be.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Inline {
    /// Its name, as Rust compares it ([`name_of`]): `match` for `mod
    /// r#match { … }`.
    name: String,
    /// Its name as written, `r#match`, as `cargo test -- --list` names the
    /// tests in it.
    written: String,
    /// Where its `cfg`s and `cfg_attr`s keep it.
    kept: Condition,
    directories: Vec<Place>,
}

/// Where rustc may read a module whose attributes are `attrs`, which give
/// `given` in `build`, from, or the files of the modules that an inline one
/// declares: in a build, the first `#[path]` it is given, or its usual
/// place; in any build, each `#[path]` that a `cfg_attr` may give, and its
/// usual place unless it has a `#[path]` of its own, which every build
/// gives it. Without `test`, each with the builds that read it from there:
/// rustc 1.97.0 read the first `#[path]` given, in the order they are
/// written, after `cfg_attr`s gave theirs.
fn places(attrs: &[syn::Attribute], given: &[Given], build: Build<'_>) -> Vec<Place> {
    let anywhere = |path: Option<String>| Place {
        path,
        condition: Condition::everywhere(),
    };
    let own = attrs.iter().any(|attr| is_named(attr.path(), "path"));
    match build {
        Build::Any => paths(given)
            .into_iter()
            .map(Some)
            .chain((!own).then_some(None))
            .map(anywhere)
            .collect(),
        Build::Of(_) => vec![anywhere(paths(given).into_iter().next())],
        Build::OutsideTests => {
            let mut places = Vec::new();
            // That no `#[path]` before was given.
            let mut before = Vec::new();
            for (path, predicate) in path_attributes(attrs) {
                if predicate.outside_tests() != Some(false) {
                    let mut condition = before.clone();
                    condition.push(predicate.clone());
                    places.push(Place {
                        path: Some(path),
                        condition: Condition(Predicate::All(condition)),
                    });
                }
                before.push(Predicate::Not(Box::new(predicate)));
            }
            if !own {
                places.push(Place {
                    path: None,
                    condition: Condition(Predicate::All(before)),
                });
            }
            places
        }
    }
}

/// The `#[path]`s among `attrs`, in order, each with where it is given:
/// everywhere for a `#[path]` of its own, and where each `cfg_attr` around
/// it holds for one that they give. One whose `cfg_attr` does not parse,
/// which rustc refuses, is not given.
fn path_attributes(attrs: &[syn::Attribute]) -> Vec<(String, Predicate)> {
    fn add(meta: &syn::Meta, around: &[Predicate], found: &mut Vec<(String, Predicate)>) {
        if is_named(meta.path(), "path") {
            if let Some(path) = string_of(meta) {
                found.push((path, Predicate::All(around.to_vec())));
            }
        } else if is_named(meta.path(), "cfg_attr")
            && let syn::Meta::List(list) = meta
            && let Ok(cfg_attr) = list.parse_args::<CfgAttr>()
        {
            let mut around = around.to_vec();
            around.push(cfg_attr.predicate);
            for meta in &cfg_attr.attributes {
                add(meta, &around, found);
            }
        }
    }
    let mut found = Vec::new();
    for attr in attrs {
        add(&attr.meta, &[], &mut found);
    }
    found
}

/// `contents`, read as a Rust file in `build`: `None` when it, or a call of
/// `kernel::contract_tests!` in it, does not parse. A file that its own
/// `#![cfg]` leaves out holds nothing there. `#[test]` is read as the
/// built-in one whatever the crate takes ([`Taken`]): a `mod` that another
/// attribute of that name marks holds no file that rustc reads, since it
/// refuses a module of a file of its own in an attribute's input (E0658),
/// and the built-in one on a module.
fn read(contents: &str, build: Build<'_>) -> Option<Read> {
    let file = syn::parse_file(contents).ok()?;
    let mut read = Read {
        kept: Condition::of(&file.attrs, &Taken::default()),
        unread: file
            .attrs
            .iter()
            .find(|attr| keeps(&attr.meta, &Taken::default(), Kept::Known).unread())
            .map(|attr| attr.pound_token.span.start().line),
        ..Read::default()
    };
    if attributes_in(&file.attrs, build, &Taken::default()).is_none() {
        return Some(read);
    }
    collect(&file.items, build, &mut Vec::new(), &mut read).then_some(read)
}

/// Adds to `read` what `items`, inside the inline modules `within`, ignore
/// and declare in `build`. False when a call of `kernel::contract_tests!`
/// does not parse.
fn collect(
    items: &[syn::Item],
    build: Build<'_>,
    within: &mut Vec<Inline>,
    read: &mut Read,
) -> bool {
    for item in items {
        match item {
            syn::Item::Mod(module) => {
                let Some(attrs) = attributes_in(&module.attrs, build, &Taken::default()) else {
                    continue;
                };
                // rustc reads `mod r#match;` from match.rs: `r#match` is
                // `match`, and `mod \u{212a}elvin;` from Kelvin.rs. Its
                // libtest still names a test in it `r#match::…`, as written.
                let name = name_of(&module.ident);
                let written = module.ident.to_string();
                let places = places(&module.attrs, &attrs, build);
                let kept = Condition::of(&module.attrs, &Taken::default());
                match &module.content {
                    Some((_, items)) => {
                        within.push(Inline {
                            name,
                            written,
                            kept,
                            directories: places,
                        });
                        let parsed = collect(items, build, within, read);
                        within.pop();
                        if !parsed {
                            return false;
                        }
                    }
                    None => {
                        read.modules.push(Declaration {
                            within: within.clone(),
                            name,
                            written,
                            line: module.mod_token.span.start().line,
                            kept,
                            places,
                        });
                    }
                }
            }
            syn::Item::Fn(function) => {
                let Some(attrs) = attributes_in(&function.attrs, build, &Taken::default()) else {
                    continue;
                };
                if let Some(reason) = ignore_reason(&attrs) {
                    let mut path = written(within);
                    path.push(function.sig.ident.to_string());
                    read.tests.push(Ignored { path, reason });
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
                if attributes_in(&item.attrs, build, &Taken::default()).is_none() {
                    continue;
                }
                let Ok(contract) = item.mac.parse_body::<ContractTests>() else {
                    return false;
                };
                for adapter in &contract.adapters {
                    // The macro gives each check its adapter's attributes.
                    let Some(attrs) = attributes_in(&adapter.attrs, build, &Taken::default())
                    else {
                        continue;
                    };
                    let Some(reason) = ignore_reason(&attrs) else {
                        continue;
                    };
                    for check in &contract.checks {
                        let mut path = written(within);
                        path.push(adapter.name.to_string());
                        path.push(check.to_string());
                        read.tests.push(Ignored {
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

/// The names of the modules `within`.
fn names(within: &[Inline]) -> Vec<String> {
    within.iter().map(|inline| inline.name.clone()).collect()
}

/// The names of `within` as written, as a test's name has them.
fn written(within: &[Inline]) -> Vec<String> {
    within.iter().map(|inline| inline.written.clone()).collect()
}

/// Whether `attrs` ignore a test: `None` when they do not, and otherwise the
/// reason they give, if any.
fn ignore_reason(attrs: &[Given]) -> Option<Option<String>> {
    attrs.iter().find_map(|attr| match attr {
        Given::Ignore(reason) => Some(reason.clone()),
        Given::Path(_) => None,
    })
}

/// The files, or the directories, that the `#[path = "…"]`s among `attrs`
/// name, in order.
fn paths(attrs: &[Given]) -> Vec<String> {
    attrs
        .iter()
        .filter_map(|attr| match attr {
            Given::Path(path) => Some(path.clone()),
            Given::Ignore(_) => None,
        })
        .collect()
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
    // Most files hold neither that attribute nor a reason, and to read the
    // syntax of each of them takes seconds.
    let reasons = INTEGRATIONS.iter().map(|integration| integration.reason);
    if !["ignore"]
        .into_iter()
        .chain(reasons)
        .any(|text| contents.contains(text))
    {
        return BTreeSet::new();
    }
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
    /// The modules that each of `files` is, by the names of the modules from
    /// the one its modules start from: `[]` for that file, `["queue"]` for
    /// the file of its `mod queue;`. A file that two `mod`s bring in, as
    /// a `#[path]` can, is each of them, in the order they are read.
    pub modules: BTreeMap<PathBuf, Vec<Vec<String>>>,
    /// The modules that the build compiles, where rustc reads them from a
    /// file that is not there, or from one that the walk cannot name, or
    /// does not try ([`Missing::many`]), or has yet to read where it stops
    /// ([`Missing::stopped`]). In any build, only the last two, and those
    /// whose path goes up out of a symbolic link ([`Missing::linked`]): each
    /// other place it looks in is one that a build may give.
    pub missing: BTreeSet<Missing>,
}

/// A module that a build compiles, as [`declared`] reads it, whose file is
/// not where rustc reads it from, which fails the build (E0583), or whose
/// file the walk cannot name, does not try to, or has yet to read where it
/// stops.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Missing {
    /// The file that declares it.
    pub file: PathBuf,
    /// The line of its `mod` there.
    pub line: usize,
    /// Its name, after the inline modules around it in its file, as written:
    /// `inline::missing`.
    pub module: String,
    /// Where rustc reads it from, as `queue.rs` or `queue/mod.rs`, in a
    /// build that compiles it, as rustc joins the path, `..` and all, where
    /// it is [`Self::linked`]. Empty where its name, or that of an inline
    /// module around it that names the directory it is in, is not all
    /// ASCII: rustc names the file after the name's normalization, NFC,
    /// which the walk does not do, so it cannot tell which file that is;
    /// and where it is [`Self::many`].
    pub looked: Vec<PathBuf>,
    /// Whether the walk tries none of the places that rustc may read it
    /// from, in some build, since there are more than [`PLACES`] of them:
    /// it does not read the module, in any build, nor tell which file a
    /// build reads it from.
    pub many: bool,
    /// Whether a `..` of the path that rustc reads it from goes up out of a
    /// directory that is a symbolic link: the OS, and so rustc, goes up from
    /// where the link leads, which the walk does not follow, so it does not
    /// read the module, nor tell which file that is ([`Files::link`]).
    pub linked: bool,
    /// Whether a `cfg` or a `cfg_attr` that the walk cannot read is on its
    /// `mod`, on an inline module around it or, as the file's own `#![cfg]`
    /// or `#![cfg_attr]`, on the file that holds it, which is then the
    /// module, from the line of that attribute ([`Predicate::Unread`]):
    /// without `test`, it cannot tell whether a build compiles the module,
    /// nor which file it reads it from, and it reads none, where the `cfg`s
    /// that it reads do not leave the module out of every such build.
    pub unread: bool,
    /// Whether the walk stopped before it read the module from each place
    /// that a build may read it from, past [`READS`] read again: it does not
    /// tell which file a build reads it from, nor read the modules in it.
    pub stopped: bool,
}

/// The files that [`declared`] reads, by their paths from the workspace's
/// root. The checks read them from the disk, through [`Disk`]; in tests, a
/// closure that gives a file's contents is one too, with no symbolic link.
pub trait Files {
    /// A file's contents: `None` when there is no such file.
    fn read(&self, path: &Path) -> Option<String>;

    /// Whether `path` is a symbolic link, out of which a `..` goes up from
    /// where the link leads, as the OS reads it, not from the directory that
    /// holds the link.
    fn link(&self, path: &Path) -> bool;
}

/// The files under a directory, the workspace's root, as the OS opens them.
#[derive(Debug, Clone, Copy)]
pub struct Disk<'a>(pub &'a Path);

impl Files for Disk<'_> {
    fn read(&self, path: &Path) -> Option<String> {
        fs::read_to_string(self.0.join(path)).ok()
    }

    fn link(&self, path: &Path) -> bool {
        self.0.join(path).is_symlink()
    }
}

#[cfg(test)]
impl<F: Fn(&Path) -> Option<String>> Files for F {
    fn read(&self, path: &Path) -> Option<String> {
        self(path)
    }

    fn link(&self, _: &Path) -> bool {
        false
    }
}

/// The ignored tests of one test binary in `build`, as its files declare
/// them, and the files they are in. `root` is the file its modules start
/// from, such as `src/lib.rs` or `tests/contract.rs`, relative to the
/// workspace root. Each `mod` it declares is read from the file that rustc
/// reads it from, the one its `#[path]` names included, and so on down, so
/// each test has the path that its module's declaration gives it, wherever
/// its file is. In a build, what a `cfg` leaves out is not read, and a
/// `cfg_attr` gives what it gives there. `files` gives each file's contents,
/// and tells which of the directories on their way are symbolic links. It
/// parses each file once, and stops past [`READS`] read again, but in one
/// build ([`Missing::stopped`]).
pub fn declared(root: &Path, build: Build<'_>, files: impl Files) -> Declarations {
    let mut walk = Walk {
        files: &files,
        build,
        found: Declarations::default(),
        open: Vec::new(),
        parsed: BTreeMap::new(),
        reads: 0,
    };
    // A crate's root file is a `mod.rs`: its modules are beside it.
    walk.file(
        root,
        Vec::new(),
        Vec::new(),
        None,
        &Condition::everywhere(),
        1,
    );
    walk.found
}

/// A test binary's modules, as [`declared`] reads them.
struct Walk<'a> {
    files: &'a dyn Files,
    build: Build<'a>,
    found: Declarations,
    /// The files being read, outermost first. One that a `#[path]` makes a
    /// module of itself, which rustc refuses unless a `cfg` leaves the
    /// module out, is not read again.
    open: Vec<PathBuf>,
    /// Each file that the walk has looked for, as [`read`] reads it, once:
    /// `None` where there is no such file, and `Some(None)` where its syntax
    /// cannot be read.
    parsed: BTreeMap<PathBuf, Option<Option<Rc<Read>>>>,
    /// How much it has read again: each file, and each `mod` in it
    /// ([`READS`]).
    reads: usize,
}

impl Walk<'_> {
    /// Reads `file`, the module `modules`, which its tests' names write as
    /// `listed`, in the builds where `condition` holds. False when there is
    /// no such file. `own` is the name of its module, for a file named after
    /// it, as rustc reads `queue.rs` for `mod queue;`, and `None` for a file
    /// that rustc reads as a `mod.rs`, such as one that a `#[path]` names.
    /// The modules it declares, `mod x;`, are `x.rs` or `x/mod.rs` beside it,
    /// or in the directory named `own` beside it, where it has one. `count`
    /// is how many places the `mod`s on its way from the root, and the
    /// inline modules around them, may give it, each the product of those
    /// that the one before gives and its own ([`Self::places`]). Past
    /// [`READS`] read again, it reads no more, and has each module that it
    /// has yet to read missing ([`Missing::stopped`]).
    fn file(
        &mut self,
        file: &Path,
        modules: Vec<String>,
        listed: Vec<String>,
        own: Option<String>,
        condition: &Condition,
        count: usize,
    ) -> bool {
        if self.open.iter().any(|open| open == file) {
            return true;
        }
        let again = self.parsed.contains_key(file);
        let Some(parsed) = self.parsed(file) else {
            return false;
        };
        if again {
            self.reads += 1 + parsed.as_ref().map_or(0, |read| read.modules.len());
        }
        if !self.found.files.iter().any(|found| found == file) {
            self.found.files.push(file.to_path_buf());
        }
        let module_paths = self.found.modules.entry(file.to_path_buf()).or_default();
        if !module_paths.contains(&modules) {
            module_paths.push(modules.clone());
        }
        let Some(read) = parsed else {
            self.found.unread.push(file.to_path_buf());
            return true;
        };
        self.found
            .tests
            .extend(read.tests.iter().map(|test| Declared {
                file: file.to_path_buf(),
                path: listed.iter().chain(&test.path).cloned().collect(),
                reason: test.reason.clone(),
            }));
        let condition = condition.and(&read.kept);
        // Without `test`, a file whose own `#![cfg]` or `#![cfg_attr]` the
        // walk cannot read may be compiled, or not: it reads none of its
        // modules, and has the file's own missing.
        if let (Build::OutsideTests, Some(line)) = (self.build, read.unread) {
            if condition.possible() {
                self.found.missing.insert(Missing {
                    file: file.to_path_buf(),
                    line,
                    module: if listed.is_empty() {
                        "crate".to_owned()
                    } else {
                        listed.join("::")
                    },
                    looked: Vec::new(),
                    many: false,
                    linked: false,
                    unread: true,
                    stopped: false,
                });
            }
            return true;
        }
        self.open.push(file.to_path_buf());
        for module in &read.modules {
            let mut path = modules.clone();
            path.extend(names(&module.within));
            path.push(module.name.clone());
            let mut written_path = listed.clone();
            written_path.extend(written(&module.within));
            written_path.push(module.written.clone());
            let name = written(&module.within)
                .into_iter()
                .chain([module.written.clone()])
                .collect::<Vec<_>>()
                .join("::");
            let kept = module
                .within
                .iter()
                .fold(condition.and(&module.kept), |kept, inline| {
                    kept.and(&inline.kept)
                });
            // Without `test`, a `mod` under a `cfg` or a `cfg_attr` that the
            // walk cannot read, or in an inline module under one, may be
            // compiled, or read from another file: it reads none, and has
            // the module missing, unless a `cfg` that it reads leaves the
            // module out of every such build, as rustc then reads no other.
            if matches!(self.build, Build::OutsideTests) && kept.unread() {
                if kept.possible() {
                    self.found.missing.insert(Missing {
                        file: file.to_path_buf(),
                        line: module.line,
                        module: name,
                        looked: Vec::new(),
                        many: false,
                        linked: false,
                        unread: true,
                        stopped: false,
                    });
                }
                continue;
            }
            let Some(each) = self.places(file, own.as_deref(), &condition, module, count) else {
                // Past `PLACES`, the walk tries none, where a build may
                // compile the module, as each build in `Build::Any` may.
                let needed = match self.build {
                    Build::Any | Build::Of(_) => true,
                    Build::OutsideTests => kept.possible(),
                };
                if needed {
                    self.found.missing.insert(Missing {
                        file: file.to_path_buf(),
                        line: module.line,
                        module: name,
                        looked: Vec::new(),
                        many: true,
                        linked: false,
                        unread: false,
                        stopped: false,
                    });
                }
                continue;
            };
            // A file is read once, as the module, in each build that reads
            // it there, in the order the walk first finds it.
            let mut reads: Vec<(Source, Vec<Condition>)> = Vec::new();
            let mut index: BTreeMap<Source, usize> = BTreeMap::new();
            for place in each.iter().filter(|place| !place.linked) {
                let key = (place.file.clone(), place.own.clone());
                match index.get(&key).and_then(|at| reads.get_mut(*at)) {
                    Some((_, conditions)) => conditions.push(place.condition.clone()),
                    None => {
                        index.insert(key.clone(), reads.len());
                        reads.push((key, vec![place.condition.clone()]));
                    }
                }
            }
            let mut there = BTreeSet::new();
            // `each` holds a place for each of `count`'s, times those that
            // the module may have from the file, which `places` bounds.
            let count = count.saturating_mul(each.len());
            let mut stopped = false;
            for ((found, own), conditions) in reads {
                let condition = Condition::any(conditions);
                // Without `test`, a file that no such build reads the module
                // from, as the usual one of `#[cfg_attr(not(test), path =
                // "real.rs")] mod m;`, holds none of their items.
                if matches!(self.build, Build::OutsideTests) && !condition.possible() {
                    continue;
                }
                // Past `READS`, the walk reads no more, where a build may
                // read the module from the file. In one build, it reads
                // the modules that rustc does.
                if self.reads >= READS && !matches!(self.build, Build::Of(_)) {
                    stopped = true;
                    break;
                }
                let (path, written_path) = (path.clone(), written_path.clone());
                if self.file(&found, path, written_path, own, &condition, count) {
                    there.insert(found);
                }
            }
            if stopped {
                self.found.missing.insert(Missing {
                    file: file.to_path_buf(),
                    line: module.line,
                    module: name,
                    looked: Vec::new(),
                    many: false,
                    linked: false,
                    unread: false,
                    stopped: true,
                });
                continue;
            }
            for place in each {
                if place.named && there.contains(&place.file) {
                    continue;
                }
                // In any build, each place is one that a build may give, but
                // the walk cannot name the file of one whose path goes up
                // out of a symbolic link, which such a build reads.
                let needed = match self.build {
                    Build::Any => place.linked,
                    Build::Of(_) => true,
                    Build::OutsideTests => place.condition.possible(),
                };
                if !needed {
                    continue;
                }
                self.found.missing.insert(Missing {
                    file: file.to_path_buf(),
                    line: module.line,
                    module: name.clone(),
                    looked: if place.named || place.linked {
                        place.looked
                    } else {
                        Vec::new()
                    },
                    many: false,
                    linked: place.linked,
                    unread: false,
                    stopped: false,
                });
            }
        }
        self.open.pop();
        true
    }

    /// What [`read`] reads of `file`, which it reads once in a walk: `None`
    /// where there is no such file, and `Some(None)` where its syntax cannot
    /// be read.
    fn parsed(&mut self, file: &Path) -> Option<Option<Rc<Read>>> {
        if let Some(parsed) = self.parsed.get(file) {
            return parsed.clone();
        }
        let parsed = self
            .files
            .read(file)
            .map(|contents| read(&contents, self.build).map(Rc::new));
        self.parsed.insert(file.to_path_buf(), parsed.clone());
        parsed
    }

    /// Where rustc may read `module`, which `file` declares, from: each file,
    /// in the order the walk reads them, in the builds where `condition`
    /// holds. `own` is the name of `file`'s module, for a file named after
    /// it, and `count` the places that it may be read from ([`Self::file`]).
    /// `None` past [`PLACES`] places, of which it tries none: each place of
    /// `file`, and each inline module around the `mod`, multiplies them.
    fn places(
        &self,
        file: &Path,
        own: Option<&str>,
        condition: &Condition,
        module: &Declaration,
        count: usize,
    ) -> Option<Vec<Looked>> {
        let count = module
            .within
            .iter()
            .try_fold(module.places.len(), |count, inline| {
                count.checked_mul(inline.directories.len())
            })
            .and_then(|places| places.checked_mul(count));
        if count.is_none_or(|count| count > PLACES) {
            return None;
        }
        // Inside inline modules, a module's file is in their directories,
        // and so is a file that `#[path]` names. In any build, each of them
        // may be in several. Each with the builds that put it there, and
        // whether the walk can name it: rustc names a directory after its
        // inline module's name's NFC, which only an ASCII name is already.
        // As rustc 1.97.0 and 1.100.1 did, an inline module's `#[path]` is
        // joined to the directory of the file, or of the inline module
        // around it, and the directory named after the file's module, b/
        // for a/b.rs, comes in only before the first inline module without
        // a `#[path]`, or a `mod` outside them: in a/b.rs, the `mod inner;`
        // of `#[path = "x"] mod inline { … }` is a/x/inner.rs, and that of
        // `mod inline { … }` a/b/inline/inner.rs.
        let mut inners = vec![(parent(file), own, condition.clone(), true)];
        for inline in &module.within {
            inners = inners
                .iter()
                .flat_map(|(inner, own, condition, named)| {
                    inline.directories.iter().map(move |place| {
                        let mut directory = inner.clone();
                        let ascii = match &place.path {
                            Some(path) => {
                                directory.push(path);
                                true
                            }
                            None => {
                                directory.extend(*own);
                                directory.push(&inline.name);
                                inline.name.is_ascii()
                            }
                        };
                        (
                            directory,
                            None,
                            condition.and(&inline.kept).and(&place.condition),
                            *named && ascii,
                        )
                    })
                })
                .collect();
        }
        let mut each = Vec::new();
        for (inner, own, around, named) in inners {
            for place in &module.places {
                let condition = around.and(&module.kept).and(&place.condition);
                match &place.path {
                    Some(path) => {
                        // A file that `#[path]` names is joined to the same
                        // directory, beside this file outside inline
                        // modules. rustc reads it as a `mod.rs`: its modules
                        // are beside it.
                        let joined = inner.join(path);
                        let Some(found) = tidy(&joined, self.files) else {
                            each.push(Looked::linked(vec![joined], condition));
                            continue;
                        };
                        each.push(Looked {
                            file: found.clone(),
                            own: None,
                            condition,
                            named: module.within.is_empty() || named,
                            looked: vec![found],
                            linked: false,
                        });
                    }
                    None => {
                        let mut usual = inner.clone();
                        usual.extend(own);
                        let flat = usual.join(format!("{}.rs", module.name));
                        let nested = usual.join(&module.name).join("mod.rs");
                        let (Some(flat), Some(nested)) =
                            (tidy(&flat, self.files), tidy(&nested, self.files))
                        else {
                            each.push(Looked::linked(vec![flat, nested], condition));
                            continue;
                        };
                        let (found, own) = if self.files.read(&flat).is_some() {
                            (flat.clone(), Some(module.name.clone()))
                        } else {
                            (nested.clone(), None)
                        };
                        // rustc refuses to read a module whose name is not
                        // ASCII from the file named after it (E0754).
                        each.push(Looked {
                            file: found,
                            looked: vec![flat, nested],
                            own,
                            condition,
                            named: named && module.name.is_ascii(),
                            linked: false,
                        });
                    }
                }
            }
        }
        Some(each)
    }
}

/// A file that rustc may read a module from, as [`Walk::places`] finds it.
struct Looked {
    /// The file the walk reads, if it is there.
    file: PathBuf,
    /// The name of the module, where the file is named after it, as
    /// [`Walk::file`] takes it.
    own: Option<String>,
    /// The builds that read the module from there.
    condition: Condition,
    /// Whether the walk can name the file that rustc reads there.
    named: bool,
    /// The files that rustc looks for there.
    looked: Vec<PathBuf>,
    /// Whether a `..` of its path goes up out of a symbolic link, from where
    /// the link leads, so that the walk cannot name the file: it reads none
    /// there ([`Missing::linked`]).
    linked: bool,
}

impl Looked {
    /// A place whose path goes up out of a symbolic link: `looked`, as rustc
    /// joins it, `..` and all.
    fn linked(looked: Vec<PathBuf>, condition: Condition) -> Self {
        Self {
            file: looked.first().cloned().unwrap_or_default(),
            own: None,
            condition,
            named: false,
            looked,
            linked: true,
        }
    }
}

/// A file that the walk reads a module from, and the name of the module
/// where the file is named after it: a [`Looked`]'s `file` and `own`.
type Source = (PathBuf, Option<String>);

/// The directory that holds `path`.
fn parent(path: &Path) -> PathBuf {
    path.parent().unwrap_or(Path::new("")).to_path_buf()
}

/// `path` without `.`, nor a `..` that a directory before it cancels, as
/// the OS reads it: `None` where a `..` goes up out of a directory that
/// `files` says is a symbolic link, as the OS does from where the link
/// leads, not from the directory that holds it, which the walk does not
/// follow. So `src/link/../real.rs` is not `src/real.rs` where src/link is a
/// link to ../elsewhere/inner: rustc reads elsewhere/real.rs there.
fn tidy(path: &Path, files: &dyn Files) -> Option<PathBuf> {
    let mut tidy = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(tidy.components().next_back(), Some(Component::Normal(_))) =>
            {
                if files.link(&tidy) {
                    return None;
                }
                tidy.pop();
            }
            other => tidy.push(other),
        }
    }
    Some(tidy)
}

/// The files that the workspace's test binaries start from, relative to
/// `root`, as `cargo metadata` lists its packages' targets: each library,
/// binary, test, benchmark and example, and no build script.
pub fn test_roots(root: &Path) -> Result<Vec<PathBuf>, String> {
    let metadata = crate::metadata::cargo_metadata(root)?;
    Ok(metadata
        .packages
        .iter()
        .flat_map(|package| &package.targets)
        .filter(|target| !target.kind.iter().any(|kind| kind == "custom-build"))
        .map(|target| {
            target
                .src_path
                .strip_prefix(&metadata.workspace_root)
                .unwrap_or(&target.src_path)
                .to_path_buf()
        })
        .collect())
}

/// The integrations whose tests are built from each file of the workspace's
/// test binaries, in any build: those that each binary whose modules include
/// the file holds. A helper of the binary's tests gives `binary`, wherever
/// it is.
pub fn built_from(root: &Path) -> Result<BTreeMap<PathBuf, BTreeSet<&'static str>>, String> {
    built_from_roots(&test_roots(root)?, Disk(root))
}

/// What [`built_from`] gives for the test binaries whose modules start from
/// `roots`, with `files` giving their files. An error where the walk does
/// not tell which files a module may be read from ([`Missing::many`],
/// [`Missing::stopped`]), which a change to any of them may call for, or
/// which file it is read from ([`Missing::linked`]).
fn built_from_roots(
    roots: &[PathBuf],
    files: impl Files + Copy,
) -> Result<BTreeMap<PathBuf, BTreeSet<&'static str>>, String> {
    let mut built: BTreeMap<PathBuf, BTreeSet<&'static str>> = BTreeMap::new();
    for root in roots {
        let declarations = declared(root, Build::Any, files);
        if let Some(linked) = declarations.missing.iter().find(|missing| missing.linked) {
            let looked: Vec<String> = linked
                .looked
                .iter()
                .map(|path| affected::printable(path))
                .collect();
            return Err(format!(
                "{file}:{line}: rustc reads the module `{module}` from {looked}, whose `..` goes \
                 up out of a symbolic link: the OS, and so rustc, goes up from the directory that \
                 the link leads to, which xtask does not follow, so it cannot tell which file the \
                 tests of {root} are built from there, nor which integrations a change calls for. \
                 Write the `#[path]` of the module, and those of the inline modules around it, \
                 without a `..` after a symbolic link.",
                file = affected::printable(&linked.file),
                line = linked.line,
                module = linked.module,
                looked = looked.join(" or "),
                root = affected::printable(root),
            ));
        }
        if let Some(many) = declarations.missing.iter().find(|missing| missing.many) {
            return Err(format!(
                "{file}:{line}: the `cfg_attr`s of the module `{module}`, of the inline modules \
                 around it and of the `mod`s on its way from the root may give it more than \
                 {PLACES} places to be read from, as each of them multiplies the places of the \
                 modules inside it, of which xtask tries none, so it cannot tell which files the \
                 tests of {root} are built from, nor which integrations a change calls for. Give \
                 them fewer `#[cfg_attr(…, path = …)]`s, or declare the module outside the inline \
                 modules.",
                file = affected::printable(&many.file),
                line = many.line,
                module = many.module,
                root = affected::printable(root),
            ));
        }
        if let Some(stopped) = declarations.missing.iter().find(|missing| missing.stopped) {
            return Err(format!(
                "{file}:{line}: xtask stops reading the modules of the tests of {root} at the \
                 module `{module}`, so it cannot tell which files the tests are built from, nor \
                 which integrations a change calls for: it reads a file once for each module \
                 that it may be and each way down to it that the `cfg_attr`s of the `mod`s on its \
                 way may give, and stops past {READS} files and `mod`s read again, as modules \
                 beside each other here may be read from the same files, each of which declares \
                 more, so that the ways multiply. Give the `mod`s fewer `#[cfg_attr(…, path = \
                 …)]`s, or modules that do not share their files.",
                file = affected::printable(&stopped.file),
                line = stopped.line,
                module = stopped.module,
                root = affected::printable(root),
            ));
        }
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
            if let Some(contents) = files.read(file) {
                held.extend(held_in(&contents));
            }
        }
        for file in declarations.files {
            built.entry(file).or_default().extend(held.iter().copied());
        }
    }
    Ok(built)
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
    let output = crate::cargo(root)
        .args([
            "test",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ])
        .args(options)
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
        let declarations = declared(file, Build::Of(&configuration), Disk(root));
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
    built: &BTreeMap<PathBuf, BTreeSet<&'static str>>,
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
        let listed = listing(path);
        if listed.is_empty() && calls_for_every_integration(path) {
            return Selection::everywhere();
        }

        // The packages whose tests the change can reach: those built from
        // the code, the package of the tests, or, for a file outside every
        // package, such as a service's settings, all of them.
        let reached: BTreeSet<&str> = match owner {
            Owner::Code(name) => affected::reached_from(packages, BTreeSet::from([name])),
            Owner::Instructions(name) | Owner::Switches(name) | Owner::Tests(name) => {
                BTreeSet::from([name])
            }
            // No test reads one.
            Owner::Journey => BTreeSet::new(),
            Owner::Everything | Owner::Image | Owner::Fuzzing | Owner::Nothing => packages
                .iter()
                .map(|package| package.name.as_str())
                .collect(),
        };
        // The integrations whose tests the file holds.
        let holds = if path.extension().is_some_and(|extension| extension == "rs") {
            contents(path)
                .map(|contents| held_in(&contents))
                .unwrap_or_default()
        } else {
            BTreeSet::new()
        };
        let called = if listed.is_empty() {
            let mut called = holds.clone();
            // Code that no integration lists, whether or not it holds a
            // test, and a file of tests that holds none, such as one of
            // helpers: every integration whose tests are built from it, of
            // those that follow code.
            let helper =
                called.is_empty() && matches!(owner, Owner::Instructions(_) | Owner::Tests(_));
            if matches!(owner, Owner::Code(_)) || helper {
                called.extend(
                    reached
                        .iter()
                        .flat_map(|name| held_in_package(name))
                        .filter(|name| {
                            named(name).is_some_and(|integration| integration.follows_code)
                        }),
                );
            }
            // A helper calls for the tests of each test binary that declares
            // it too, the binary's included: it can change them alone.
            if helper {
                called.extend(built.get(path).into_iter().flatten().copied());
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
        // The tests that the file holds, in its own package, whoever lists
        // it: the binary lists `platform`'s resources, which hold Postgres's
        // and Redis's tests (ADR 0160). Only a Rust file holds a test, so
        // agents' instructions are left out.
        if let Owner::Code(name) | Owner::Tests(name) = owner {
            let here: BTreeSet<&'static str> = held_in_package(name)
                .intersection(&holds)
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

/// The integration tests that a change to the files `changed` of the workspace
/// at `root` calls for, whose packages are `packages`.
pub fn called_for(
    root: &Path,
    packages: &[Package],
    changed: &[PathBuf],
) -> Result<Selection, String> {
    let held = held_by(root, packages)?;
    let built = built_from(root)?;
    Ok(select(packages, changed, &held, &built, |path| {
        fs::read_to_string(root.join(path)).ok()
    }))
}

/// The integrations whose tests each package holds, from what its Rust
/// files hold.
pub fn held_by(
    root: &Path,
    packages: &[Package],
) -> Result<BTreeMap<String, BTreeSet<&'static str>>, String> {
    let mut held: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    for path in rust_files(root)? {
        // The tests that a new project starts with are built there, not here.
        if path.starts_with(NEW_PROJECT) {
            continue;
        }
        let (Owner::Code(name) | Owner::Tests(name) | Owner::Instructions(name)) =
            affected::owner(packages, &path)
        else {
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

/// The ignored tests that no integration holds, in the files of those of
/// `packages` whose names are in `of`: each with its file, and its path there.
/// Here each test names one ([`check`]); a project may have services of its
/// own.
pub fn of_none(
    root: &Path,
    packages: &[Package],
    of: &BTreeSet<String>,
) -> Result<Vec<(PathBuf, String)>, String> {
    let mut found = Vec::new();
    for path in rust_files(root)? {
        let (Owner::Code(name) | Owner::Tests(name)) = affected::owner(packages, &path) else {
            continue;
        };
        if !of.contains(name) {
            continue;
        }
        let Ok(contents) = fs::read_to_string(root.join(&path)) else {
            continue;
        };
        // Most files say no such word, and reading the syntax of each takes
        // seconds.
        if !contents.contains("ignore") {
            continue;
        }
        let of_none = ignored_in(&contents).into_iter().flatten().filter(|test| {
            let reason = test.reason.as_deref();
            reason.and_then(by_reason).is_none()
        });
        found.extend(of_none.map(|test| (path.clone(), test.path.join("::"))));
    }
    Ok(found)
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
                "framework",
                "framework",
                &[
                    "platform",
                    "users-infrastructure",
                    "jobs-application",
                    "jobs-infrastructure",
                    "files-infrastructure",
                ],
            ),
            package("server", "server", &["framework"]),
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
    fn built() -> BTreeMap<PathBuf, BTreeSet<&'static str>> {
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
        .map(|(path, built)| (PathBuf::from(path), built.iter().copied().collect()))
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
    fn a_package_holds_the_tests_that_are_built_in_it() {
        let fixture = crate::Fixture::new();
        affected::git(&fixture.0, &["init", "--quiet"]).expect("a repository");
        let test = format!("{}\nfn lists() {{}}\n", ignored("needs DATABASE_URL"));
        let packages = [package("cargo-bento", "cargo-bento", &[])];
        let held = |path: &str| {
            fixture.write(path, &test);
            held_by(&fixture.0, &packages).expect("the fixture can be read")
        };
        assert_eq!(
            held("cargo-bento/template/server/tests/api/queries.rs"),
            BTreeMap::new(),
            "a new project's, which no build here has"
        );
        assert_eq!(
            held("cargo-bento/tests/new.rs"),
            BTreeMap::from([("cargo-bento".to_owned(), BTreeSet::from(["postgres"]))])
        );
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
    fn the_binary_runs_for_its_own_files_alone() {
        for path in [
            "framework/src/commands.rs",
            "server/src/main.rs",
            "server/tests/support/database.rs",
            "shared/platform/src/config.rs",
            "shared/platform/src/switches.rs",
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
            changing(&["framework/src/bridges/identity.rs"])
                .names
                .is_empty(),
            "a bridge translates between modules: its tests need no service"
        );
        assert!(changing(&["framework/src/bridges.rs"]).names.is_empty());
        assert!(
            changing(&["app.toml"]).names.is_empty(),
            "the test that reads the project's switches needs no service"
        );
        assert!(
            !changing(&["modules/users/domain/src/user.rs"])
                .names
                .contains("binary")
        );
    }

    /// How many queries a list makes is also how its module is plugged in
    /// (ADR 0235), so a change to that alone runs what counts them.
    #[test]
    fn what_plugs_the_modules_in_runs_postgres_too() {
        let mut held = held();
        let server = held.entry("server".to_owned()).or_default();
        server.insert("postgres");
        for path in ["framework/src/modules.rs", "server/src/orders.rs"] {
            let changed = [PathBuf::from(path)];
            let selection = select(&workspace(), &changed, &held, &built(), |_| None);
            let both = run(&["server"], &["binary", "postgres"]);
            assert_eq!(selection.runs, [both], "{path}");
        }
    }

    #[test]
    fn a_listed_file_calls_for_the_tests_that_it_holds_in_its_own_package() {
        // As in this workspace: `platform` holds Postgres's tests, in its
        // resources, which the binary lists, and `server` holds Postgres's
        // too, such as those of `read_your_writes.rs` (#447).
        let mut held = held();
        for package in ["platform", "server"] {
            held.entry(package.to_owned())
                .or_default()
                .insert("postgres");
        }
        let select_holding = |path: &str, contents: String| {
            select(
                &workspace(),
                &[PathBuf::from(path)],
                &held,
                &built(),
                |_| Some(contents.clone()),
            )
        };
        let resources = select_holding(
            "shared/platform/src/resources.rs",
            format!(
                "pub fn keep() {{}}\n\n#[cfg(test)]\nmod tests {{\n    mod postgres {{\n        \
                 #[test]\n        {}\n        fn keeps() {{}}\n    }}\n    mod redis {{\n        \
                 #[test]\n        {}\n        fn pings() {{}}\n    }}\n}}\n",
                ignored("needs DATABASE_URL"),
                ignored("needs Valkey or Redis on localhost:6379"),
            ),
        );
        assert_eq!(names(&resources), ["binary", "postgres", "redis"]);
        assert_eq!(
            resources.runs,
            [
                run(&["server"], &["binary"]),
                run(&["platform"], &["postgres", "redis"]),
            ],
            "the binary's tests where they are, and the file's own in its package alone: not \
             the Postgres tests of every package built from it"
        );

        let adapter = select_holding(
            "modules/jobs/infrastructure/src/rabbitmq.rs",
            format!(
                "pub struct Queue;\n\n#[cfg(test)]\nmod tests {{\n    mod rabbitmq {{\n        \
                 #[test]\n        {}\n        fn claims() {{}}\n    }}\n}}\n",
                ignored("needs RabbitMQ on localhost:5672 (docker compose up -d)"),
            ),
        );
        assert_eq!(
            adapter.runs,
            [run(&["jobs-infrastructure"], &["rabbitmq"])],
            "a listed file that holds only the tests of an integration that lists it calls for \
             what it did"
        );

        let helper = select_holding(
            "server/tests/support/database.rs",
            format!(
                "pub fn connect() {{}}\n\nmod postgres {{\n    #[test]\n    {}\n    \
                 fn connects() {{}}\n}}\n",
                ignored("needs DATABASE_URL"),
            ),
        );
        assert_eq!(
            helper.runs,
            [run(&["server"], &["binary", "postgres"])],
            "a file of tests that the binary lists runs the binary's tests, and those that it \
             holds"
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
            changing(&[
                "README.md",
                "docs/testing.md",
                "framework/UPGRADE.md",
                "Dockerfile"
            ]),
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
    fn what_two_releases_share_calls_for_an_upgrade() {
        let mut held = held();
        held.insert("server".to_owned(), BTreeSet::from(["binary", "upgrade"]));
        let changing = |path: &str| {
            let path = [PathBuf::from(path)];
            select(
                &workspace(),
                &path,
                &held,
                &built(),
                |_| Some(String::new()),
            )
        };
        let migration = changing("modules/users/infrastructure/migrations/20261201000000_a.sql");
        assert_eq!(names(&migration), ["postgres", "upgrade"]);
        assert_eq!(
            migration.runs,
            [run(
                &["server", "users-infrastructure"],
                &["postgres", "upgrade"]
            )]
        );
        assert_eq!(
            migration.services().into_iter().collect::<Vec<_>>(),
            ["postgres", "valkey"]
        );
        let cache = changing("shared/platform/src/cache.rs");
        assert_eq!(names(&cache), ["redis", "upgrade"]);
        let domain = changing("modules/users/domain/src/user.rs");
        assert_eq!(names(&domain), ["postgres"], "it follows no code");
        assert_eq!(changing("docs/testing.md"), Selection::default());

        // A file that it lists alone would call for no adapter's tests.
        let (upgrade, others): (Vec<&Integration>, Vec<_>) =
            INTEGRATIONS.iter().partition(|one| one.name == "upgrade");
        for file in upgrade[0].files {
            let listed = others.iter().any(|other| other.files.contains(file));
            assert!(
                listed,
                "{file}: list it under the integration of its adapter too"
            );
        }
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
            "integrations=binary postgres rabbitmq redis s3 sqs upgrade\n\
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
                .commands("bento")
                .as_deref(),
            Some(
                "docker compose up -d --wait rabbitmq &&\n  \
                 cargo test -p jobs-infrastructure -- --ignored rabbitmq::"
            )
        );
        assert_eq!(
            Selection::everywhere().commands("bento").as_deref(),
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
            .commands("bento")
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
        assert_eq!(Selection::default().commands("bento"), None);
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
            let commands = selection.commands("bento").expect("tests to run");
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
            attributes_in(&function.attrs, build, &Taken::default())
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
    fn a_cfg_with_a_comma_after_it_is_read_as_rustc_reads_it() {
        // The review of 8cbc343: rustc 1.97.0 and 1.100.1 read a comma after
        // a `cfg`'s predicate, and after each operand of `all`, `any` and
        // `not`, as `#[cfg(not(test),)]` for `#[cfg(not(test))]`, and one
        // after a `cfg_attr`'s attributes, or in place of them, as
        // `#[cfg_attr(unix,)]`, which gives none. The check took a comma
        // after the predicate for a `cfg` that does not parse, kept in no
        // build without `test`.
        let attrs = |attributes: &str| -> Vec<syn::Attribute> {
            let function: syn::ItemFn = syn::parse_str(&format!("{attributes}\nfn f() {{}}"))
                .expect("the attributes are a function's");
            function.attrs
        };
        let builds: Vec<Configuration> = [
            &[][..],
            &["p"],
            &["a"],
            &["a", "b"],
            &["p", "a", "b"],
            &["test"],
            &["test", "p", "feature=\"x\""],
        ]
        .iter()
        .map(|lines| Configuration::from_lines(lines.iter().copied()))
        .collect();
        let taken = Taken::default();
        for (with, without) in [
            ("#[cfg(p,)]", "#[cfg(p)]"),
            ("#[cfg(not(p,))]", "#[cfg(not(p))]"),
            ("#[cfg(not(p),)]", "#[cfg(not(p))]"),
            ("#[cfg(all(a, b,),)]", "#[cfg(all(a, b))]"),
            ("#[cfg(any(),)]", "#[cfg(any())]"),
            ("#[cfg(all(),)]", "#[cfg(all())]"),
            ("#[cfg(true,)]", "#[cfg(true)]"),
            ("#[cfg(not(test),)]", "#[cfg(not(test))]"),
            ("#[cfg(test,)]", "#[cfg(test)]"),
            ("#[cfg(feature = \"x\",)]", "#[cfg(feature = \"x\")]"),
            (
                "#[cfg_attr(p, path = \"x.rs\",)]",
                "#[cfg_attr(p, path = \"x.rs\")]",
            ),
            ("#[cfg_attr(p, cfg(a,),)]", "#[cfg_attr(p, cfg(a))]"),
            (
                "#[cfg_attr(not(p,), cfg(test),)]",
                "#[cfg_attr(not(p), cfg(test))]",
            ),
        ] {
            let (attributes, plain) = (attrs(with), attrs(without));
            for build in &builds {
                assert_eq!(
                    attributes_in(&attributes, Build::Of(build), &taken),
                    attributes_in(&plain, Build::Of(build), &taken),
                    "{with} in {build:?}"
                );
            }
            for build in [Build::Any, Build::OutsideTests] {
                assert_eq!(
                    attributes_in(&attributes, build, &taken),
                    attributes_in(&plain, build, &taken),
                    "{with} in {build:?}"
                );
            }
            assert_eq!(
                always_compiled(&attributes, &taken),
                always_compiled(&plain, &taken),
                "{with}"
            );
            assert_eq!(
                Condition::of(&attributes, &taken),
                Condition::of(&plain, &taken),
                "{with}"
            );
            assert_eq!(
                path_attributes(&attributes),
                path_attributes(&plain),
                "{with}"
            );
        }
        // A `cfg_attr` that gives no attribute leaves its item as it is.
        let none = attrs("#[cfg_attr(p,)]");
        for build in &builds {
            assert_eq!(
                attributes_in(&none, Build::Of(build), &taken),
                Some(Vec::new())
            );
        }
        assert!(always_compiled(&none, &taken));
        assert!(Condition::of(&none, &taken).always());

        // rustc refuses these, as it does a `cfg` of no predicate or two:
        // the check cannot read them, and so cannot tell where they keep
        // their item. It reads the item, takes it for one that a build
        // without `test` may leave out, and never for one that none keeps.
        for unread in [
            "#[cfg()]",
            "#[cfg(a, b)]",
            "#[cfg(p,,)]",
            "#[cfg(,)]",
            "#[cfg]",
            "#[cfg = \"p\"]",
            "#[cfg(not(a, b))]",
            "#[cfg_attr(p)]",
            "#[cfg_attr()]",
            "#[cfg_attr(p,,)]",
            "#[cfg_attr(p, cfg(a, b))]",
        ] {
            let attributes = attrs(unread);
            let condition = Condition::of(&attributes, &taken);
            assert!(!condition.always() && condition.possible(), "{unread}");
            assert!(
                !Condition::of(&attrs(&format!("#[cfg(any())]\n{unread}")), &taken).possible(),
                "{unread} under `cfg(any())`"
            );
            assert!(!always_compiled(&attributes, &taken), "{unread}");
            for build in [Build::Any, Build::OutsideTests, Build::Of(&builds[1])] {
                assert!(compiled(&attributes, build, &taken), "{unread}");
            }
        }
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
        // rustc compiles no test in a build without `test`, but reads each
        // file that some option may give it. Only the built-in `#[test]` is
        // known to leave a function out of such a build: another crate's
        // attribute of that name, as tokio's, may leave it in.
        assert_eq!(
            names(Build::OutsideTests),
            ["rabbitmq::claims", "sqs::claims"]
        );
        assert_eq!(
            declared(root, Build::OutsideTests, read).files,
            [
                PathBuf::from("tests/configured.rs"),
                PathBuf::from("tests/support/split.rs"),
                PathBuf::from("tests/checks.rs"),
                PathBuf::from("tests/windows_only.rs"),
            ],
            "a build without `test` may set any other option"
        );
        assert_eq!(
            declared(root, Build::Of(&split), read).modules,
            BTreeMap::from([
                (PathBuf::from("tests/configured.rs"), vec![Vec::new()]),
                (
                    PathBuf::from("tests/support/split.rs"),
                    vec![vec!["checks".to_owned()]]
                ),
            ]),
            "each file is the module whose `mod` brings it in"
        );
        // A file that two `mod`s bring in is each module.
        let twice: BTreeMap<PathBuf, String> = [
            (
                "src/lib.rs",
                "mod first;\n#[path = \"first.rs\"]\nmod second;\n",
            ),
            ("src/first.rs", "pub fn f() {}\n"),
        ]
        .into_iter()
        .map(|(path, contents)| (PathBuf::from(path), contents.to_owned()))
        .collect();
        let found = declared(Path::new("src/lib.rs"), Build::Of(&unix), |path: &Path| {
            twice.get(path).cloned()
        });
        assert_eq!(
            found.files,
            [PathBuf::from("src/lib.rs"), PathBuf::from("src/first.rs")]
        );
        assert_eq!(
            found.modules.get(Path::new("src/first.rs")),
            Some(&vec![vec!["first".to_owned()], vec!["second".to_owned()]]),
        );
    }

    #[test]
    fn a_module_named_by_a_raw_identifier_is_read_from_the_file_of_its_name() {
        // rustc 1.97.0 read `mod r#match;` from match.rs, and the `mod inner;`
        // of `mod r#type { … }` from type/inner.rs: `r#match` is `match`.
        let ignored = "#[test]\n#[ignore]\nfn found() {}\n";
        let files: BTreeMap<PathBuf, String> = [
            (
                "src/lib.rs",
                "mod r#match;\nmod r#type {\n    mod inner;\n\n    #[test]\n    #[ignore]\n    \
                 fn inline() {}\n}\n",
            ),
            ("src/match.rs", ignored),
            ("src/type/inner.rs", ignored),
        ]
        .into_iter()
        .map(|(path, contents)| (PathBuf::from(path), contents.to_owned()))
        .collect();
        let read = |path: &Path| files.get(path).cloned();
        // rustc 1.97.0's libtest listed the tests of `mod r#match { … }` as
        // `r#match::plain` and `r#match::r#type`: a test's name keeps a
        // keyword's `r#`, as its declaration writes it.
        let listed = Configuration::from_lines(["test", "unix"]);
        for build in [Build::Any, Build::Of(&listed)] {
            let names: Vec<String> = declared(Path::new("src/lib.rs"), build, read)
                .tests
                .iter()
                .map(Declared::name)
                .collect();
            assert_eq!(
                names,
                ["r#type::inline", "r#match::found", "r#type::inner::found"],
                "{build:?}"
            );
        }
        for build in [Build::Any, Build::OutsideTests] {
            let found = declared(Path::new("src/lib.rs"), build, read);
            assert_eq!(
                found.files,
                [
                    PathBuf::from("src/lib.rs"),
                    PathBuf::from("src/match.rs"),
                    PathBuf::from("src/type/inner.rs")
                ],
                "{build:?}"
            );
            assert_eq!(
                found.modules.get(Path::new("src/type/inner.rs")),
                Some(&vec![vec!["type".to_owned(), "inner".to_owned()]]),
                "{build:?}"
            );
        }
    }

    #[test]
    fn a_module_is_read_where_rustc_reads_it_or_is_missing() {
        // The review of bd5e240: rustc 1.97.0 read `mod \u{212a}elvin;` from
        // Kelvin.rs, as NFC makes the Kelvin sign `K`, and failed a build
        // that compiles a module whose file is not there (E0583). It names
        // the directory of an inline module after its name's NFC, which the
        // walk does not do, so it cannot name the file of a module in one
        // whose name is not ASCII.
        let files: BTreeMap<PathBuf, String> = [
            (
                "src/lib.rs",
                "mod \u{212a}elvin;\nmod gone;\n#[cfg(feature = \"x\")]\nmod optional;\n\
                 #[cfg(test)]\nmod tests;\nmod caf\u{e9} {\n    mod inner;\n}\n",
            ),
            ("src/Kelvin.rs", ""),
            ("src/caf\u{e9}/inner.rs", ""),
        ]
        .into_iter()
        .map(|(path, contents)| (PathBuf::from(path), contents.to_owned()))
        .collect();
        let read = |path: &Path| files.get(path).cloned();
        let missing = |module: &str, line: usize, looked: &[&str]| Missing {
            file: PathBuf::from("src/lib.rs"),
            line,
            module: module.to_owned(),
            looked: looked.iter().map(PathBuf::from).collect(),
            many: false,
            linked: false,
            unread: false,
            stopped: false,
        };
        let gone = missing("gone", 2, &["src/gone.rs", "src/gone/mod.rs"]);
        let optional = missing("optional", 4, &["src/optional.rs", "src/optional/mod.rs"]);
        let tests = missing("tests", 6, &["src/tests.rs", "src/tests/mod.rs"]);
        let inner = missing("caf\u{e9}::inner", 8, &[]);
        let found = declared(Path::new("src/lib.rs"), Build::OutsideTests, read);
        assert_eq!(
            found.files,
            [
                PathBuf::from("src/lib.rs"),
                PathBuf::from("src/Kelvin.rs"),
                PathBuf::from("src/caf\u{e9}/inner.rs"),
            ]
        );
        assert_eq!(
            found.modules.get(Path::new("src/Kelvin.rs")),
            Some(&vec![vec!["Kelvin".to_owned()]])
        );
        assert_eq!(
            found.missing,
            BTreeSet::from([gone.clone(), optional, inner.clone()])
        );
        let built = Configuration::from_lines(["unix", "test"]);
        assert_eq!(
            declared(Path::new("src/lib.rs"), Build::Of(&built), read).missing,
            BTreeSet::from([gone, tests, inner])
        );
        assert_eq!(
            declared(Path::new("src/lib.rs"), Build::Any, read).missing,
            BTreeSet::new(),
            "any build reads what may be there"
        );
    }

    #[test]
    fn a_module_under_a_cfg_that_the_walk_cannot_read_is_missing_never_skipped() {
        // The review of 8cbc343: the walk took `#[cfg(not(test),)]`, which
        // rustc 1.97.0 and 1.100.1 read as `#[cfg(not(test))]`, for a `cfg`
        // that does not parse, kept in no build, and so read no file of the
        // module in a build without `test`, and had none missing: a use case
        // in it that never asks passed the check.
        let walk = |lib: &str, outer: Option<String>| {
            let mut files: BTreeMap<PathBuf, String> = BTreeMap::new();
            files.insert(PathBuf::from("src/lib.rs"), lib.to_owned());
            if let Some(outer) = outer {
                files.insert(PathBuf::from("src/outer.rs"), outer);
            }
            for live in ["src/live.rs", "src/outer/live.rs"] {
                files.insert(PathBuf::from(live), String::new());
            }
            declared(
                Path::new("src/lib.rs"),
                Build::OutsideTests,
                |path: &Path| files.get(path).cloned(),
            )
        };
        let paths = |paths: &[&str]| paths.iter().map(PathBuf::from).collect::<Vec<_>>();
        // A `mod`, a `mod` in an inline module, and a file's own `#![cfg]`.
        let each = |cfg: &str| {
            [
                walk(&format!("#[cfg({cfg})]\nmod live;\n"), None),
                walk(
                    &format!("#[cfg({cfg})]\nmod outer {{\n    pub mod live;\n}}\n"),
                    None,
                ),
                walk(
                    "mod outer;\n",
                    Some(format!("#![cfg({cfg})]\npub mod live;\n")),
                ),
            ]
        };
        for cfg in [
            "not(test),",
            "feature = \"p\",",
            "not(feature = \"p\",)",
            "all(feature = \"a\", feature = \"b\",),",
            "all(),",
        ] {
            let [declared, inline, inner] = each(cfg);
            assert_eq!(
                declared.files,
                paths(&["src/lib.rs", "src/live.rs"]),
                "{cfg}"
            );
            assert_eq!(
                inline.files,
                paths(&["src/lib.rs", "src/outer/live.rs"]),
                "{cfg}"
            );
            assert_eq!(
                inner.files,
                paths(&["src/lib.rs", "src/outer.rs", "src/outer/live.rs"]),
                "{cfg}"
            );
            for found in [declared, inline, inner] {
                assert_eq!(found.missing, BTreeSet::new(), "{cfg}");
            }
        }
        // What no build without `test` compiles, the walk does not read.
        for cfg in ["any(),", "not(all(),)", "test,"] {
            let [declared, inline, inner] = each(cfg);
            assert_eq!(declared.files, paths(&["src/lib.rs"]), "{cfg}");
            assert_eq!(inline.files, paths(&["src/lib.rs"]), "{cfg}");
            assert_eq!(inner.files, paths(&["src/lib.rs", "src/outer.rs"]), "{cfg}");
            for found in [declared, inline, inner] {
                assert_eq!(found.missing, BTreeSet::new(), "{cfg}");
            }
        }
        // rustc refuses a `cfg` of no predicate or two. The walk cannot read
        // it, so it cannot tell whether a build without `test` compiles the
        // module, nor where it reads it from: it reads none of its files,
        // and has it missing, as one it cannot tell about.
        for cfg in ["", "feature = \"a\", feature = \"b\"", "not(test),,"] {
            let [declared, inline, inner] = each(cfg);
            let missing = |found: &Declarations| {
                found
                    .missing
                    .iter()
                    .map(|missing| {
                        (
                            missing.file.clone(),
                            missing.line,
                            missing.module.clone(),
                            missing.looked.clone(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(declared.files, paths(&["src/lib.rs"]), "{cfg}");
            assert_eq!(
                missing(&declared),
                [(
                    PathBuf::from("src/lib.rs"),
                    2,
                    "live".to_owned(),
                    Vec::new()
                )],
                "{cfg}"
            );
            assert_eq!(inline.files, paths(&["src/lib.rs"]), "{cfg}");
            assert_eq!(
                missing(&inline),
                [(
                    PathBuf::from("src/lib.rs"),
                    3,
                    "outer::live".to_owned(),
                    Vec::new()
                )],
                "{cfg}"
            );
            assert_eq!(inner.files, paths(&["src/lib.rs", "src/outer.rs"]), "{cfg}");
            assert_eq!(
                missing(&inner),
                [(
                    PathBuf::from("src/outer.rs"),
                    1,
                    "outer".to_owned(),
                    Vec::new()
                )],
                "{cfg}"
            );
            for found in [declared, inline, inner] {
                assert!(
                    found
                        .missing
                        .iter()
                        .all(|missing| missing.unread && !missing.many && !missing.linked),
                    "{cfg}"
                );
            }
        }
    }

    #[test]
    fn past_the_places_it_tries_the_walk_tells_none_at_once() {
        // The review of 6cbe054: `mod leaf;` in 14 inline modules, each of
        // which a `cfg_attr` may give a `#[path]`, took the walk 112 s, in
        // 2^14 places. Past `PLACES`, it tries none, and says so in every
        // build that may compile it; in one build, there is one place.
        let nested = |depth: usize| {
            let mut lib = String::new();
            for level in 0..depth {
                lib.push_str(&format!(
                    "#[cfg_attr(feature = \"f{level}\", path = \"d{level}\")]\nmod m{level} {{\n"
                ));
            }
            lib.push_str("mod leaf;\n");
            lib.push_str(&"}\n".repeat(depth));
            lib
        };
        let leaf: PathBuf = (0..14)
            .map(|level| format!("m{level}"))
            .fold(PathBuf::from("tests"), |path, name| path.join(name))
            .join("leaf.rs");
        let files: BTreeMap<PathBuf, String> = [
            (PathBuf::from("tests/contract.rs"), nested(14)),
            (leaf.clone(), "#[test]\nfn reads() {}\n".to_owned()),
        ]
        .into_iter()
        .collect();
        let read = |path: &Path| files.get(path).cloned();
        let many = Missing {
            file: PathBuf::from("tests/contract.rs"),
            line: 29,
            module: (0..14)
                .map(|level| format!("m{level}"))
                .chain(["leaf".to_owned()])
                .collect::<Vec<_>>()
                .join("::"),
            looked: Vec::new(),
            many: true,
            linked: false,
            unread: false,
            stopped: false,
        };
        assert_eq!(nested(14).lines().nth(many.line - 1), Some("mod leaf;"));
        let started = std::time::Instant::now();
        for build in [Build::Any, Build::OutsideTests] {
            let found = declared(Path::new("tests/contract.rs"), build, read);
            assert_eq!(found.missing, BTreeSet::from([many.clone()]), "{build:?}");
            assert_eq!(found.files, [PathBuf::from("tests/contract.rs")]);
        }
        let error = built_from_roots(&[PathBuf::from("tests/contract.rs")], read)
            .expect_err("the walk cannot tell what the tests are built from");
        assert!(
            error.starts_with("tests/contract.rs:29: the `cfg_attr`s of the module `m0::")
                && error.contains(&format!("more than {PLACES} places")),
            "{error}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        // In one build, each inline module is in one directory.
        let built = Configuration::from_lines(["unix"]);
        let found = declared(Path::new("tests/contract.rs"), Build::Of(&built), read);
        assert_eq!(found.missing, BTreeSet::new());
        assert_eq!(found.files, [PathBuf::from("tests/contract.rs"), leaf]);
        // At the bound, it tries each place, as before.
        let found = declared(Path::new("tests/contract.rs"), Build::Any, |path: &Path| {
            (path == Path::new("tests/contract.rs")).then(|| nested(10))
        });
        assert_eq!(1 << 10, PLACES);
        assert_eq!(found.missing, BTreeSet::new());
    }

    /// The files of a crate whose `lib.rs` declares two modules, each of
    /// which a `cfg_attr` reads from `A1.rs` where `feature = "a1"` holds,
    /// and from `B1.rs` where it does not, each of which declares two
    /// modules so, from `A2.rs` or `B2.rs`, and so on, `depth` times: rustc
    /// reads 2^(depth + 1) - 2 modules, from 2 * depth files, of which the
    /// walk tries each, in each build, 4^depth ways down.
    fn shared(depth: usize) -> BTreeMap<PathBuf, String> {
        let declare = |level: usize| -> String {
            (0..2)
                .map(|module| {
                    format!(
                        "#[cfg_attr(feature = \"a{level}\", path = \"A{level}.rs\")]\n\
                         #[path = \"B{level}.rs\"]\nmod m{module};\n"
                    )
                })
                .collect()
        };
        let mut files = BTreeMap::from([(PathBuf::from("src/lib.rs"), declare(1))]);
        for level in 1..=depth {
            let text = if level < depth {
                declare(level + 1)
            } else {
                String::new()
            };
            files.insert(PathBuf::from(format!("src/A{level}.rs")), text.clone());
            files.insert(PathBuf::from(format!("src/B{level}.rs")), text);
        }
        files
    }

    #[test]
    fn past_the_files_it_reads_the_walk_stops_at_once() {
        // The review of 8cbc343: the walk took 65 s on `shared(8)` without
        // `test`, and 32 s on `shared(9)` in any build, as it read each file
        // once for each way down to it. Here it took 85 s and 32 s on
        // 8cbc343's walk. Past `READS`, it reads no more, and says where.
        for (build, depth) in [(Build::Any, 9), (Build::OutsideTests, 8)] {
            let files = shared(depth);
            let read = |path: &Path| files.get(path).cloned();
            let started = std::time::Instant::now();
            let found = declared(Path::new("src/lib.rs"), build, read);
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "{build:?}: {:?}",
                started.elapsed()
            );
            assert!(!found.missing.is_empty(), "{build:?}");
            for missing in &found.missing {
                assert!(
                    missing.stopped
                        && !missing.many
                        && !missing.linked
                        && !missing.unread
                        && missing.looked.is_empty()
                        && files.contains_key(&missing.file),
                    "{build:?}: {missing:?}"
                );
            }
            assert!(found.files.iter().all(|file| files.contains_key(file)));
            let started = std::time::Instant::now();
            let error = built_from_roots(&[PathBuf::from("src/lib.rs")], read)
                .expect_err("the walk stops before it reads every module");
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "{:?}",
                started.elapsed()
            );
            assert!(
                error.starts_with("src/")
                    && error.contains("xtask stops reading the modules of the tests of src/lib.rs")
                    && error.contains(&format!("stops past {READS} files and `mod`s read again")),
                "{error}"
            );
        }
        // Below the bound, it reads every file as every module that it may
        // be, as before: `shared(4)` reads files again 332 times, counting
        // 488 with their `mod`s.
        let files = shared(4);
        let read = |path: &Path| files.get(path).cloned();
        for build in [Build::Any, Build::OutsideTests] {
            let found = declared(Path::new("src/lib.rs"), build, read);
            assert_eq!(found.missing, BTreeSet::new(), "{build:?}");
            assert_eq!(
                found.files.iter().collect::<BTreeSet<_>>(),
                files.keys().collect::<BTreeSet<_>>(),
                "{build:?}"
            );
            for level in 1..=4 {
                for file in [format!("src/A{level}.rs"), format!("src/B{level}.rs")] {
                    assert_eq!(
                        found.modules[&PathBuf::from(file)].len(),
                        1 << level,
                        "{build:?}"
                    );
                }
            }
        }
        assert!(built_from_roots(&[PathBuf::from("src/lib.rs")], read).is_ok());
        // In one build, it reads each module once, from the file that rustc
        // reads it from, however many there are: the root and 2^10 - 2
        // modules in `shared(9)`.
        let files = shared(9);
        let read = |path: &Path| files.get(path).cloned();
        let built = Configuration::from_lines(["unix"]);
        let found = declared(Path::new("src/lib.rs"), Build::Of(&built), read);
        assert_eq!(found.missing, BTreeSet::new());
        let read_from: Vec<PathBuf> = ["src/lib.rs"]
            .into_iter()
            .map(PathBuf::from)
            .chain((1..=9).map(|level| PathBuf::from(format!("src/B{level}.rs"))))
            .collect();
        assert_eq!(found.files, read_from);
        assert_eq!(
            found.modules.values().map(Vec::len).sum::<usize>(),
            (1 << 10) - 1
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_goes_up_out_of_a_symbolic_link_names_no_file_the_walk_reads() {
        // The review of c729ea1: with tests/link a symbolic link to
        // ../elsewhere/inner, rustc 1.97.0 and 1.100.1 read the module of
        // `#[path = "link/../real.rs"] mod m;` from elsewhere/real.rs, as the
        // OS goes up from where the link leads, where the walk read
        // tests/real.rs, as it dropped `link/..` as written, and so gave
        // the binary a test that it does not have, and not the file that
        // it is built from.
        let fixture = crate::Fixture::new();
        let ignored = |name: &str| {
            format!("#[test]\n#[ignore = \"needs DATABASE_URL to be set\"]\nfn {name}() {{}}\n")
        };
        fixture.write("tests/root.rs", "#[path = \"link/../real.rs\"]\nmod m;\n");
        fixture.write("tests/real.rs", &ignored("read"));
        fixture.write("elsewhere/real.rs", &ignored("compiled"));
        fixture.write("elsewhere/inner/.keep", "");
        std::os::unix::fs::symlink("../elsewhere/inner", fixture.0.join("tests/link"))
            .expect("a symbolic link");
        let disk = Disk(&fixture.0);
        let linked = Missing {
            file: PathBuf::from("tests/root.rs"),
            line: 2,
            module: "m".to_owned(),
            looked: vec![PathBuf::from("tests/link/../real.rs")],
            many: false,
            linked: true,
            unread: false,
            stopped: false,
        };
        let unix = Configuration::from_lines(["unix"]);
        for build in [Build::Any, Build::OutsideTests, Build::Of(&unix)] {
            let found = declared(Path::new("tests/root.rs"), build, disk);
            assert_eq!(found.files, [PathBuf::from("tests/root.rs")], "{build:?}");
            assert_eq!(found.tests, [], "{build:?}");
            assert_eq!(found.missing, BTreeSet::from([linked.clone()]), "{build:?}");
        }
        let error = built_from_roots(&[PathBuf::from("tests/root.rs")], disk)
            .expect_err("the walk cannot tell which file the module is read from");
        assert!(
            error.starts_with(
                "tests/root.rs:2: rustc reads the module `m` from tests/link/../real.rs, whose \
                 `..` goes up out of a symbolic link"
            ) && error.contains("the tests of tests/root.rs"),
            "{error}"
        );
        // Through a directory, the `..` goes up where it is written.
        fs::remove_file(fixture.0.join("tests/link")).expect("remove the link");
        fixture.write("tests/link/.keep", "");
        let found = declared(Path::new("tests/root.rs"), Build::Any, disk);
        assert_eq!(
            found.files,
            [
                PathBuf::from("tests/root.rs"),
                PathBuf::from("tests/real.rs")
            ]
        );
        assert_eq!(found.missing, BTreeSet::new());
        let built = built_from_roots(&[PathBuf::from("tests/root.rs")], disk)
            .expect("the walk reads each file");
        assert_eq!(
            built.keys().collect::<Vec<_>>(),
            [Path::new("tests/real.rs"), Path::new("tests/root.rs")]
        );
    }

    #[test]
    fn outside_tests_a_cfg_holds_unless_only_a_build_with_test_holds_it() {
        let given = |attributes: &str| {
            let function: syn::ItemFn = syn::parse_str(&format!("{attributes}\nfn f() {{}}"))
                .expect("the attributes are a function's");
            attributes_in(&function.attrs, Build::OutsideTests, &Taken::default())
        };
        for attributes in [
            "#[cfg(unix)]",
            "#[cfg(feature = \"testing\")]",
            "#[cfg(not(test))]",
            "#[cfg(not(unix))]",
            "#[cfg(any(test, feature = \"testing\"))]",
            "#[cfg(all(not(test), windows))]",
            "#[cfg(all())]",
            "#[cfg_attr(test, cfg(any()))]",
            // A build that is not Unix compiles it.
            "#[cfg_attr(unix, cfg(test))]",
            "#[cfg_attr(feature = \"live\", cfg(any()), path = \"live.rs\")]",
        ] {
            assert!(given(attributes).is_some(), "{attributes}");
        }
        for attributes in [
            "#[cfg(test)]",
            "#[cfg(all(test, unix))]",
            "#[cfg(not(any(unix, not(test))))]",
            "#[cfg(any())]",
            "#[cfg(false)]",
            "#[cfg_attr(not(test), cfg(test))]",
            "#[cfg_attr(all(), cfg_attr(not(test), cfg(any())))]",
        ] {
            assert!(given(attributes).is_none(), "{attributes}");
        }
    }

    #[test]
    fn an_attribute_named_by_a_raw_identifier_is_that_attribute() {
        // The review of 0cbdeb2: rustc 1.97.0 reads `#[r#cfg(…)]`,
        // `#[r#cfg_attr(…)]`, `#[r#path = …]` and `#[r#ignore]` as the
        // attributes without `r#`, in a build with `test` and in one
        // without.
        let configuration = Configuration::from_lines(["unix", "test"]);
        let attributes = |written: &str| -> Vec<syn::Attribute> {
            syn::parse_str::<syn::ItemFn>(&format!("{written}\nfn f() {{}}"))
                .expect("the attributes are a function's")
                .attrs
        };
        for raw in [
            "#[r#cfg(test)]",
            "#[r#cfg(not(test))]",
            "#[r#cfg(windows)]",
            "#[r#cfg_attr(unix, r#cfg(test))]",
            "#[r#cfg_attr(not(test), r#cfg(test))]",
            "#[r#cfg_attr(feature = \"live\", cfg(any()))]",
            "#[r#ignore]",
            "#[r#ignore = \"needs DATABASE_URL\"]",
            "#[r#cfg_attr(unix, r#ignore = \"needs DATABASE_URL\")]",
            "#[r#cfg_attr(windows, r#path = \"windows.rs\")]\n#[r#path = \"unix.rs\"]",
            // And a `cfg`'s options: `r#test` is `test`, `r#all(…)` is
            // `all(…)`.
            "#[cfg(r#test)]",
            "#[cfg(not(r#test))]",
            "#[cfg(r#not(test))]",
            "#[cfg(r#all(r#unix, r#not(r#windows)))]",
            "#[cfg(r#any(r#windows, r#feature = \"live\"))]",
            "#[cfg(r#target_os = \"linux\")]",
            "#[cfg_attr(r#unix, r#ignore)]",
        ] {
            let written = attributes(raw);
            let plain = attributes(&raw.replace("r#", ""));
            for build in [Build::Any, Build::Of(&configuration), Build::OutsideTests] {
                assert_eq!(
                    attributes_in(&written, build, &Taken::default()),
                    attributes_in(&plain, build, &Taken::default()),
                    "{raw} in {build:?}"
                );
            }
            assert_eq!(
                always_compiled(&written, &Taken::default()),
                always_compiled(&plain, &Taken::default()),
                "{raw}"
            );
            assert_eq!(
                Condition::of(&written, &Taken::default()),
                Condition::of(&plain, &Taken::default()),
                "{raw}"
            );
        }
        let test_only = attributes("#[r#cfg(test)]");
        assert!(attributes_in(&test_only, Build::OutsideTests, &Taken::default()).is_none());
        assert!(!always_compiled(&test_only, &Taken::default()));
        assert!(!Condition::of(&test_only, &Taken::default()).always());
        assert_eq!(
            attributes_in(
                &attributes(
                    "#[r#cfg_attr(unix, r#ignore = \"needs DATABASE_URL\")]\n#[r#path = \"unix.rs\"]"
                ),
                Build::Of(&configuration),
                &Taken::default(),
            ),
            Some(vec![
                Given::Ignore(Some("needs DATABASE_URL".to_owned())),
                Given::Path("unix.rs".to_owned()),
            ])
        );
        // A module is read from the file that its `#[r#path]` names, and from
        // no other.
        let files: BTreeMap<PathBuf, String> = [
            ("src/lib.rs", "#[r#path = \"moved.rs\"]\nmod queue;\n"),
            (
                "src/moved.rs",
                "mod postgres {\n    #[test]\n    #[r#ignore = \"needs DATABASE_URL\"]\n    fn \
                 claims() {}\n}\n",
            ),
            (
                "src/queue.rs",
                "mod postgres {\n    #[test]\n    #[ignore = \"needs DATABASE_URL\"]\n    fn \
                 stray() {}\n}\n",
            ),
        ]
        .into_iter()
        .map(|(path, contents)| (PathBuf::from(path), contents.to_owned()))
        .collect();
        let read = |path: &Path| files.get(path).cloned();
        for build in [Build::Any, Build::Of(&configuration), Build::OutsideTests] {
            assert_eq!(
                declared(Path::new("src/lib.rs"), build, read).files,
                [PathBuf::from("src/lib.rs"), PathBuf::from("src/moved.rs")],
                "{build:?}"
            );
        }
        let found = declared(Path::new("src/lib.rs"), Build::Of(&configuration), read);
        let tests: Vec<(String, Option<String>)> = found
            .tests
            .iter()
            .map(|test| (test.name(), test.reason.clone()))
            .collect();
        assert_eq!(
            tests,
            [(
                "queue::postgres::claims".to_owned(),
                Some("needs DATABASE_URL".to_owned())
            )]
        );
    }

    #[test]
    fn a_test_is_compiled_only_where_test_holds() {
        // The review of 0cbdeb2: rustc compiles a function marked as a test
        // only in a build with `test`, however the attribute is written, as
        // if `#[cfg(test)]` were on it: rustc 1.97.0 left each of these out
        // of a build without `test`.
        let configuration = Configuration::from_lines(["unix", "test"]);
        let attributes = |written: &str| -> Vec<syn::Attribute> {
            syn::parse_str::<syn::ItemFn>(&format!("{written}\nfn f() {{}}"))
                .expect("the attributes are a function's")
                .attrs
        };
        let built_in = [
            "#[test]",
            "#[r#test]",
            "#[core::prelude::v1::test]",
            "#[::core::prelude::v1::test]",
            "#[std::prelude::rust_2024::test]",
            "#[::std::prelude::rust_future::r#test]",
            "#[cfg_attr(all(), test)]",
            "#[cfg_attr(not(test), test)]",
            "#[r#cfg_attr(not(test), r#test)]",
            "#[cfg_attr(all(), core::prelude::v1::test)]",
        ];
        for written in built_in {
            let attrs = attributes(written);
            assert!(
                attributes_in(&attrs, Build::OutsideTests, &Taken::default()).is_none(),
                "{written}"
            );
            assert!(!always_compiled(&attrs, &Taken::default()), "{written}");
            assert!(
                !Condition::of(&attrs, &Taken::default()).always(),
                "{written}"
            );
            // Nor may it keep it in such a build.
            assert!(
                !Condition::within(&attrs, &Taken::default()).always(),
                "{written}"
            );
            for build in [Build::Any, Build::Of(&configuration)] {
                assert!(
                    attributes_in(&attrs, build, &Taken::default()).is_some(),
                    "{written} in {build:?}"
                );
            }
        }
        // The review of f686766: another attribute whose last name is
        // `test` may leave its item in a build without `test`, as one that
        // gives back the item it is given does, and so may the built-in
        // one's names where the crate takes them: rustc 1.97.0 compiled each
        // of these there. Such an item is compiled, but in no build known
        // to be: no call to it counts.
        let taken = |written: &str| {
            if written.contains("core::") || written.contains("std::") {
                Taken {
                    prelude: true,
                    ..Taken::default()
                }
            } else {
                Taken {
                    test: true,
                    ..Taken::default()
                }
            }
        };
        let others = [
            "#[tokio::test]",
            "#[tokio::test(flavor = \"multi_thread\")]",
            "#[my_macros::test]",
            "#[cfg_attr(all(), my_macros::r#test)]",
            "#[::test]",
            "#[core::test]",
            "#[core::prelude::rust_2027::test]",
        ];
        for (written, taken) in others
            .iter()
            .map(|written| (*written, Taken::default()))
            .chain(built_in.iter().map(|written| (*written, taken(written))))
        {
            let attrs = attributes(written);
            assert!(
                attributes_in(&attrs, Build::OutsideTests, &taken).is_some(),
                "{written} with {taken:?}"
            );
            assert!(!always_compiled(&attrs, &Taken::default()), "{written}");
            assert!(
                !Condition::of(&attrs, &Taken::default()).always(),
                "{written}"
            );
            // The review of 1c9df1a: but every such build may keep it, so
            // what it calls must be in each.
            assert!(Condition::within(&attrs, &taken).always(), "{written}");
        }
        // The review of bd5e240: a name that a `use` brings in for the
        // built-in one is read as another attribute named `test`, as rustc
        // 1.97.0 may read it as `#[test]`, by its last name, as rustc
        // compares names. Not one of another name, nor where no `use` brings
        // in the name.
        let renamed = Taken {
            tests: ["only".to_owned(), "Keep".to_owned(), "caf\u{e9}".to_owned()].into(),
            ..Taken::default()
        };
        for written in [
            "#[only]",
            "#[r#only]",
            "#[shim::only]",
            "#[cfg_attr(not(test), only)]",
            "#[\u{212a}eep]",
            "#[cafe\u{301}]",
        ] {
            let attrs = attributes(written);
            assert!(
                attributes_in(&attrs, Build::OutsideTests, &renamed).is_some(),
                "{written}"
            );
            assert!(!always_compiled(&attrs, &renamed), "{written}");
            assert!(!Condition::of(&attrs, &renamed).always(), "{written}");
            assert!(Condition::within(&attrs, &renamed).always(), "{written}");
            assert!(always_compiled(&attrs, &Taken::default()), "{written}");
        }
        for written in ["#[inline]", "#[async_trait]", "#[tracing::instrument]"] {
            assert!(always_compiled(&attributes(written), &renamed), "{written}");
        }
        // Each name taken leaves the other's paths as they were.
        let test = attributes("#[core::prelude::v1::test]");
        let crate_test = Taken {
            test: true,
            ..Taken::default()
        };
        assert!(attributes_in(&test, Build::OutsideTests, &crate_test).is_none());
        let plain = attributes("#[test]");
        let crate_core = Taken {
            prelude: true,
            ..Taken::default()
        };
        assert!(attributes_in(&plain, Build::OutsideTests, &crate_core).is_none());
        // Some builds without `test` compile one that a `cfg_attr` on
        // another option marks, and others do not.
        let unix = attributes("#[cfg_attr(unix, test)]");
        assert!(attributes_in(&unix, Build::OutsideTests, &Taken::default()).is_some());
        assert!(!always_compiled(&unix, &Taken::default()));
        assert!(!Condition::of(&unix, &Taken::default()).always());
        // One that only a build with `test` marks is in every build without
        // it.
        for written in [
            "#[cfg_attr(test, test)]",
            "#[cfg_attr(all(test, unix), tokio::test)]",
        ] {
            let attrs = attributes(written);
            assert!(
                attributes_in(&attrs, Build::OutsideTests, &Taken::default()).is_some(),
                "{written}"
            );
            assert!(always_compiled(&attrs, &Taken::default()), "{written}");
            assert!(
                Condition::of(&attrs, &Taken::default()).always(),
                "{written}"
            );
        }
        // A test binary still reads why a test is ignored.
        assert_eq!(
            attributes_in(
                &attributes("#[tokio::test]\n#[ignore = \"needs DATABASE_URL\"]"),
                Build::Of(&configuration),
                &Taken::default(),
            ),
            Some(vec![Given::Ignore(Some("needs DATABASE_URL".to_owned()))])
        );
    }

    #[test]
    fn only_what_every_build_without_test_holds_is_always_compiled() {
        let always = |attributes: &str| {
            let function: syn::ItemFn = syn::parse_str(&format!("{attributes}\nfn f() {{}}"))
                .expect("the attributes are a function's");
            always_compiled(&function.attrs, &Taken::default())
        };
        for attributes in [
            "",
            "#[allow(unused)]\n/// Docs.",
            "#[cfg(not(test))]",
            "#[cfg(all())]",
            "#[cfg(any(unix, not(test)))]",
            "#[cfg_attr(test, cfg(any()))]",
            "#[cfg_attr(feature = \"x\", allow(unused))]",
            "#[cfg_attr(unix, cfg(not(test)))]",
        ] {
            assert!(always(attributes), "{attributes}");
        }
        for attributes in [
            "#[cfg(test)]",
            "#[cfg(unix)]",
            "#[cfg(feature = \"x\")]",
            "#[cfg(not(unix))]",
            "#[cfg(any(test, unix))]",
            "#[cfg_attr(unix, cfg(test))]",
            "#[cfg_attr(feature = \"x\", cfg(windows))]",
            "#[cfg_attr(all(), cfg_attr(unix, cfg(any())))]",
            // What does not parse is not known.
            "#[cfg(version(\"1.80\"))]",
            "#[cfg]",
            "#[cfg_attr(unix)]",
        ] {
            assert!(!always(attributes), "{attributes}");
        }
    }

    #[test]
    fn items_cover_every_build_without_test_only_if_each_such_build_keeps_one() {
        let condition = |attributes: &str| {
            let function: syn::ItemFn = syn::parse_str(&format!("{attributes}\nfn f() {{}}"))
                .expect("the attributes are a function's");
            Condition::of(&function.attrs, &Taken::default())
        };
        let covered = |each: &[&str]| {
            let conditions: Vec<Condition> = each.iter().map(|each| condition(each)).collect();
            one_always(&conditions)
        };
        for each in [
            &["#[cfg(unix)]", "#[cfg(not(unix))]"][..],
            &["#[cfg(any(unix, not(unix)))]"],
            &["#[cfg(not(test))]"],
            &["#[cfg(feature = \"x\")]", "#[cfg(not(feature = \"x\"))]"],
            &[
                "#[cfg(all(unix, feature = \"x\"))]",
                "#[cfg(not(unix))]",
                "#[cfg(not(feature = \"x\"))]",
            ],
            &["#[cfg_attr(unix, cfg(feature = \"x\"))]", "#[cfg(unix)]"],
            &["#[allow(unused)]"],
        ] {
            assert!(covered(each), "{each:?}");
        }
        for each in [
            &[][..],
            &["#[cfg(unix)]"],
            &["#[cfg(unix)]", "#[cfg(windows)]"],
            &["#[cfg(test)]", "#[cfg(feature = \"x\")]"],
            &["#[cfg(any(test, unix))]", "#[cfg(not(any(unix, windows)))]"],
            &["#[cfg_attr(unix, cfg(test))]"],
            // What does not parse keeps nothing.
            &["#[cfg(version(\"1.80\"))]", "#[cfg(not(unix))]"],
            &["#[cfg]"],
            &["#[cfg_attr(unix)]", "#[cfg(unix)]"],
        ] {
            assert!(!covered(each), "{each:?}");
        }
        // Within an item that only some builds keep.
        let unix = condition("#[cfg(unix)]");
        assert!(!unix.and(&condition("#[cfg(not(test))]")).always());
        assert!(condition("").and(&condition("#[cfg(not(test))]")).always());
        // Past the options it tries, it does not tell.
        let many: Vec<String> = (0..=OPTIONS)
            .map(|option| format!("#[cfg(any(o{option}, not(o{option})))]"))
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(!covered(&many), "{many:?}");
        assert!(covered(&many[1..]), "{many:?}");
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
    fn an_inline_modules_path_is_beside_the_file_that_declares_it() {
        // The review of e69ae70: rustc 1.97.0 and 1.100.1 read the `mod
        // inner;` of `#[path = "x"] mod inline { … }` in tests/a.rs, a file
        // named after its module, from tests/x/inner.rs, where the walk read
        // tests/a/x/inner.rs. The `mod inner;` of an inline module without a
        // `#[path]` is in tests/a/, as a `mod` outside them is.
        let test = |module: &str, name: &str, reason: &str| {
            format!(
                "mod {module} {{\n    #[test]\n    {}\n    fn {name}() {{}}\n}}\n",
                ignored(reason)
            )
        };
        let files: BTreeMap<PathBuf, String> = [
            (
                "tests/root.rs",
                format!("mod a;\n{}", test("postgres", "stores", "needs DATABASE_URL")),
            ),
            (
                "tests/a.rs",
                "#[path = \"x\"]\nmod inline {\n    mod inner;\n}\nmod plain {\n    mod inner;\n}\n\
                 mod helper;\n"
                    .to_owned(),
            ),
            ("tests/x/inner.rs", test("sqs", "sends", "needs ElasticMQ")),
            (
                "tests/a/x/inner.rs",
                test("redis", "counts", "needs Valkey or Redis"),
            ),
            ("tests/a/plain/inner.rs", "pub fn helper() {}\n".to_owned()),
            ("tests/a/helper.rs", "pub fn helper() {}\n".to_owned()),
        ]
        .into_iter()
        .map(|(path, contents)| (PathBuf::from(path), contents))
        .collect();
        let read = |path: &Path| files.get(path).cloned();
        let root = Path::new("tests/root.rs");
        let plain = Configuration::from_lines(["test"]);
        for build in [Build::Of(&plain), Build::Any, Build::OutsideTests] {
            let found = declared(root, build, read);
            assert!(found.missing.is_empty(), "{:?}", found.missing);
            assert_eq!(
                found.files,
                [
                    "tests/root.rs",
                    "tests/a.rs",
                    "tests/x/inner.rs",
                    "tests/a/plain/inner.rs",
                    "tests/a/helper.rs"
                ]
                .map(PathBuf::from),
                "{build:?}"
            );
        }
        let names: Vec<String> = declared(root, Build::Of(&plain), read)
            .tests
            .iter()
            .map(Declared::name)
            .collect();
        assert_eq!(names, ["postgres::stores", "a::inline::inner::sqs::sends"]);
        let built = built_from_roots(&[root.to_path_buf()], read).expect("the walk tries each");
        assert_eq!(
            built.get(Path::new("tests/x/inner.rs")),
            Some(&BTreeSet::from(["postgres", "sqs"])),
            "a change to the file that rustc reads calls for the binary's tests"
        );
        assert_eq!(built.get(Path::new("tests/a/x/inner.rs")), None);
    }

    #[test]
    fn the_places_of_each_mod_on_the_way_to_a_module_multiply_its_own() {
        // The review of e69ae70: the walk read each file of a chain, whose
        // files each choose the next with `cfg_attr`s, once for each way to
        // it, 2^depth times: `affected` took 9.8 s at depth 14. Each `mod
        // next;` here may be read from three places, the usual one too.
        let chain = |depth: usize| -> BTreeMap<PathBuf, String> {
            let next = |level: usize| {
                format!(
                    "#[cfg_attr(feature = \"f{level}\", path = \"l{level}a.rs\")]\n\
                     #[cfg_attr(not(feature = \"f{level}\"), path = \"l{level}b.rs\")]\nmod \
                     next;\n"
                )
            };
            let mut files = BTreeMap::from([(PathBuf::from("tests/root.rs"), next(1))]);
            for level in 1..=depth {
                let text = if level == depth {
                    format!(
                        "mod postgres {{\n    #[test]\n    {}\n    fn stores() {{}}\n}}\n",
                        ignored("needs DATABASE_URL")
                    )
                } else {
                    next(level + 1)
                };
                files.insert(PathBuf::from(format!("tests/l{level}a.rs")), text.clone());
                files.insert(PathBuf::from(format!("tests/l{level}b.rs")), text);
            }
            files
        };
        let root = PathBuf::from("tests/root.rs");
        let files = chain(16);
        let started = std::time::Instant::now();
        let built = built_from_roots(std::slice::from_ref(&root), |path: &Path| {
            files.get(path).cloned()
        });
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        let error = built.expect_err("3^7 places are past the bound");
        assert!(
            error.starts_with("tests/l6a.rs:3: the `cfg_attr`s of the module `next`")
                && error.contains(&format!("more than {PLACES} places"))
                && error.contains("and of the `mod`s on its way from the root"),
            "{error}"
        );
        // Within the bound, each file that a build may read.
        let files = chain(6);
        let built = built_from_roots(std::slice::from_ref(&root), |path: &Path| {
            files.get(path).cloned()
        })
        .expect("3^6 places are within the bound");
        assert_eq!(
            built.keys().collect::<Vec<_>>(),
            files.keys().collect::<Vec<_>>()
        );
        assert!(
            built
                .values()
                .all(|held| held == &BTreeSet::from(["postgres"]))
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
        let roots: Vec<PathBuf> = [
            "tests/commands.rs",
            "tests/api/main.rs",
            "tests/postgres.rs",
            "tests/redis.rs",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect();
        let built = built_from_roots(&roots, |path: &Path| files.get(path).cloned())
            .expect("the walk tries each place");
        let into = |file: &str| -> Vec<&'static str> {
            built
                .get(Path::new(file))
                .map(|held| held.iter().copied().collect())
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
