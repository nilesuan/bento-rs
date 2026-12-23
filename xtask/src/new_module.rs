//! `cargo xtask new-module <name>`: writes a module that keeps one kind of
//! thing, each owned by the user who created it, and wires it into the
//! server, so that every check passes before anyone fills it in.
//!
//! The module is the one in `xtask/templates/module/`, under its own names.
//! [`ADDITIONS`] and [`COUNTS`] are what it adds to the files that name
//! every module: "Wire it into the server" of docs/guides/add-a-module.md,
//! as data.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde_json::Value;
use time::UtcDateTime;

use crate::{
    generate::{At, Name, Names, Plan, Written, templates, with_s},
    migrations,
    new_migration::version,
};

/// What [`write()`] wrote, and what it called the thing that the module keeps.
#[derive(Debug)]
pub struct Made {
    /// `Invoice`.
    pub entity: String,
    pub written: Written,
}

/// Where the version of the module's first migration goes.
const VERSION: &str = "00000000000000";

const MODULES: &str = "server/src/modules.rs";
const GRAPHQL: &str = "server/src/graphql.rs";
const REFUSALS: &str = "server/tests/api/refusals.rs";

/// Each place that names every module, and what a new one adds there.
///
/// `<use_cases>` is the variable that holds the module's use cases as the
/// server is wired, `<field>` what gives it to the `Modules`, `<tests>` the
/// file of its end-to-end tests, and `<row-id>` what stands for the id of
/// one that the module keeps in the table of refusals.
const ADDITIONS: &[(&str, At, &str)] = &[
    (
        "Cargo.toml",
        At::BelowLine("    \"modules/"),
        r#"    "modules/warehouse/domain",
    "modules/warehouse/application",
    "modules/warehouse/infrastructure",
    "modules/warehouse/api","#,
    ),
    (
        "Cargo.toml",
        At::BelowLine(" = { path = \"modules/"),
        r#"warehouse-domain = { path = "modules/warehouse/domain" }
warehouse-application = { path = "modules/warehouse/application" }
warehouse-infrastructure = { path = "modules/warehouse/infrastructure" }
warehouse-api = { path = "modules/warehouse/api" }"#,
    ),
    (
        "server/Cargo.toml",
        At::BelowLine("-infrastructure.workspace = true"),
        "warehouse-api.workspace = true
warehouse-application.workspace = true
warehouse-domain.workspace = true
warehouse-infrastructure.workspace = true",
    ),
    (
        MODULES,
        At::Above(&["use kernel::"]),
        "use warehouse_application::WarehouseUseCases;
use warehouse_domain::TinyWidgetRepository;
use warehouse_infrastructure::{InMemoryTinyWidgetRepository, PgTinyWidgetRepository};",
    ),
    (
        MODULES,
        At::After(&["pub struct Modules {"], "UseCases"),
        "    pub warehouse: WarehouseUseCases,",
    ),
    (
        MODULES,
        At::End(&["Catalog::new(["]),
        "        warehouse_domain::authorization::MODULE_ACCESS,",
    ),
    (
        MODULES,
        At::End(&["struct Adapters {"]),
        "    tiny_widgets: Arc<dyn TinyWidgetRepository>,",
    ),
    (
        MODULES,
        At::End(&["pub async fn postgres(", "let adapters = Adapters {"]),
        r#"            tiny_widgets: Arc::new(PgTinyWidgetRepository::new(database("warehouse")?)),"#,
    ),
    (
        MODULES,
        At::End(&["pub async fn in_memory(", "let adapters = Adapters {"]),
        "            tiny_widgets: Arc::new(InMemoryTinyWidgetRepository::default()),",
    ),
    (
        MODULES,
        At::Above(&["async fn wire(", "let access_grants ="]),
        "        // warehouse: each tiny widget belongs to the user who created it.
        let <use_cases> = WarehouseUseCases::new(
            authorizer.clone(),
            adapters.tiny_widgets,
            clock.clone(),
        );
",
    ),
    (
        MODULES,
        At::End(&["let erasers: UserErasers = vec!["]),
        r#"            ("warehouse", <use_cases>.user_eraser()),"#,
    ),
    (
        MODULES,
        At::End(&["async fn wire(", "Ok(Self {"]),
        "            <field>,",
    ),
    (
        MODULES,
        At::End(&["pub fn migrations()", "{", "["]),
        r#"        ("warehouse", &warehouse_infrastructure::MIGRATOR),"#,
    ),
    (
        "server/src/openapi.rs",
        At::EndOfBlock(&["fn rest(", "-> OpenApiRouter {"]),
        "        .merge(warehouse_api::router(modules.warehouse.clone()))",
    ),
    (
        GRAPHQL,
        At::Above(&["use kernel::"]),
        "use warehouse_api::{WarehouseMutation, WarehouseQuery};",
    ),
    (
        GRAPHQL,
        At::End(&["pub struct Query("]),
        "    WarehouseQuery,",
    ),
    (
        GRAPHQL,
        At::End(&["pub struct Mutation("]),
        "    WarehouseMutation,",
    ),
    (
        GRAPHQL,
        At::End(&["pub fn build_schema(", "Query("]),
        "            WarehouseQuery::new(modules.warehouse.clone()),",
    ),
    (
        GRAPHQL,
        At::End(&["pub fn build_schema(", "Mutation("]),
        "            WarehouseMutation::new(modules.warehouse.clone()),",
    ),
    (
        "server/tests/api/main.rs",
        At::After(&[], "mod "),
        "mod <tests>;",
    ),
    (
        REFUSALS,
        At::End(&["const ASKS: &[Ask] = &["]),
        r##"    // warehouse
    ask(
        "warehouse:CreateTinyWidget",
        "warehouse:tiny-widget/*",
        Denied,
        "POST /api/v1/tiny-widgets",
        r#"mutation { createTinyWidget(input: { name: "New" }) { id } }"#,
    )
    .with_body(r#"{ "name": "New" }"#)
    .allowed_to_all_by("WarehouseSelfService"),
    ask(
        "warehouse:ListTinyWidgets",
        "warehouse:tiny-widget/*",
        Denied,
        "GET /api/v1/tiny-widgets?ownerId=<owner>",
        r#"{ tinyWidgets(ownerId: "<owner>") { nodes { id } } }"#,
    ),
    ask(
        "warehouse:GetTinyWidget",
        "warehouse:tiny-widget/*",
        Denied,
        "GET /api/v1/tiny-widgets?ownerId=<owner>",
        r#"{ tinyWidgets(ownerId: "<owner>") { nodes { id } } }"#,
    ),"##,
    ),
    (
        REFUSALS,
        At::End(&["const STATE: &[&str] = &["]),
        r#"    "/api/v1/tiny-widgets?ownerId=<owner>",
    "/api/v1/tiny-widgets?ownerId=<plain>",
    "/api/v1/tiny-widgets?ownerId=<broad>",
    "/api/v1/tiny-widgets?ownerId=<allowed>","#,
    ),
    (
        REFUSALS,
        At::End(&["async fn new(ask: &Ask) -> Self {", "let ids = vec!["]),
        r#"            (
                "<row-id>",
                id(app
                    .post_as(&owner, "/api/v1/tiny-widgets", json!({ "name": "First" }))
                    .await),
            ),"#,
    ),
];

/// Each number that counts every module, or what the modules have, by the
/// text before it, and how many more a new one makes.
const COUNTS: &[(&str, &str, u32)] = &[
    (
        MODULES,
        "pub fn migrations() -> [(&'static str, &'static Migrator);",
        1,
    ),
    // It ships a policy.
    (MODULES, "pub const BUILT_INS_REVISION: u32 =", 1),
    // One path, which lists and creates.
    ("server/tests/api/openapi.rs", "const PATHS: usize =", 1),
    (
        "server/tests/api/openapi.rs",
        "const OPERATIONS: usize =",
        2,
    ),
    ("server/tests/api/openapi.rs", "const LISTS: usize =", 1),
];

/// The words that Postgres reserves, in versions 16 to 18, where the name
/// of a schema goes: `pg_get_keywords()`'s of kinds `R` and `T`, those of
/// letters alone.
const POSTGRES_RESERVES: &str = "all analyse analyze and any array as asc asymmetric authorization \
    binary both case cast check collate collation column concurrently constraint create cross \
    default deferrable desc distinct do else end except false fetch for foreign freeze from full \
    grant group having ilike in initially inner intersect into is isnull join lateral leading left \
    like limit localtime localtimestamp natural not notnull null offset on only or order outer \
    overlaps placing primary references returning right select similar some symmetric table \
    tablesample then to trailing true union unique user using variadic verbose when where window \
    with";

/// The crates that are no module's, and the schema that every database has.
const NOT_MODULES: &[&str] = &["kernel", "platform", "public", "server", "web", "xtask"];

/// Writes the module `module`, which keeps `entity`: by default, what its
/// own name is the plural of. What it refuses, it refuses before it writes.
pub fn write(
    root: &Path,
    module: &str,
    entity: Option<&str>,
    now: UtcDateTime,
) -> Result<Made, String> {
    let name = module_name(root, module)?;
    let entity = entity_name(&name, entity)?;
    let read = |path: &str| fs::read_to_string(root.join(path)).unwrap_or_default();

    // A variable of its own where the server has one of the name already,
    // and a file where the tests do.
    let use_cases = if identifiers(&read(MODULES), MODULES)?.contains(module) {
        format!("{module}_use_cases")
    } else {
        module.to_owned()
    };
    let field = if use_cases == module {
        use_cases.clone()
    } else {
        format!("{module}: {use_cases}")
    };
    let tests = if root.join(format!("server/tests/api/{module}.rs")).exists() {
        format!("{module}_module")
    } else {
        module.to_owned()
    };
    let [short, long] = row_ids(&name, &entity);
    let row_id = if is_row_id(&read(REFUSALS), &short) {
        long
    } else {
        short
    };
    let names = Names::of(root, &name, &entity)?
        .with_text("<use_cases>", &use_cases)
        .with_text("<field>", &field)
        .with_text("<tests>", &tests)
        .with_text("<row-id>", &row_id)
        .with_text(
            "server/tests/api/warehouse.rs",
            &format!("server/tests/api/{tests}.rs"),
        );

    let files = templates(root, "module")?;
    if let Some(why) = clash(root, &files, &names)? {
        return Err(not_called(&entity, &why));
    }

    let mut plan = Plan::new(root, names);
    let version = version(now);
    for (path, text) in &files {
        plan.create(&path.replace(VERSION, &version), text)?;
    }
    for (path, at, addition) in ADDITIONS {
        plan.add(path, *at, addition)?;
    }
    for (path, text, by) in COUNTS {
        plan.raise(path, text, *by);
    }
    Ok(Made {
        entity: entity.to_pascal(),
        written: plan.write()?,
    })
}

fn module_name(root: &Path, text: &str) -> Result<Name, String> {
    let name = Name::snake(text)
        .filter(|_| !text.contains('_'))
        .ok_or_else(|| {
            format!(
                "a module's name is one word of lower-case letters, such as `invoices`, and \
                 this one is `{text}`"
            )
        })?;
    if migrations::modules(root)?.iter().any(|known| known == text) {
        return Err(format!(
            "there is a module `{text}` already. To add to it, follow \
             docs/guides/add-a-use-case.md."
        ));
    }
    let server = fs::read_to_string(root.join(MODULES)).unwrap_or_default();
    let policy = format!("{}SelfService", name.to_pascal());
    let why = if is_rust_keyword(text) {
        "Rust keeps it for itself, and the module's name is one of its code's too".to_owned()
    } else if POSTGRES_RESERVES
        .split_whitespace()
        .any(|word| word == text)
    {
        "Postgres reserves it, and the module's name is its schema's too".to_owned()
    } else if NOT_MODULES.contains(&text) {
        "something else in the workspace, or in every database, is called that".to_owned()
    } else if fields(&server, "pub struct Modules {").contains(text) {
        format!("`Modules`, in {MODULES}, has a field `{text}` that is no module's")
    } else if server.contains(&format!("\"{policy}\"")) {
        format!(
            "its policy would be `{policy}`, which RETIRED_BUILT_IN_POLICIES in {MODULES} lists, \
             and a retired name is never used again (ADR 0032). Take it off that list only if no \
             database has ever had it"
        )
    } else {
        return Ok(name);
    };
    Err(format!("a module cannot be called `{text}`: {why}"))
}

fn is_rust_keyword(text: &str) -> bool {
    // `gen` is one since the 2024 edition, which syn does not go by.
    text == "gen" || syn::parse_str::<syn::Ident>(text).is_err()
}

/// What the module keeps: `given`, or what its own name can only be the
/// plural of.
fn entity_name(module: &Name, given: Option<&str>) -> Result<Name, String> {
    let entity = named_or_only(&module.to_snake(), given)?;
    let (one, several) = (entity.to_snake(), entity.plural().to_snake());
    let why = if let Some(name) = [&one, &several]
        .into_iter()
        .find(|name| is_rust_keyword(name))
    {
        format!("Rust keeps `{name}` for itself")
    } else if ["lib", "main"].contains(&one.as_str()) {
        format!("Cargo takes a src/{one}.rs for the root of a crate")
    } else {
        return Ok(entity);
    };
    Err(not_called(&entity, &why))
}

/// That what a module keeps cannot be called `entity`, and what to do.
fn not_called(entity: &Name, why: &str) -> String {
    format!(
        "the module cannot call what it keeps `{}`: {why}. Give it another name with `--entity`, \
         such as one of two words: `--entity line_item`",
        entity.to_snake()
    )
}

fn named_or_only(module: &str, given: Option<&str>) -> Result<Name, String> {
    let Some(given) = given else {
        let one_of_them = singulars(module);
        return match one_of_them.as_slice() {
            [only] => Ok(only.clone()),
            [] => Err(format!(
                "what does `{module}` keep? Name one of them, as `cargo xtask new-module \
                 {module} --entity invoice` does"
            )),
            several => {
                let commands: Vec<String> = several
                    .iter()
                    .map(|one| {
                        format!(
                            "`cargo xtask new-module {module} --entity {}`",
                            one.to_snake()
                        )
                    })
                    .collect();
                Err(format!(
                    "`{module}` may be the plural of more than one word. Say which: {}",
                    commands.join(" or ")
                ))
            }
        };
    };
    Name::snake(given)
        .or_else(|| Name::pascal(given))
        .ok_or_else(|| {
            format!(
                "what the module keeps is named in words of lower-case letters, such as \
                 `line_item`, and this is `{given}`"
            )
        })
}

/// The words whose plural is `word`, but for one that may not be a plural:
/// `status`, `analysis`, `address`, `canvas`.
fn singulars(word: &str) -> Vec<Name> {
    let no_plurals = ["alias", "atlas", "bias", "canvas", "gas", "lens", "news"];
    if ["us", "is", "ss"].iter().any(|end| word.ends_with(end)) || no_plurals.contains(&word) {
        return Vec::new();
    }
    let y = word.strip_suffix("ies").map(|stem| format!("{stem}y"));
    let es = word.strip_suffix("es").map(str::to_owned);
    let s = word.strip_suffix('s').map(str::to_owned);
    [y, es, s]
        .into_iter()
        .flatten()
        .filter(|one| with_s(one) == word)
        .filter_map(|one| Name::snake(&one))
        .collect()
}

/// What may stand for the id of one `entity` in the table of refusals: its
/// name, as `<order>`, and, for where another module's is called that, its
/// module's name too, as `<shop:order>`. `<shop-order>` would be the shop
/// order that another may keep.
pub(crate) fn row_ids(module: &Name, entity: &Name) -> [String; 2] {
    let (module, entity) = (module.to_kebab(), entity.to_kebab());
    [format!("<{entity}>"), format!("<{module}:{entity}>")]
}

/// Whether the table of refusals makes something for `id` to stand for.
pub(crate) fn is_row_id(refusals: &str, id: &str) -> bool {
    refusals.contains(&format!("\"{id}\","))
}

/// The first name that would mean two things in the code of a template of
/// `files`, once `names` are in it, such as `request`, which some call a
/// variable: what it would mean them in, and the name.
pub(crate) fn two_meanings(
    files: &[(String, String)],
    names: &Names,
) -> Result<Option<(String, String)>, String> {
    for (path, text) in files.iter().filter(|(path, _)| path.ends_with(".rs")) {
        let mut meanings = BTreeSet::new();
        for identifier in identifiers(text, path)? {
            let name = names.fill(&identifier);
            if !meanings.insert(name.clone()) {
                return Ok(Some((names.fill(path), name)));
            }
        }
    }
    Ok(None)
}

/// Why the names cannot be used: the first thing found that would have two
/// meanings, in the module's own code, in that of a use case that
/// `new-use-case` adds to it, or in the server's.
fn clash(root: &Path, files: &[(String, String)], names: &Names) -> Result<Option<String>, String> {
    if let Some((path, name)) = two_meanings(files, names)? {
        return Ok(Some(format!("`{name}` would mean two things in {path}")));
    }
    if let Some((_, name)) = two_meanings(&templates(root, "use-case")?, names)? {
        return Ok(Some(format!(
            "`{name}` would mean two things in what `cargo xtask new-use-case` writes for it"
        )));
    }
    let read = |path: &str| fs::read_to_string(root.join(path)).unwrap_or_default();
    let taken = |name: &str, path: &str| Some(format!("{path} has `{name}` already"));

    let mut in_server = BTreeMap::new();
    for path in [MODULES, GRAPHQL] {
        in_server.insert(path, identifiers(&read(path), path)?);
    }
    for (path, _, addition) in ADDITIONS {
        let Some(known) = in_server.get(path).filter(|_| addition.starts_with("use ")) else {
            continue;
        };
        for name in identifiers(&names.fill(addition), path)? {
            if name != "use" && known.contains(&name) {
                return Ok(taken(&name, path));
            }
        }
    }
    let field = names.fill("tiny_widgets");
    if fields(&read(MODULES), "struct Adapters {").contains(&field) {
        return Ok(taken(&field, MODULES));
    }

    // Every schema has these, so the server leaves them out of the file.
    let name = names.fill("TinyWidget");
    if ["Boolean", "Float", "ID", "Int", "String"].contains(&name.as_str()) {
        return Ok(Some(format!("GraphQL has a type `{name}` of its own")));
    }
    let schema = read("server/schema.graphql");
    let of_schema = names_in_schema(&schema);
    for name in [
        "TinyWidget",
        "TinyWidgetConnection",
        "TinyWidgetEdge",
        "CreateTinyWidgetInput",
        "Query.tinyWidget",
        "Query.tinyWidgets",
        "Mutation.createTinyWidget",
    ] {
        let name = names.fill(name);
        if of_schema.contains(&name) {
            return Ok(taken(&name, "server/schema.graphql"));
        }
    }

    let document: Value = serde_json::from_str(&read("server/openapi.json")).unwrap_or_default();
    let path = names.fill("/api/v1/tiny-widgets");
    let below = format!("{path}/");
    let has_path = document["paths"].as_object().is_some_and(|paths| {
        paths
            .keys()
            .any(|known| *known == path || known.starts_with(&below))
    });
    if has_path {
        return Ok(taken(&path, "server/openapi.json"));
    }
    for name in ["TinyWidgetDto", "CreateTinyWidgetRequest"] {
        let name = names.fill(name);
        if document["components"]["schemas"].get(&name).is_some() {
            return Ok(taken(&name, "server/openapi.json"));
        }
    }
    let ids = operation_ids(&document);
    for name in ["create_tiny_widget", "list_tiny_widgets"] {
        let name = names.fill(name);
        if ids.contains(name.as_str()) {
            return Ok(taken(&name, "server/openapi.json"));
        }
    }
    Ok(None)
}

/// The names that the Rust code `text` gives or takes from around it, each
/// once: not those that belong to a type, a value or a module, after a `.`
/// or a `::`, nor a struct's fields, which another name cannot clash with.
fn identifiers(text: &str, path: &str) -> Result<BTreeSet<String>, String> {
    let tokens: TokenStream = text
        .parse()
        .map_err(|err| format!("{path} is not Rust code: {err}"))?;
    let mut found = BTreeSet::new();
    collect(tokens, false, false, &mut found);
    Ok(found)
}

fn collect(tokens: TokenStream, in_braces: bool, in_import: bool, found: &mut BTreeSet<String>) {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let is = |at: Option<usize>, mark: char| {
        let token = at.and_then(|at| tokens.get(at));
        matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == mark)
    };
    let mut in_import = in_import;
    for (at, token) in tokens.iter().enumerate() {
        let (before, before_that) = (at.checked_sub(1), at.checked_sub(2));
        match token {
            TokenTree::Group(group) => {
                let attribute = group.delimiter() == Delimiter::Bracket
                    && (is(before, '#') || is(before, '!') && is(before_that, '#'));
                if !attribute {
                    let in_braces = group.delimiter() == Delimiter::Brace && !in_import;
                    collect(group.stream(), in_braces, in_import, found);
                }
            }
            TokenTree::Ident(ident) => {
                in_import |= ident == "use";
                let of_a_path = !in_import && is(before, ':') && is(before_that, ':');
                let declared = matches!(
                    before.and_then(|at| tokens.get(at)),
                    Some(TokenTree::Ident(word))
                        if ["let", "mut", "ref", "const", "static"].iter().any(|known| word == known)
                );
                let field =
                    in_braces && is(Some(at + 1), ':') && !is(Some(at + 2), ':') && !declared;
                if !is(before, '.') && !of_a_path && !field {
                    found.insert(ident.to_string());
                }
            }
            TokenTree::Punct(mark) if mark.as_char() == ';' => in_import = false,
            _ => {}
        }
    }
}

/// The fields of the struct that `declaration`, a line of `code`, starts.
fn fields(code: &str, declaration: &str) -> BTreeSet<String> {
    let after = code
        .split_once(declaration)
        .map(|(_, after)| after)
        .unwrap_or_default();
    after
        .lines()
        .take_while(|line| !line.starts_with('}'))
        .filter_map(|line| line.trim().split_once(':'))
        .map(|(field, _)| field.trim_start_matches("pub ").to_owned())
        .collect()
}

/// The ids of the operations in an OpenAPI document, each of which has one of
/// its own: its handler's name, where that gives no other.
pub(crate) fn operation_ids(document: &Value) -> BTreeSet<&str> {
    let paths = document["paths"].as_object().into_iter().flatten();
    paths
        .filter_map(|(_, methods)| methods.as_object())
        .flatten()
        .filter_map(|(_, operation)| operation["operationId"].as_str())
        .collect()
}

/// The types of a GraphQL schema, as the server writes one, and the fields
/// of its roots: `Order`, `Query.orders`.
pub(crate) fn names_in_schema(schema: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut root = None;
    let mut in_description = false;
    for line in schema.lines() {
        if line.trim() == "\"\"\"" {
            in_description = !in_description;
            continue;
        }
        if in_description {
            continue;
        }
        let name = |text: &str| {
            let end = text.find(|c: char| !c.is_alphanumeric() && c != '_');
            text[..end.unwrap_or(text.len())].to_owned()
        };
        if let Some(field) = line.strip_prefix('\t') {
            if let Some(root) = &root {
                names.insert(format!("{root}.{}", name(field)));
            }
        } else if let Some((_, defined)) = line.split_once(' ') {
            let defined = name(defined);
            root = ["Query", "Mutation"]
                .contains(&defined.as_str())
                .then(|| defined.clone());
            names.insert(defined);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Fixture, generate::stand_in_left};

    /// 2027-01-01T12:00:00Z.
    fn noon() -> UtcDateTime {
        UtcDateTime::from_unix_timestamp(1_798_804_800).expect("a time")
    }

    /// It fails when the server no longer has a place that a module is wired
    /// into, or when the templates break a rule. That what they write
    /// compiles, and passes its tests, is for CI's last step of "Tests
    /// without services".
    #[test]
    fn a_new_module_fits_this_workspace() {
        let copy = Fixture::of_workspace();

        let made = write(&copy.0, "menagerie", Some("arctic_fox"), noon()).expect("a module");

        assert_eq!(made.entity, "ArcticFox");
        assert_eq!(
            made.written.by_hand, [""; 0],
            "the server has no such place now: say in ADDITIONS or COUNTS, in \
             xtask/src/new_module.rs, where each of these goes"
        );
        let migration =
            "modules/menagerie/infrastructure/migrations/20270101120000_create_arctic_foxes.sql";
        assert!(made.written.new.contains(&migration.into()), "{made:#?}");
        let modules = migrations::modules(&copy.0).expect("the modules");
        assert_eq!(
            migrations::lint("menagerie", &modules, &copy.read(migration)),
            []
        );
        assert_eq!(stand_in_left(&copy, &made.written), None);
        assert_eq!(copy.new_violations(), [""; 0]);
    }

    /// A variable of the server, a file of its tests and the table of
    /// refusals may have the name already.
    #[test]
    fn a_new_module_leaves_the_names_that_the_server_has() {
        let copy = Fixture::of_workspace();

        let made = write(&copy.0, "authorizer", Some("arctic_fox"), noon()).expect("a module");
        assert_eq!(made.written.by_hand, [""; 0]);
        let modules = copy.read(MODULES);
        assert!(modules.contains("let authorizer_use_cases = AuthorizerUseCases::new("));
        assert!(modules.contains("            authorizer: authorizer_use_cases,\n"));
        assert!(modules.contains("(\"authorizer\", authorizer_use_cases.user_eraser()),"));

        let known = "\n// \"<sea-lion>\", stands for another module's.\n";
        copy.write(REFUSALS, &(copy.read(REFUSALS) + known));
        let made = write(&copy.0, "graphql", Some("sea_lion"), noon()).expect("a module");
        assert_eq!(made.written.by_hand, [""; 0]);
        let tests = Path::new("server/tests/api/graphql_module.rs");
        assert!(
            made.written.new.iter().any(|path| path == tests),
            "{made:#?}"
        );
        assert!(
            copy.read("server/tests/api/main.rs")
                .contains("mod graphql_module;\n")
        );
        assert!(
            copy.read(REFUSALS)
                .contains("                \"<graphql:sea-lion>\",\n")
        );
    }

    /// What it refuses, it refuses before it writes anything.
    #[test]
    fn a_name_that_is_taken_or_would_mean_two_things_is_refused() {
        let copy = Fixture::of_workspace();
        let retired = "RETIRED_BUILT_IN_POLICIES: &[&str] = &[";
        let modules = copy
            .read(MODULES)
            .replace(retired, &format!("{retired}\"VivariumSelfService\", "));
        copy.write(MODULES, &modules);
        let documented = r#""paths": {
            "/api/v1/pools/{id}": {
                "get": { "operationId": "list_sea_lions" },
                "post": { "operationId": "create_walrus" }
            },"#;
        let document = copy.read("server/openapi.json");
        let document = document.replacen("\"paths\": {", documented, 1);
        copy.write("server/openapi.json", &document);
        let files = || crate::links::files(&copy.0, &mut Vec::new());
        let before = files();
        for (module, entity, why) in [
            ("Menagerie", None, "one word of lower-case letters"),
            ("pet_shop", None, "one word of lower-case letters"),
            ("access", None, "there is a module `access` already"),
            ("match", None, "Rust keeps it for itself"),
            ("gen", None, "Rust keeps it for itself"),
            ("order", None, "Postgres reserves it"),
            ("kernel", None, "something else in the workspace"),
            ("queue", None, "has a field `queue` that is no module's"),
            ("vivarium", None, "a retired name is never used again"),
            ("menagerie", Some("sea-lion"), "words of lower-case letters"),
            ("menagerie", Some("type"), "Rust keeps `type` for itself"),
            ("menagerie", Some("main"), "Cargo takes a src/main.rs for"),
            // In its own code, in its use cases', in the server's, and in
            // both of its APIs.
            (
                "menagerie",
                Some("owner"),
                "`OwnerId` would mean two things in modules/menagerie/",
            ),
            (
                "menagerie",
                Some("hidden"),
                "`hidden` would mean two things in what `cargo xtask new-use-case`",
            ),
            (
                "menagerie",
                Some("role"),
                "server/src/modules.rs has `RoleRepository`",
            ),
            (
                "menagerie",
                Some("feature"),
                "server/src/modules.rs has `features`",
            ),
            (
                "menagerie",
                Some("me"),
                "server/schema.graphql has `Query.me`",
            ),
            (
                "menagerie",
                Some("session"),
                "server/schema.graphql has `Session`",
            ),
            (
                "menagerie",
                Some("float"),
                "GraphQL has a type `Float` of its own",
            ),
            (
                "menagerie",
                Some("job"),
                "server/openapi.json has `/api/v1/jobs`",
            ),
            (
                "menagerie",
                Some("member"),
                "server/openapi.json has `MemberDto`",
            ),
            (
                "menagerie",
                Some("sea_lion"),
                "server/openapi.json has `list_sea_lions`",
            ),
            (
                "menagerie",
                Some("walrus"),
                "server/openapi.json has `create_walrus`",
            ),
        ] {
            let refused = write(&copy.0, module, entity, noon()).expect_err(why);
            assert!(refused.contains(why), "{module} {entity:?}: {refused}");
            assert_eq!(files(), before, "{module} {entity:?} wrote files");
        }
    }

    #[test]
    fn what_a_module_keeps_is_what_its_name_can_only_be_the_plural_of() {
        for (module, words) in [
            ("invoices", &["invoice"][..]),
            ("days", &["day"]),
            ("categories", &["category", "categorie"]),
            ("boxes", &["box", "boxe"]),
            ("fish", &[]),
            ("status", &[]),
            ("analysis", &[]),
            ("address", &[]),
            ("canvas", &[]),
            ("cameras", &["camera"]),
        ] {
            let found: Vec<String> = singulars(module).iter().map(Name::to_snake).collect();
            assert_eq!(found, words, "{module}");
        }
        let asked = named_or_only("boxes", None).expect_err("two words fit");
        assert!(
            asked.contains("`cargo xtask new-module boxes --entity box` or `"),
            "{asked}"
        );
        let asked = named_or_only("fish", None).expect_err("no word fits");
        assert!(
            asked.contains("`cargo xtask new-module fish --entity "),
            "{asked}"
        );
        for given in ["line_item", "LineItem"] {
            assert_eq!(
                named_or_only("boxes", Some(given)),
                Ok(Name::snake("line_item").unwrap())
            );
        }
    }

    #[test]
    fn the_names_in_code_are_those_that_another_can_clash_with() {
        let code = "#![allow(X)]\nuse a::b::{c, d as e};\n#[derive(X)]\n\
                    struct E { x: u8, y: f::X }\nfn g(h: I) { let j: K = k.x(l::x, m![n]); }\n";
        let names = identifiers(code, "code.rs").expect("Rust code");
        let names: Vec<String> = names.into_iter().collect();
        assert_eq!(
            names.join(" "),
            "E I K a as b c d e f fn g h j k l let m n struct u8 use"
        );
    }

    /// A description may start a line with a word and a colon, as a field
    /// does.
    #[test]
    fn a_schemas_names_are_its_types_and_the_fields_of_its_roots() {
        let schema = "\"\"\"\nAccounts: none.\n\"\"\"\ntype Query {\n\t\"\"\"\n\taccounts: none\n\t\"\"\"\n\
                      \torders(first: Int): [Order!]!\n}\n\ntype Order {\n\tid: UUID!\n}\n\nscalar UUID\n";
        assert_eq!(
            names_in_schema(schema).into_iter().collect::<Vec<_>>(),
            ["Order", "Query", "Query.orders", "UUID"]
        );
    }
}
