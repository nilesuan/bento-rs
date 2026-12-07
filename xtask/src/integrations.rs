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
};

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
    /// The files that hold its code and no other integration's, such as its
    /// adapters and its migrations. A change to one calls for its tests and
    /// for no other integration's. An entry ending in `/` stands for what that
    /// directory holds, a `*` for any one segment of a path, and an entry
    /// that starts with `!` takes back what it matches.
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
    /// Otherwise, the packages that hold those integrations' tests, among
    /// those the change reaches.
    pub packages: BTreeSet<String>,
}

impl Selection {
    /// Every ignored test, in every package.
    pub fn everywhere() -> Self {
        Self {
            names: INTEGRATIONS
                .iter()
                .map(|integration| integration.name)
                .collect(),
            everywhere: true,
            packages: BTreeSet::new(),
        }
    }

    /// The services of `docker-compose.yml` that the tests need, each once.
    pub fn services(&self) -> BTreeSet<&'static str> {
        INTEGRATIONS
            .iter()
            .filter(|integration| self.names.contains(integration.name))
            .flat_map(|integration| integration.services.iter().copied())
            .collect()
    }

    /// The arguments that select the packages for `cargo test`: `--workspace`
    /// when every ignored test runs, `-p <name>` for each package otherwise,
    /// which is nothing when none holds a test to run.
    pub fn cargo_args(&self) -> Vec<String> {
        if self.everywhere {
            return vec!["--workspace".to_owned()];
        }
        self.packages
            .iter()
            .flat_map(|name| ["-p".to_owned(), name.clone()])
            .collect()
    }

    /// The filters that select the tests from `cargo test -- --ignored`:
    /// `postgres::` matches each test with `postgres` as a segment of its
    /// path. None when every ignored test runs.
    pub fn filters(&self) -> Vec<String> {
        if self.everywhere {
            return Vec::new();
        }
        self.names.iter().map(|name| format!("{name}::")).collect()
    }

    /// The commands that run these tests on a developer's machine, as a pull
    /// request does: start the services, then run the tests, with the
    /// database of `docker-compose.yml` when Postgres is one of them. None
    /// when no integration test is called for.
    pub fn commands(&self) -> Option<String> {
        if self.names.is_empty() {
            return None;
        }
        let services = self.services();
        let database = if services.contains("postgres") {
            "DATABASE_URL=postgres://bento:bento@localhost:5432/bento "
        } else {
            ""
        };
        let mut test = vec!["cargo test".to_owned()];
        test.extend(self.cargo_args());
        test.push("-- --ignored".to_owned());
        test.extend(self.filters());
        Some(format!(
            "docker compose up -d --wait {}\n{database}{}",
            services.into_iter().collect::<Vec<_>>().join(" "),
            test.join(" ")
        ))
    }

    /// Lines for `$GITHUB_OUTPUT`, each a list separated by spaces, empty
    /// when no integration test is called for: `integrations`, their names;
    /// `services`, what to start with `docker compose up`; and
    /// `integration_packages` and `tests`, which select the tests:
    /// `cargo test <integration_packages> -- --ignored <tests>`.
    pub fn github_output(&self) -> String {
        let packages = if self.names.is_empty() {
            Vec::new()
        } else {
            self.cargo_args()
        };
        format!(
            "integrations={}\nservices={}\nintegration_packages={}\ntests={}\n",
            self.names.iter().copied().collect::<Vec<_>>().join(" "),
            self.services().into_iter().collect::<Vec<_>>().join(" "),
            packages.join(" "),
            self.filters().join(" "),
        )
    }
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

/// The reasons that `contents`, a Rust file, ignores tests for: the text of
/// each `#[ignore]` that gives one.
pub fn reasons_in(contents: &str) -> Vec<&str> {
    let mut reasons = Vec::new();
    let mut rest = contents;
    while let Some(at) = rest.find("ignore") {
        rest = &rest[at + "ignore".len()..];
        let reason = rest
            .trim_start()
            .strip_prefix('=')
            .and_then(|after| after.trim_start().strip_prefix('"'))
            .and_then(|after| after.split_once('"'))
            .map(|(reason, _)| reason);
        reasons.extend(reason);
    }
    reasons
}

/// The integrations whose tests `contents`, a Rust file, holds: those it
/// ignores with their reason.
pub fn held_in(contents: &str) -> BTreeSet<&'static str> {
    let reasons = reasons_in(contents);
    INTEGRATIONS
        .iter()
        .filter(|integration| {
            reasons
                .iter()
                .any(|reason| reason.starts_with(integration.reason))
        })
        .map(|integration| integration.name)
        .collect()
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
    let mut selection = Selection::default();
    for path in changed {
        let owner = affected::owner(packages, path);
        if owner == Owner::Everything {
            return Selection::everywhere();
        }
        let mut called = listing(path);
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
        if called.is_empty() && matches!(owner, Owner::Code(_) | Owner::Tests(_)) {
            // Code that no integration lists: every integration whose tests
            // are built from it, of those that follow code.
            called = reached
                .iter()
                .flat_map(|name| held_in_package(name))
                .filter(|name| named(name).is_some_and(|integration| integration.follows_code))
                .collect();
        }

        for name in reached {
            let here: BTreeSet<&'static str> = held_in_package(name)
                .intersection(&called)
                .copied()
                .collect();
            if !here.is_empty() {
                selection.packages.insert(name.to_owned());
                selection.names.extend(here);
            }
        }
    }
    selection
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
/// for its integration runs it. Doc tests are left out: they need no
/// service.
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
                [_] => None,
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

    fn packages(selection: &Selection) -> Vec<&str> {
        selection.packages.iter().map(String::as_str).collect()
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
            "kernel::contract_tests! {{\n    in_memory() => queue();\n    {}\n    \
             postgres(pool: PgPool) => PgJobQueue::new(pool);\n    {}\n    \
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
    fn outputs_name_the_services_packages_and_tests() {
        let selection = changing(&[
            "modules/jobs/infrastructure/src/rabbitmq.rs",
            "server/src/main.rs",
        ]);
        assert_eq!(
            selection.github_output(),
            "integrations=binary rabbitmq\nservices=postgres rabbitmq\n\
             integration_packages=-p jobs-infrastructure -p server\n\
             tests=binary:: rabbitmq::\n"
        );
        assert_eq!(
            Selection::everywhere().github_output(),
            "integrations=binary postgres rabbitmq redis s3 sqs\n\
             services=elasticmq postgres rabbitmq s3mock valkey\n\
             integration_packages=--workspace\ntests=\n"
        );
        assert_eq!(
            Selection::default().github_output(),
            "integrations=\nservices=\nintegration_packages=\ntests=\n"
        );
    }

    #[test]
    fn commands_start_the_services_then_run_the_tests() {
        assert_eq!(
            changing(&["modules/jobs/infrastructure/src/rabbitmq.rs"])
                .commands()
                .as_deref(),
            Some(
                "docker compose up -d --wait rabbitmq\n\
                 cargo test -p jobs-infrastructure -- --ignored rabbitmq::"
            )
        );
        assert_eq!(
            Selection::everywhere().commands().as_deref(),
            Some(
                "docker compose up -d --wait elasticmq postgres rabbitmq s3mock valkey\n\
                 DATABASE_URL=postgres://bento:bento@localhost:5432/bento \
                 cargo test --workspace -- --ignored"
            ),
            "Postgres's tests need the database's address"
        );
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
        assert_eq!(
            held_in(&ignored("needs DATABASE_URL")),
            BTreeSet::from(["postgres"])
        );
        assert_eq!(
            held_in(&format!(
                "#[ignore=\"{}\"]",
                "needs S3Mock on localhost:9090"
            )),
            BTreeSet::from(["s3"])
        );
        assert_eq!(
            held_in(&ignored("starts the binary, which needs DATABASE_URL")),
            BTreeSet::from(["binary"])
        );
        assert!(
            held_in("Err(\"needs DATABASE_URL to be set\")").is_empty(),
            "a message that starts the same way is no test"
        );
        assert_eq!(
            reasons_in(&format!("{}\nfn ignore_it() {{}}", ignored("needs S3Mock"))),
            ["needs S3Mock; run with --include-ignored"]
        );
    }

    #[test]
    fn every_ignored_test_names_one_integration() {
        let list = "\
credentials::postgres::stores_a_credential: test
revoked_tokens::redis::a_revoked_token_stays_revoked: test
rabbitmq::a_queue_of_another_type_is_refused: test
shared/kernel/src/testing.rs - testing::contract_tests (line 325): test

3 tests, 0 benchmarks
";
        assert!(misnamed(list).is_empty(), "{:?}", misnamed(list));

        let wrong = misnamed(
            "reset_link_survives_a_failed_credential_write: test\n\
             postgres::redis::a_mix_up: test\n\
             mysql::stores_a_user: test\n\
             users::postgres: test\n",
        );
        assert_eq!(wrong.len(), 4, "{wrong:?}");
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
