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

/// Crates that bring I/O or a framework. Inner layers (kernel, contracts,
/// domain, application) must not depend on them. If one of these turns out
/// to be needed in an inner layer, that is an architecture decision: write
/// an ADR (docs/adr/) before changing this list.
///
/// Telemetry's crates are among them: inner layers record what happens
/// with `tracing` alone, and only `platform::telemetry` decides where it
/// goes (ADR 0017). So are utoipa's: only `web`, the `api` crates and
/// `server` describe the REST API (ADR 0078).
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
    "utoipa",
    "utoipa-axum",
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
                None => violations.extend(framework_violation(
                    &package.name,
                    role,
                    &dependency.name,
                    dev,
                )),
            }
        }
    }

    violations.extend(check_migrations(root)?);
    violations.extend(crate::authorization::check(root)?);
    violations.extend(crate::agents::check(root));
    violations.extend(crate::workflows::check(root));
    violations.extend(crate::prove::check(&metadata)?);
    Ok(violations)
}

/// Why `from`, of `role`, may not depend on `dependency`, a crate outside
/// the workspace, or `None` when it may: an inner layer may not use one of
/// [`FRAMEWORK_CRATES`], except in its tests.
fn framework_violation(from: &str, role: &Role, dependency: &str, dev: bool) -> Option<String> {
    (!dev && role.is_inner() && FRAMEWORK_CRATES.contains(&dependency)).then(|| {
        format!(
            "{from} ({role}) depends on {dependency}, which brings I/O or a framework into an \
             inner layer. Define a trait (a port) in the domain and implement it in the \
             module's infrastructure or api crate instead."
        )
    })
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
            let refused = framework_violation(
                "orders-domain",
                &module("orders", Domain),
                crate_name,
                false,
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
                    framework_violation("orders-x", &module("orders", inner), crate_name, false)
                        .is_some(),
                    "{inner:?} -> {crate_name}"
                );
            }
            assert!(framework_violation("kernel", &Role::Kernel, crate_name, false).is_some());
            for outer in [Role::Web, Role::Server, module("orders", Api)] {
                assert_eq!(
                    framework_violation("outer", &outer, crate_name, false),
                    None,
                    "{outer:?} -> {crate_name}"
                );
            }
        }
        assert_eq!(
            framework_violation("orders-domain", &module("orders", Domain), "serde", false),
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
}
