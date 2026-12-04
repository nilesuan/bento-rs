//! The architecture rules, checked against the real workspace.
//!
//! A crate's role comes from its directory:
//!
//! | directory                      | role                      |
//! |--------------------------------|---------------------------|
//! | `shared/kernel`                | shared kernel             |
//! | `shared/platform`              | runtime plumbing          |
//! | `shared/web`                   | transport helpers         |
//! | `modules/<module>/<layer>`     | one layer of a module     |
//! | `server`                       | composition root (binary) |
//! | `xtask`                        | repository tooling        |
//!
//! The role decides which workspace crates it may depend on
//! ([`may_depend_on`]) and whether it must stay free of frameworks
//! ([`FRAMEWORK_CRATES`]). Dev-dependencies are held to one rule only: a
//! module never depends on another module, not even in its tests. Within its
//! own module, a test may use any adapter. docs/architecture.md explains the
//! reasons.

use std::{
    collections::HashMap,
    fmt, fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    Kernel,
    Platform,
    Web,
    Server,
    Tooling,
    Module { module: String, layer: Layer },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Contracts,
    Domain,
    Application,
    Infrastructure,
    Api,
}

impl Layer {
    fn from_dir(name: &str) -> Option<Self> {
        match name {
            "contracts" => Some(Self::Contracts),
            "domain" => Some(Self::Domain),
            "application" => Some(Self::Application),
            "infrastructure" => Some(Self::Infrastructure),
            "api" => Some(Self::Api),
            _ => None,
        }
    }

    fn dir(self) -> &'static str {
        match self {
            Self::Contracts => "contracts",
            Self::Domain => "domain",
            Self::Application => "application",
            Self::Infrastructure => "infrastructure",
            Self::Api => "api",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kernel => f.write_str("shared/kernel"),
            Self::Platform => f.write_str("shared/platform"),
            Self::Web => f.write_str("shared/web"),
            Self::Server => f.write_str("server"),
            Self::Tooling => f.write_str("xtask"),
            Self::Module { module, layer } => write!(f, "modules/{module}/{}", layer.dir()),
        }
    }
}

impl Role {
    /// The layers that hold the business rules. They must not depend on
    /// frameworks or I/O.
    fn is_inner(&self) -> bool {
        matches!(
            self,
            Self::Kernel
                | Self::Module {
                    layer: Layer::Contracts | Layer::Domain | Layer::Application,
                    ..
                }
        )
    }
}

/// The role of the crate in `dir` (relative to the workspace root), or
/// `None` if crates are not supposed to live there.
pub fn role_of(dir: &Path) -> Option<Role> {
    let parts: Vec<&str> = dir
        .components()
        .filter_map(|component| component.as_os_str().to_str())
        .collect();
    match parts.as_slice() {
        ["shared", "kernel"] => Some(Role::Kernel),
        ["shared", "platform"] => Some(Role::Platform),
        ["shared", "web"] => Some(Role::Web),
        ["server"] => Some(Role::Server),
        ["xtask"] => Some(Role::Tooling),
        ["modules", module, layer] => Layer::from_dir(layer).map(|layer| Role::Module {
            module: (*module).to_owned(),
            layer,
        }),
        _ => None,
    }
}

/// Whether a crate with role `from` may (normally) depend on a crate with
/// role `to`. This function is the dependency rule. Inside a module,
/// dependencies point inward; a module never depends on another module;
/// only `server` sees them all, and bridges them.
pub fn may_depend_on(from: &Role, to: &Role) -> bool {
    match from {
        Role::Server => true,
        Role::Platform | Role::Web => *to == Role::Kernel,
        Role::Kernel | Role::Tooling => false,
        Role::Module { module, layer } => {
            let own = |wanted: Layer| matches!(to, Role::Module { module: m, layer: l } if m == module && *l == wanted);
            match layer {
                Layer::Contracts | Layer::Domain => *to == Role::Kernel,
                Layer::Application => {
                    *to == Role::Kernel || own(Layer::Domain) || own(Layer::Contracts)
                }
                Layer::Infrastructure => {
                    matches!(to, Role::Kernel | Role::Platform) || own(Layer::Domain)
                }
                Layer::Api => matches!(to, Role::Kernel | Role::Web) || own(Layer::Application),
            }
        }
    }
}

/// Whether `from` and `to` are crates of two different modules.
fn other_module(from: &Role, to: &Role) -> bool {
    matches!(
        (from, to),
        (Role::Module { module: a, .. }, Role::Module { module: b, .. }) if a != b
    )
}

/// What is wrong with the crate `from_name` depending on `to_name`, if
/// anything. `dev` is a dev-dependency, which is only held to the rule that
/// modules never depend on each other.
fn violation(from_name: &str, from: &Role, to_name: &str, to: &Role, dev: bool) -> Option<String> {
    if dev {
        return other_module(from, to).then(|| {
            format!(
                "{from_name} ({from}) depends on {to_name} ({to}) in its tests, but a module \
                 never depends on another module, not even in tests.{hint}",
                hint = hint(from, to),
            )
        });
    }
    (!may_depend_on(from, to)).then(|| {
        format!(
            "{from_name} ({from}) depends on {to_name} ({to}), but {rule}.{hint}",
            rule = rule(from),
            hint = hint(from, to),
        )
    })
}

/// What a role may depend on, for error messages.
fn rule(role: &Role) -> &'static str {
    match role {
        Role::Server => "server may depend on anything",
        Role::Platform | Role::Web => "shared crates may only depend on shared/kernel",
        Role::Kernel => "shared/kernel must not depend on other workspace crates",
        Role::Tooling => "xtask must not depend on workspace crates",
        Role::Module { layer, .. } => match layer {
            Layer::Contracts => "contracts may only depend on shared/kernel",
            Layer::Domain => "domain may only depend on shared/kernel",
            Layer::Application => {
                "application may only depend on shared/kernel and its own module's domain and contracts"
            }
            Layer::Infrastructure => {
                "infrastructure may only depend on shared/kernel, shared/platform and its own module's domain"
            }
            Layer::Api => {
                "api may only depend on shared/kernel, shared/web and its own module's application"
            }
        },
    }
}

/// Crates that bring I/O or a framework. Inner layers (kernel, contracts,
/// domain, application) must not depend on them. If one of these turns out
/// to be needed in an inner layer, that is an architecture decision: write
/// an ADR (docs/adr/) before changing this list.
///
/// Telemetry's crates are among them: inner layers record what happens
/// with `tracing` alone, and only `platform::telemetry` decides where it
/// goes (ADR 0017).
pub const FRAMEWORK_CRATES: &[&str] = &[
    "actix-web",
    "async-graphql",
    "async-graphql-axum",
    "aws-config",
    "aws-sdk-sqs",
    "axum",
    "axum-core",
    "diesel",
    "hyper",
    "lapin",
    "lettre",
    "opentelemetry",
    "opentelemetry-appender-tracing",
    "opentelemetry-otlp",
    "opentelemetry_sdk",
    "reqwest",
    "sea-orm",
    "sentry",
    "sqlx",
    "tokio",
    "tonic",
    "tower",
    "tower-http",
    "tracing-opentelemetry",
];

/// Checks the workspace at `root`. Returns one message per broken rule; each
/// says what is wrong and how to fix it.
pub fn check(root: &Path) -> Result<Vec<String>, String> {
    let metadata = cargo_metadata(root)?;
    let mut violations = Vec::new();

    let mut roles = HashMap::new();
    for package in &metadata.packages {
        let dir = package.manifest_path.parent().unwrap_or(Path::new(""));
        let relative = dir.strip_prefix(&metadata.workspace_root).unwrap_or(dir);
        match role_of(relative) {
            Some(role) => {
                roles.insert(package.name.as_str(), role);
            }
            None => violations.push(format!(
                "{name} lives in {dir}, where no crate is expected. Crates live in server/, \
                 xtask/, shared/<kernel|platform|web>/ or modules/<module>/<layer>/ with layer one \
                 of contracts, domain, application, infrastructure, api. Move it, or, if this is a \
                 new kind of crate, add it to xtask/src/architecture.rs and docs/architecture.md \
                 with an ADR.",
                name = package.name,
                dir = relative.display(),
            )),
        }
    }

    for package in &metadata.packages {
        let Some(role) = roles.get(package.name.as_str()) else {
            continue;
        };
        for dependency in &package.dependencies {
            let dev = dependency.kind.as_deref() == Some("dev");
            match roles.get(dependency.name.as_str()) {
                Some(target) => violations.extend(violation(
                    &package.name,
                    role,
                    &dependency.name,
                    target,
                    dev,
                )),
                None if !dev
                    && role.is_inner()
                    && FRAMEWORK_CRATES.contains(&dependency.name.as_str()) =>
                {
                    violations.push(format!(
                        "{from} ({role}) depends on {dep}, which brings I/O or a framework into an \
                         inner layer. Define a trait (a port) in the domain and implement it in the \
                         module's infrastructure or api crate instead.",
                        from = package.name,
                        dep = dependency.name,
                    ));
                }
                None => {}
            }
        }
    }

    violations.extend(check_migrations(root)?);
    Ok(violations)
}

/// Extra advice for the most common mistakes.
fn hint(from: &Role, to: &Role) -> &'static str {
    match (from, to) {
        (Role::Module { module: a, .. }, Role::Module { module: b, .. }) if a != b => {
            " Modules are independent: define the port you need in your own domain, in your own \
             words, and let the other module offer what it has in its contracts crate. A bridge \
             in server/src/bridges/ then implements your port with the other module's contract; \
             server/src/bridges/orders.rs's UsersCustomerDirectory is the example. In tests, \
             use a fake of your own port."
        }
        (
            Role::Module { .. },
            Role::Module {
                layer: Layer::Infrastructure,
                ..
            },
        ) => {
            " Depend on the port (a trait in the domain) instead; server/src/modules.rs \
             decides which adapter implements it."
        }
        _ => "",
    }
}

/// Each module keeps its migrations in `infrastructure/migrations`, named
/// `<UTC timestamp>_<description>.sql`, and its migration history in its own
/// schema (configured in `infrastructure/sqlx.toml`).
fn check_migrations(root: &Path) -> Result<Vec<String>, String> {
    let mut violations = Vec::new();
    for module_dir in entries(&root.join("modules"))? {
        if !module_dir.is_dir() {
            continue;
        }
        let module = file_name(&module_dir);
        let infrastructure = module_dir.join("infrastructure");
        let migrations = infrastructure.join("migrations");
        if !migrations.is_dir() {
            continue;
        }

        for file in entries(&migrations)? {
            let name = file_name(&file);
            if !is_migration_file_name(&name) {
                violations.push(format!(
                    "modules/{module}/infrastructure/migrations/{name} is not named \
                     <UTC timestamp>_<snake_case_description>.sql (for example \
                     20270101120000_add_user_avatar.sql). Make the timestamp with \
                     `date -u +%Y%m%d%H%M%S`."
                ));
            }
        }

        let config = fs::read_to_string(infrastructure.join("sqlx.toml")).unwrap_or_default();
        if !has_own_migration_history(&config, &module) {
            violations.push(format!(
                "modules/{module}/infrastructure/sqlx.toml must contain\n\n    [migrate]\n    \
                 create-schemas = [\"{module}\"]\n    table-name = \"{module}._sqlx_migrations\"\n\n\
                 so this module's migration history lives in its own schema rather than in a \
                 table shared with other modules."
            ));
        }
    }
    Ok(violations)
}

fn is_migration_file_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".sql") else {
        return false;
    };
    let stem = stem
        .strip_suffix(".up")
        .or_else(|| stem.strip_suffix(".down"))
        .unwrap_or(stem);
    let Some((version, description)) = stem.split_once('_') else {
        return false;
    };
    version.len() == 14
        && version.bytes().all(|byte| byte.is_ascii_digit())
        && !description.is_empty()
        && description
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// Whether a `sqlx.toml` puts the migration history in the module's schema.
fn has_own_migration_history(config: &str, module: &str) -> bool {
    let compact: String = config
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    let table = format!("table-name=\"{module}._sqlx_migrations\"");
    let schema = format!("\"{module}\"");
    let creates_schema = compact
        .split("create-schemas=[")
        .nth(1)
        .and_then(|rest| rest.split(']').next())
        .is_some_and(|list| list.contains(&schema));
    compact.contains(&table) && creates_schema
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = fs::read_dir(dir)
        .map_err(|err| format!("could not read {}: {err}", dir.display()))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("could not read {}: {err}", dir.display()))?;
    paths.sort();
    Ok(paths)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    /// The package name, even when the dependency is renamed.
    name: String,
    /// `None` for normal dependencies, `"dev"` or `"build"` otherwise.
    kind: Option<String>,
}

fn cargo_metadata(root: &Path) -> Result<Metadata, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into());
    let output = Command::new(&cargo)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(root)
        .output()
        .map_err(|err| {
            format!(
                "could not run `{} metadata` in {}: {err}",
                Path::new(&cargo).display(),
                root.display()
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|err| format!("could not parse cargo metadata: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(name: &str, layer: Layer) -> Role {
        Role::Module {
            module: name.to_owned(),
            layer,
        }
    }

    #[test]
    fn roles_come_from_directories() {
        assert_eq!(role_of(Path::new("shared/kernel")), Some(Role::Kernel));
        assert_eq!(role_of(Path::new("server")), Some(Role::Server));
        assert_eq!(
            role_of(Path::new("modules/users/domain")),
            Some(module("users", Layer::Domain))
        );
        assert_eq!(role_of(Path::new("modules/users/helpers")), None);
        assert_eq!(role_of(Path::new("libs/thing")), None);
    }

    #[test]
    fn inside_a_module_dependencies_point_inwards() {
        use Layer::*;
        let allowed = [
            (Api, Application),
            (Application, Domain),
            (Application, Contracts),
            (Infrastructure, Domain),
        ];
        let forbidden = [
            (Domain, Application),
            (Domain, Infrastructure),
            (Contracts, Domain),
            (Application, Infrastructure),
            (Application, Api),
            (Infrastructure, Application),
            (Infrastructure, Api),
            (Api, Domain),
            (Api, Infrastructure),
        ];
        for (from, to) in allowed {
            assert!(
                may_depend_on(&module("m", from), &module("m", to)),
                "{from:?} -> {to:?}"
            );
        }
        for (from, to) in forbidden {
            assert!(
                !may_depend_on(&module("m", from), &module("m", to)),
                "{from:?} -> {to:?}"
            );
        }
    }

    #[test]
    fn a_module_never_depends_on_another_module() {
        use Layer::*;
        let layers = [Contracts, Domain, Application, Infrastructure, Api];
        for from in layers {
            for to in layers {
                assert!(
                    !may_depend_on(&module("orders", from), &module("users", to)),
                    "orders {from:?} -> users {to:?}"
                );
            }
        }
    }

    #[test]
    fn not_even_in_tests() {
        use Layer::*;
        let orders = module("orders", Infrastructure);

        let other = violation(
            "orders-infrastructure",
            &orders,
            "users-contracts",
            &module("users", Contracts),
            true,
        );
        let own = violation(
            "orders-application",
            &module("orders", Application),
            "orders-infrastructure",
            &orders,
            true,
        );

        let other = other.expect("a test that uses another module is refused");
        assert!(other.contains("not even in tests"), "{other}");
        assert!(other.contains("server/src/bridges/"), "{other}");
        assert_eq!(own, None, "a test may use any adapter of its own module");
    }

    #[test]
    fn shared_crates_and_the_server() {
        use Layer::*;
        assert!(may_depend_on(
            &Role::Server,
            &module("users", Infrastructure)
        ));
        assert!(may_depend_on(&Role::Web, &Role::Kernel));
        assert!(may_depend_on(
            &module("users", Infrastructure),
            &Role::Platform
        ));
        assert!(!may_depend_on(&Role::Kernel, &Role::Web));
        assert!(!may_depend_on(&Role::Platform, &module("users", Domain)));
        assert!(!may_depend_on(&module("users", Domain), &Role::Platform));
        assert!(!may_depend_on(&module("users", Api), &Role::Platform));
        assert!(!may_depend_on(&module("users", Api), &Role::Server));
    }

    #[test]
    fn migration_file_names() {
        assert!(is_migration_file_name("20261204000001_create_users.sql"));
        assert!(is_migration_file_name("20261204000001_create_users.up.sql"));
        assert!(is_migration_file_name(
            "20261204000001_create_users.down.sql"
        ));
        assert!(!is_migration_file_name("1_create_users.sql"));
        assert!(!is_migration_file_name("20261204000001-create-users.sql"));
        assert!(!is_migration_file_name("20261204000001_CreateUsers.sql"));
        assert!(!is_migration_file_name("20261204000001_create_users.txt"));
    }

    #[test]
    fn migration_history_must_live_in_the_modules_schema() {
        let good = "# comment\n[migrate]\ncreate-schemas = [\"users\"]\ntable-name = \"users._sqlx_migrations\"\n";
        assert!(has_own_migration_history(good, "users"));
        assert!(!has_own_migration_history(good, "orders"));
        assert!(!has_own_migration_history("", "users"));
        assert!(!has_own_migration_history(
            "[migrate]\ntable-name = \"users._sqlx_migrations\"\n",
            "users"
        ));
    }
}
