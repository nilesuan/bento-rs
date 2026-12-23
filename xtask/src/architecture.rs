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
//! ([`may_depend_on`]) and, for an inner layer, which other crates it may
//! use: only those on [`INNER_CRATES`], which do no I/O and bring no
//! framework ([`refusal`], ADR 0082). Dev-dependencies are held to one rule
//! only: a module never depends on another module, not even in its tests.
//! Within its own module, a test may use any adapter. docs/architecture.md
//! explains the reasons.

use std::{
    collections::{HashMap, HashSet},
    fmt, fs,
    path::{Path, PathBuf},
};

use crate::metadata::cargo_metadata;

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

/// The crates outside the workspace that an inner layer (kernel, contracts,
/// domain, application) may use, in its code or its build script, each
/// with what the inner layers use it for. Every other crate is refused
/// there (ADR 0082), so a crate that nobody thought of fails rather than
/// passes.
///
/// Each one does no I/O and brings no framework, itself or through the
/// crates it brings: the check reads direct dependencies only, so listing
/// a crate vouches for what it brings. A crate that meets that condition
/// joins the list in the pull request that needs it; one on
/// [`FRAMEWORK_CRATES`] never does. getrandom and uuid read the operating
/// system's generator and clock, which reaches no service and needs no
/// setting or runtime: the domains make UUIDv7 IDs (ADR 0028), which read
/// both, and uuid's `v7` brings getrandom anyway.
pub const INNER_CRATES: &[(&str, &str)] = &[
    (
        "async-trait",
        "ports are `#[async_trait]` traits, used as `Arc<dyn Port>` (ADR 0002)",
    ),
    (
        "base64",
        "writes bytes as text: page cursors and secret tokens",
    ),
    (
        "getrandom",
        "secret tokens' bytes, from the generator that uuid's `v7` reads anyway",
    ),
    ("hmac", "keyed hashes: identity's attempt keys"),
    (
        "serde",
        "derives how plain data is written and read, with no format of its own",
    ),
    (
        "serde_json",
        "JSON values in memory: policy documents and job payloads",
    ),
    (
        "sha2",
        "SHA-256: tokens' hashes, rollouts' shares and built-ins' derived IDs",
    ),
    (
        "thiserror",
        "derives the domain errors' `Error` and `Display`",
    ),
    (
        "time",
        "dates and times, which the kernel's `Timestamp` and `TimeDelta` wrap (ADR 0058)",
    ),
    (
        "tracing",
        "events and spans, which only `platform::telemetry` sends anywhere (ADR 0017)",
    ),
    (
        "uuid",
        "IDs: UUIDv7, from the clock and the system's generator (ADR 0028)",
    ),
    (
        "vstd",
        "Verus's library: the contracts and proofs that `cargo xtask prove` checks, in kernel \
         and the domains alone (ADR 0091)",
    ),
];

/// Crates that bring I/O or a framework. An inner layer is refused every
/// crate that [`INNER_CRATES`] does not list; one of these is refused with
/// a message that says it brings I/O or a framework, and never joins
/// `INNER_CRATES`. If one turns out to be needed in an inner layer, that is
/// an architecture decision: write an ADR (docs/adr/) first.
///
/// Telemetry's crates are among them: inner layers record what happens
/// with `tracing` alone, and only `platform::telemetry` decides where it
/// goes (ADR 0017). So are utoipa's: only `web`, the `api` crates and
/// `server` describe the REST API (ADR 0078).
pub const FRAMEWORK_CRATES: &[&str] = &[
    "actix-web",
    "async-graphql",
    "async-graphql-axum",
    "async-graphql-value",
    "aws-config",
    "aws-sdk-sesv2",
    "aws-sdk-sqs",
    "axum",
    "axum-core",
    "diesel",
    "dotenvy",
    "http-body-util",
    "hyper",
    "lapin",
    "lettre",
    "object_store",
    "opentelemetry",
    "opentelemetry-appender-tracing",
    "opentelemetry-otlp",
    "opentelemetry_sdk",
    "redis",
    "reqwest",
    "rustls",
    "sea-orm",
    "sentry",
    "sqlx",
    "tempfile",
    "tokio",
    "tonic",
    "tower",
    "tower-http",
    "tracing-opentelemetry",
    "tracing-subscriber",
    "utoipa",
    "utoipa-axum",
];

/// What a dependency is for, as `cargo metadata` says: the crate's own
/// code, its build script, or its tests, benchmarks and examples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DependencyKind {
    Normal,
    Build,
    Dev,
}

impl DependencyKind {
    /// The kind that `cargo metadata` names: none for a normal dependency.
    /// A kind it does not know yet counts as normal, so it is checked.
    fn from_metadata(kind: Option<&str>) -> Self {
        match kind {
            Some("dev") => Self::Dev,
            Some("build") => Self::Build,
            _ => Self::Normal,
        }
    }
}

/// Why an inner layer may not use a crate from outside the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// It is on [`FRAMEWORK_CRATES`]: it brings I/O or a framework.
    Framework,
    /// It is on neither list: nobody has vouched that it brings neither.
    Unlisted,
}

/// Why a crate with role `role` may not use `name`, a crate from outside
/// the workspace, as a dependency of `kind`, if it may not. This function
/// is rule 2: an inner layer uses, in its code and its build script, only
/// the crates on [`INNER_CRATES`]. Its tests, and the outer layers, may use
/// any crate.
fn refusal(role: &Role, name: &str, kind: DependencyKind) -> Option<Refusal> {
    if kind == DependencyKind::Dev || !role.is_inner() {
        None
    } else if FRAMEWORK_CRATES.contains(&name) {
        Some(Refusal::Framework)
    } else if INNER_CRATES.iter().any(|(listed, _)| *listed == name) {
        None
    } else {
        Some(Refusal::Unlisted)
    }
}

/// What is wrong with the crate `from_name` using `to_name`, a crate from
/// outside the workspace, as a dependency of `kind`, if anything.
fn external_violation(
    from_name: &str,
    from: &Role,
    to_name: &str,
    kind: DependencyKind,
) -> Option<String> {
    let section = match kind {
        DependencyKind::Build => " (in [build-dependencies])",
        DependencyKind::Normal | DependencyKind::Dev => "",
    };
    refusal(from, to_name, kind).map(|refusal| match refusal {
        Refusal::Framework => format!(
            "{from_name} ({from}) depends on {to_name}{section}, which brings I/O or a framework \
             into an inner layer. Define a trait (a port) in the domain and implement it in the \
             module's infrastructure or api crate instead."
        ),
        Refusal::Unlisted => format!(
            "{from_name} ({from}) depends on {to_name}{section}, which is not on INNER_CRATES: an \
             inner layer uses only the crates listed there, each known to do no I/O and to bring \
             no framework (ADR 0082). If {to_name} does neither, itself or through the crates it \
             brings, add it to INNER_CRATES in xtask/src/architecture.rs, with what the inner \
             layers use it for, in the pull request that needs it: (\"{to_name}\", \"<what \
             for>\"). If it does, define a trait (a port) in the domain and implement it in the \
             module's infrastructure or api crate instead."
        ),
    })
}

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

    let members: HashSet<&str> = metadata
        .packages
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    for package in &metadata.packages {
        let Some(role) = roles.get(package.name.as_str()) else {
            continue;
        };
        for dependency in &package.dependencies {
            let kind = DependencyKind::from_metadata(dependency.kind.as_deref());
            match roles.get(dependency.name.as_str()) {
                Some(target) => violations.extend(violation(
                    &package.name,
                    role,
                    &dependency.name,
                    target,
                    kind == DependencyKind::Dev,
                )),
                // A crate of the workspace where none is expected, which
                // is reported above with where it goes.
                None if members.contains(dependency.name.as_str()) => {}
                None => violations.extend(external_violation(
                    &package.name,
                    role,
                    &dependency.name,
                    kind,
                )),
            }
        }
    }

    violations.extend(check_migrations(root)?);
    violations.extend(crate::authorization::check(root)?);
    violations.extend(crate::agents::check(root));
    violations.extend(crate::links::check(root));
    violations.extend(crate::workflows::check(root));
    violations.extend(crate::fuzzing::check(root));
    violations.extend(crate::prove::check(&metadata)?);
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
/// schema (configured in `infrastructure/sqlx.toml`). Its build script,
/// `infrastructure/build.rs`, has Cargo compile the crate again when either
/// changes ([ADR 0055](../../docs/adr/0055-a-build-script-watches-the-migrations.md)).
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

        let script = fs::read_to_string(infrastructure.join("build.rs")).unwrap_or_default();
        if !reruns_on_migration_changes(&script) {
            violations.push(format!(
                "modules/{module}/infrastructure/build.rs must print \
                 `cargo::rerun-if-changed=migrations` and `cargo::rerun-if-changed=sqlx.toml`. \
                 `sqlx::migrate!` embeds the migrations, and the settings in sqlx.toml, as the \
                 crate compiles, and Cargo compiles it again for a new migration, or for a change \
                 to sqlx.toml alone, only when its build script names them. Without those lines, \
                 an incremental build can leave a new migration out of the binary and the tests, \
                 without a word. Copy modules/users/infrastructure/build.rs there."
            ));
        }
    }
    Ok(violations)
}

/// What a module's build script prints, after the `cargo::` (or the older
/// `cargo:`) that starts each of Cargo's instructions, so that Cargo compiles
/// the crate again when a migration is added or `sqlx.toml` changes.
const RERUNS: [&str; 2] = ["rerun-if-changed=migrations", "rerun-if-changed=sqlx.toml"];

/// Whether a build script prints both of [`RERUNS`], each written out whole
/// in a string that `println!` prints. The script is read as Rust's tokens,
/// so a line commented out does not count.
fn reruns_on_migration_changes(script: &str) -> bool {
    let printed = printed_lines(script);
    RERUNS.iter().all(|rerun| {
        printed.iter().any(|line| {
            line.strip_prefix("cargo::")
                .or_else(|| line.strip_prefix("cargo:"))
                == Some(*rerun)
        })
    })
}

/// The lines that `code` prints with `println!` and a string, wherever it
/// does: each line of the string that a `println!` starts with. Nothing if
/// `code` is not made of Rust's tokens.
fn printed_lines(code: &str) -> Vec<String> {
    use syn::parse::Parser;

    fn every_line(input: syn::parse::ParseStream<'_>) -> syn::Result<Vec<String>> {
        input.step(|cursor| {
            let mut lines = Vec::new();
            let end = printed_in(*cursor, &mut lines);
            Ok((lines, end))
        })
    }
    every_line.parse_str(code).unwrap_or_default()
}

/// Adds to `lines` what is printed from `cursor` to the end of its group,
/// skipping arguments to other macros, and returns the cursor at that end.
fn printed_in<'c>(
    mut cursor: syn::buffer::Cursor<'c>,
    lines: &mut Vec<String>,
) -> syn::buffer::Cursor<'c> {
    loop {
        if let Some((inside, _, _, after)) = cursor.any_group() {
            printed_in(inside, lines);
            cursor = after;
        } else if let Some((name, after)) = cursor.ident() {
            if let Some((bang, arguments)) = after.punct()
                && bang.as_char() == '!'
                && let Some((arguments, _, _, end)) = arguments.any_group()
                // Keywords can precede a negated expression, as in `if !{ ... }`.
                && syn::parse_str::<syn::Ident>(&name.to_string()).is_ok()
            {
                if name == "println" {
                    if let Some(text) = first_string(arguments) {
                        lines.extend(text.lines().map(str::to_owned));
                    }
                    printed_in(arguments, lines);
                }
                cursor = end;
            } else {
                cursor = after;
            }
        } else if let Some((_, after)) = cursor.token_tree() {
            cursor = after;
        } else {
            return cursor;
        }
    }
}

/// The string that a macro's arguments start with.
fn first_string(arguments: syn::buffer::Cursor<'_>) -> Option<String> {
    match syn::Lit::new(arguments.literal()?.0) {
        syn::Lit::Str(text) => Some(text.value()),
        _ => None,
    }
}

pub(crate) fn is_migration_file_name(name: &str) -> bool {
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
        && is_migration_description(description)
}

/// Whether `text` may be what the name of a migration says after its version.
pub(crate) fn is_migration_description(text: &str) -> bool {
    !text.is_empty()
        && text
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

/// The entries of `dir`, sorted.
pub(crate) fn entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = fs::read_dir(dir)
        .map_err(|err| format!("could not read {}: {err}", dir.display()))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("could not read {}: {err}", dir.display()))?;
    paths.sort();
    Ok(paths)
}

/// The last part of `path`, lossily as text.
pub(crate) fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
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
    fn only_the_outer_layers_describe_the_api() {
        use Layer::*;
        for crate_name in ["utoipa", "utoipa-axum"] {
            let refused = external_violation(
                "orders-domain",
                &module("orders", Domain),
                crate_name,
                DependencyKind::Normal,
            )
            .expect("a domain crate that describes the API is refused");
            assert!(
                refused.contains(&format!(
                    "orders-domain (modules/orders/domain) depends on {crate_name}, which \
                     brings I/O or a framework into an inner layer"
                )),
                "{refused}"
            );
            assert!(refused.contains("Define a trait (a port)"), "{refused}");
            for inner in [Contracts, Application] {
                assert!(
                    external_violation(
                        "orders-x",
                        &module("orders", inner),
                        crate_name,
                        DependencyKind::Normal,
                    )
                    .is_some(),
                    "{inner:?} -> {crate_name}"
                );
            }
            assert!(
                external_violation("kernel", &Role::Kernel, crate_name, DependencyKind::Normal)
                    .is_some()
            );
            for outer in [Role::Web, Role::Server, module("orders", Api)] {
                assert_eq!(
                    external_violation("outer", &outer, crate_name, DependencyKind::Normal),
                    None,
                    "{outer:?} -> {crate_name}"
                );
            }
        }
        assert_eq!(
            external_violation(
                "orders-domain",
                &module("orders", Domain),
                "serde",
                DependencyKind::Normal
            ),
            None
        );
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

    /// The build script that the message tells a module to copy.
    const USERS_BUILD_SCRIPT: &str = include_str!("../../modules/users/infrastructure/build.rs");

    #[test]
    fn a_build_script_reruns_when_the_migrations_or_their_settings_change() {
        const MIGRATIONS: &str = "println!(\"cargo::rerun-if-changed=migrations\");";
        const SETTINGS: &str = "println!(\"cargo::rerun-if-changed=sqlx.toml\");";
        let main = |lines: &[&str]| format!("fn main() {{\n    {}\n}}\n", lines.join("\n    "));

        assert!(reruns_on_migration_changes(USERS_BUILD_SCRIPT));
        assert!(reruns_on_migration_changes(&main(&[SETTINGS, MIGRATIONS])));
        let single_colons = main(&[MIGRATIONS, SETTINGS]).replace("cargo::", "cargo:");
        assert!(
            reruns_on_migration_changes(&single_colons),
            "{single_colons}"
        );
        let in_a_block = main(&["if true {", MIGRATIONS, SETTINGS, "}"]);
        assert!(reruns_on_migration_changes(&in_a_block), "{in_a_block}");
        let in_a_negated_block = main(&["if !{", MIGRATIONS, SETTINGS, "false } {}"]);
        assert!(
            reruns_on_migration_changes(&in_a_negated_block),
            "{in_a_negated_block}"
        );

        let unbalanced = main(&[MIGRATIONS, SETTINGS]).replace('}', "");
        for refused in [
            String::new(),
            main(&[MIGRATIONS]),
            main(&[SETTINGS]),
            main(&[&format!("// {MIGRATIONS}"), SETTINGS]),
            main(&[&format!("/* {MIGRATIONS} */"), SETTINGS]),
            main(&[&MIGRATIONS.replace("println", "eprintln"), SETTINGS]),
            main(&[
                &MIGRATIONS.replace("migrations", "migrations/old"),
                SETTINGS,
            ]),
            unbalanced,
        ] {
            assert!(!reruns_on_migration_changes(&refused), "{refused}");
        }
    }

    #[test]
    fn a_module_with_migrations_has_a_build_script_that_watches_them() {
        let fixture = crate::Fixture::new();
        fixture.write(
            "modules/billing/infrastructure/migrations/20270101120000_create_invoices.sql",
            "",
        );
        fixture.write(
            "modules/billing/infrastructure/sqlx.toml",
            "[migrate]\ncreate-schemas = [\"billing\"]\ntable-name = \"billing._sqlx_migrations\"\n",
        );
        // A module without migrations needs no build script.
        fixture.write("modules/reports/infrastructure/src/lib.rs", "");

        let found = check_migrations(&fixture.0).expect("the fixture can be read");
        assert_eq!(found.len(), 1, "{found:#?}");
        let missing = &found[0];
        assert!(
            missing.starts_with(
                "modules/billing/infrastructure/build.rs must print \
                 `cargo::rerun-if-changed=migrations` and `cargo::rerun-if-changed=sqlx.toml`."
            ) && missing.contains("an incremental build can leave a new migration out")
                && missing.ends_with("Copy modules/users/infrastructure/build.rs there."),
            "{missing}"
        );

        for script in [
            r#"fn main() { println!("cargo::rerun-if-changed=migrations"); }"#,
            r#"fn main() {
                println!("cargo::rerun-if-changed=migrations");
                let _ = stringify!(println!("cargo::rerun-if-changed=sqlx.toml"));
            }"#,
        ] {
            fixture.write("modules/billing/infrastructure/build.rs", script);
            assert_eq!(
                check_migrations(&fixture.0),
                Ok(found.clone()),
                "a script that does not watch sqlx.toml is refused the same way: {script}"
            );
        }

        fixture.write(
            "modules/billing/infrastructure/build.rs",
            USERS_BUILD_SCRIPT,
        );
        assert_eq!(check_migrations(&fixture.0), Ok(Vec::new()));
    }

    /// The roles that must stay free of I/O and frameworks.
    fn inner_roles() -> [Role; 4] {
        [
            Role::Kernel,
            module("users", Layer::Contracts),
            module("users", Layer::Domain),
            module("users", Layer::Application),
        ]
    }

    /// The roles that may use any crate.
    fn outer_roles() -> [Role; 6] {
        [
            Role::Platform,
            Role::Web,
            Role::Server,
            Role::Tooling,
            module("users", Layer::Infrastructure),
            module("users", Layer::Api),
        ]
    }

    /// Crates of the workspace for I/O, transport or a framework, which
    /// FRAMEWORK_CRATES left out before ADR 0082: an inner layer that used
    /// one passed.
    const ONCE_MISSED: [&str; 9] = [
        "redis",
        "object_store",
        "aws-sdk-sesv2",
        "rustls",
        "dotenvy",
        "tempfile",
        "http-body-util",
        "async-graphql-value",
        "tracing-subscriber",
    ];

    #[test]
    fn io_crates_stay_out_of_inner_layers_as_tokio_does() {
        use DependencyKind::*;
        for role in inner_roles() {
            for name in ["tokio"].into_iter().chain(ONCE_MISSED) {
                for kind in [Normal, Build] {
                    assert_eq!(
                        refusal(&role, name, kind),
                        Some(Refusal::Framework),
                        "{name} as a {kind:?} dependency of {role}"
                    );
                }
            }
        }

        let domain = module("users", Layer::Domain);
        for name in ["tokio", "redis", "object_store", "aws-sdk-sesv2"] {
            assert_eq!(
                external_violation("users-domain", &domain, name, Normal),
                Some(format!(
                    "users-domain (modules/users/domain) depends on {name}, which brings I/O or a \
                     framework into an inner layer. Define a trait (a port) in the domain and \
                     implement it in the module's infrastructure or api crate instead."
                ))
            );
        }
        let built = external_violation("users-domain", &domain, "redis", Build)
            .expect("a build script is held to the list too");
        assert!(
            built.starts_with(
                "users-domain (modules/users/domain) depends on redis (in [build-dependencies]), \
                 which brings I/O or a framework into an inner layer."
            ),
            "{built}"
        );
    }

    #[test]
    fn outer_layers_and_tests_may_use_any_crate() {
        use DependencyKind::*;
        assert_eq!(
            refusal(&module("users", Layer::Infrastructure), "redis", Normal),
            None
        );
        for name in ["tokio", "proptest"] {
            assert_eq!(
                refusal(&module("users", Layer::Domain), name, Dev),
                None,
                "{name} in a domain's tests"
            );
        }
        for role in inner_roles() {
            for name in ["tokio", "redis", "bytes", "proptest"] {
                assert_eq!(refusal(&role, name, Dev), None, "{name} in {role}'s tests");
            }
        }
        for role in outer_roles() {
            for name in ["tokio", "redis", "bytes", "anyhow"] {
                for kind in [Normal, Build, Dev] {
                    assert_eq!(refusal(&role, name, kind), None, "{name} in {role}");
                }
            }
        }
    }

    #[test]
    fn an_inner_layer_uses_only_the_crates_it_lists() {
        use DependencyKind::*;
        for role in inner_roles() {
            for (name, _) in INNER_CRATES {
                for kind in [Normal, Build] {
                    assert_eq!(refusal(&role, name, kind), None, "{name} in {role}");
                }
            }
            for name in ["bytes", "anyhow", "argon2", "jsonwebtoken", "syn"] {
                for kind in [Normal, Build] {
                    assert_eq!(
                        refusal(&role, name, kind),
                        Some(Refusal::Unlisted),
                        "{name} as a {kind:?} dependency of {role}"
                    );
                }
            }
        }
        assert_eq!(
            refusal(&module("users", Layer::Infrastructure), "bytes", Normal),
            None
        );

        let domain = module("users", Layer::Domain);
        assert_eq!(
            external_violation("users-domain", &domain, "bytes", Normal),
            Some(
                "users-domain (modules/users/domain) depends on bytes, which is not on \
                 INNER_CRATES: an inner layer uses only the crates listed there, each known to do \
                 no I/O and to bring no framework (ADR 0082). If bytes does neither, itself or \
                 through the crates it brings, add it to INNER_CRATES in \
                 xtask/src/architecture.rs, with what the inner layers use it for, in the pull \
                 request that needs it: (\"bytes\", \"<what for>\"). If it does, define a trait \
                 (a port) in the domain and implement it in the module's infrastructure or api \
                 crate instead."
                    .to_owned()
            )
        );
        let built = external_violation("kernel", &Role::Kernel, "bytes", Build)
            .expect("a build script is held to the list too");
        assert!(
            built.starts_with(
                "kernel (shared/kernel) depends on bytes (in [build-dependencies]), which is not \
                 on INNER_CRATES"
            ) && built.contains("(ADR 0082)"),
            "{built}"
        );
        assert_eq!(
            external_violation(
                "users-infrastructure",
                &module("users", Layer::Infrastructure),
                "bytes",
                Normal
            ),
            None
        );
    }

    #[test]
    fn each_listed_crate_says_why_and_neither_list_holds_the_others() {
        for (name, why) in INNER_CRATES {
            assert!(
                !why.trim().is_empty(),
                "say why the inner layers use {name}"
            );
            assert!(
                !FRAMEWORK_CRATES.contains(name),
                "{name} brings I/O or a framework, so it cannot be on INNER_CRATES"
            );
        }
        let names: Vec<&str> = INNER_CRATES.iter().map(|(name, _)| *name).collect();
        for (list, names) in [
            ("INNER_CRATES", &names[..]),
            ("FRAMEWORK_CRATES", FRAMEWORK_CRATES),
        ] {
            assert!(
                names.windows(2).all(|pair| pair[0] < pair[1]),
                "{list} holds each crate once, in alphabetical order, so that a review sees each \
                 one: {names:?}"
            );
        }
    }

    #[test]
    fn cargo_metadata_names_the_kinds() {
        assert_eq!(DependencyKind::from_metadata(None), DependencyKind::Normal);
        assert_eq!(
            DependencyKind::from_metadata(Some("build")),
            DependencyKind::Build
        );
        assert_eq!(
            DependencyKind::from_metadata(Some("dev")),
            DependencyKind::Dev
        );
        assert_eq!(
            DependencyKind::from_metadata(Some("something-new")),
            DependencyKind::Normal,
            "a kind it does not know is checked"
        );
    }

    /// A crate's manifest: its `[package]`, then `rest`.
    fn manifest(name: &str, rest: &str) -> String {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n{rest}")
    }

    #[test]
    fn the_check_holds_an_inner_crates_code_and_build_script_to_the_list() {
        let fixture = crate::Fixture::new();
        fixture.write(
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"modules/users/domain\", \
             \"modules/users/infrastructure\", \"libs/thing\"]\n",
        );
        fixture.write(
            "modules/users/domain/Cargo.toml",
            &manifest(
                "users-domain",
                "[dependencies]\n\
                 aws-sdk-sesv2 = \"1\"\n\
                 object_store = \"0.14\"\n\
                 redis = \"1\"\n\
                 tokio = \"1\"\n\
                 uuid = \"1\"\n\
                 # Renamed: the check reads the package's name.\n\
                 buffers = { package = \"bytes\", version = \"1\" }\n\
                 # A crate of the workspace where none is expected: reported as such.\n\
                 thing = { path = \"../../../libs/thing\" }\n\
                 \n\
                 [build-dependencies]\n\
                 bytes = \"1\"\n\
                 \n\
                 [dev-dependencies]\n\
                 proptest = \"1\"\n\
                 tokio = \"1\"\n",
            ),
        );
        fixture.write(
            "modules/users/infrastructure/Cargo.toml",
            &manifest(
                "users-infrastructure",
                "[dependencies]\nbytes = \"1\"\nredis = \"1\"\n",
            ),
        );
        fixture.write("libs/thing/Cargo.toml", &manifest("thing", ""));
        for library in [
            "modules/users/domain",
            "modules/users/infrastructure",
            "libs/thing",
        ] {
            fixture.write(&format!("{library}/src/lib.rs"), "");
        }

        let found = check(&fixture.0).expect("the fixture can be read");
        let refused = |dependency: &str, why: &str| {
            format!("users-domain (modules/users/domain) depends on {dependency}, which {why}")
        };
        let framework = "brings I/O or a framework into an inner layer.";
        let unlisted = "is not on INNER_CRATES";
        let expected = [
            "thing lives in libs/thing, where no crate is expected.".to_owned(),
            refused("aws-sdk-sesv2", framework),
            refused("object_store", framework),
            refused("redis", framework),
            refused("tokio", framework),
            refused("bytes", unlisted),
            refused("bytes (in [build-dependencies])", unlisted),
        ];
        for start in &expected {
            assert_eq!(
                found
                    .iter()
                    .filter(|message| message.starts_with(start.as_str()))
                    .count(),
                1,
                "{start}\n\n{found:#?}"
            );
        }
        assert_eq!(found.len(), expected.len(), "{found:#?}");
    }

    /// A dependency that a feature turns on, or that one platform alone
    /// builds, is named in the manifest all the same: the check holds it
    /// to the list, whether or not anything turns the feature on.
    #[test]
    fn the_check_holds_what_a_feature_or_a_platform_brings_to_the_list() {
        let fixture = crate::Fixture::new();
        fixture.write(
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"modules/users/domain\"]\n",
        );
        fixture.write(
            "modules/users/domain/Cargo.toml",
            &manifest(
                "users-domain",
                "[features]\n\
                 errors = [\"dep:anyhow\"]\n\
                 tls = [\"dep:rustls\"]\n\
                 \n\
                 [dependencies]\n\
                 anyhow = { version = \"1\", optional = true }\n\
                 rustls = { version = \"0.23\", optional = true }\n\
                 uuid = { version = \"1\", optional = true }\n\
                 \n\
                 [target.'cfg(unix)'.dependencies]\n\
                 dotenvy = \"0.15\"\n",
            ),
        );
        fixture.write("modules/users/domain/src/lib.rs", "");

        let found = check(&fixture.0).expect("the fixture can be read");
        let refused = |dependency: &str, why: &str| {
            format!("users-domain (modules/users/domain) depends on {dependency}, which {why}")
        };
        let framework = "brings I/O or a framework into an inner layer.";
        let expected = [
            refused("anyhow", "is not on INNER_CRATES"),
            refused("dotenvy", framework),
            refused("rustls", framework),
        ];
        for start in &expected {
            assert_eq!(
                found
                    .iter()
                    .filter(|message| message.starts_with(start.as_str()))
                    .count(),
                1,
                "{start}\n\n{found:#?}"
            );
        }
        assert_eq!(found.len(), expected.len(), "{found:#?}");
    }
}
