//! `cargo xtask new-use-case <module> <UseCase>`: writes a use case that
//! acts on one of what a module keeps, found by its id, with its REST route,
//! its GraphQL field, its tests, and its row in the table of refusals.
//!
//! Its name is a verb and what it acts on, as `CancelInvoice` is. `Get…` is
//! written whole. What another one changes is for whoever fills it in
//! (docs/guides/add-a-use-case.md): it authorizes, then fails, so that
//! nobody takes it for done.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{
    generate::{At, Name, Names, Plan, Written},
    migrations,
    new_module::{is_row_id, names_in_schema, operation_ids, row_ids, two_meanings},
    templates,
};

/// What [`write()`] wrote, and what is left to do.
#[derive(Debug)]
pub struct Made {
    /// What the use case asks its authorizer for: `invoices:CancelInvoice`.
    pub action: String,
    /// Whether the module did not have the action, so that no policy allows
    /// it but the admins'.
    pub new_action: bool,
    /// The file that says what is still to be written, if any is.
    pub unfinished: Option<PathBuf>,
    pub written: Written,
}

const AUTHORIZATION: &str = "modules/warehouse/domain/src/authorization.rs";
const APPLICATION: &str = "modules/warehouse/application/src/lib.rs";
const USE_CASE: &str = "modules/warehouse/application/src/buff_up_tiny_widget.rs";
const REST: &str = "modules/warehouse/api/src/rest.rs";
const GRAPHQL: &str = "modules/warehouse/api/src/graphql.rs";
const REFUSALS: &str = "server/tests/api/refusals.rs";
const COUNTS: &str = "server/tests/api/openapi.rs";

/// What each use case's templates use of the module, by the file it is in:
/// what `new-module` writes, and what a module written by hand has where it
/// follows orders. `…` stands for any name: the templates give a function
/// its arguments by their place, so what it calls them is the module's own
/// choice.
const NEEDS: &[(&str, &str)] = &[
    (
        "modules/warehouse/domain/src/ports.rs",
        "async fn find_by_id(&self, …: TinyWidgetId) -> Result<Option<TinyWidget>, AppError>;",
    ),
    (
        "modules/warehouse/domain/src/error.rs",
        r#"TinyWidgetError::NotFound => AppError::not_found("warehouse.not_found","#,
    ),
    (AUTHORIZATION, "pub const GET_TINY_WIDGET: Action ="),
    (
        AUTHORIZATION,
        "pub fn tiny_widget(…: TinyWidgetId) -> String {",
    ),
    (
        AUTHORIZATION,
        "pub fn on_tiny_widget(…: Action, …: &TinyWidget) -> AccessRequest {",
    ),
    (
        "modules/warehouse/application/src/view.rs",
        "impl From<&TinyWidget> for TinyWidgetView {",
    ),
    (APPLICATION, "authorizer: Arc<dyn Authorizer>"),
    (APPLICATION, "tiny_widgets: Arc<dyn TinyWidgetRepository>"),
    (
        APPLICATION,
        "pub async fn stored_tiny_widget(…: &InMemoryTinyWidgetRepository, …: Uuid",
    ),
    (
        "modules/warehouse/api/src/dto.rs",
        "pub struct TinyWidgetDto {",
    ),
    (REFUSALS, r#""<row-id>","#),
];

/// What a use case adds to its module, whatever it does.
const ADDITIONS: &[(&str, At, &str)] = &[
    (
        APPLICATION,
        At::After(&[], "mod "),
        "mod buff_up_tiny_widget;",
    ),
    (
        APPLICATION,
        At::After(&[], "pub use "),
        "pub use buff_up_tiny_widget::BuffUpTinyWidget;",
    ),
    (
        APPLICATION,
        At::After(&["pub struct WarehouseUseCases {"], "pub "),
        "    pub buff_up_tiny_widget: BuffUpTinyWidget,",
    ),
    // First, while what it takes a copy of is still there to copy.
    (
        APPLICATION,
        At::Start(&[
            "impl WarehouseUseCases {",
            "pub fn new(",
            "-> Self {",
            "Self {",
        ]),
        "            buff_up_tiny_widget: BuffUpTinyWidget::new(\
            authorizer.clone(), tiny_widgets.clone()),",
    ),
    (
        REST,
        At::Above(&["pub fn router(", ".with_state("]),
        "        .routes(routes!(buff_up_tiny_widget))",
    ),
];

/// What it adds when it asks for an action that the module does not have.
const ACTION: &[(&str, At, &str)] = &[
    (
        AUTHORIZATION,
        At::After(&[], "Action::new("),
        r#"pub const BUFF_UP_TINY_WIDGET: Action = Action::new("warehouse:BuffUpTinyWidget");"#,
    ),
    (
        AUTHORIZATION,
        At::End(&[
            "pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {",
            "actions: &[",
        ]),
        "BUFF_UP_TINY_WIDGET,",
    ),
];

/// What a use case does with what it finds, by its verb.
struct Kind {
    /// Its templates, in `xtask/templates/use-case/`.
    folder: &'static str,
    /// The method and the path of its route.
    route: (&'static str, &'static str),
    /// The GraphQL root and the field.
    field: (&'static str, &'static str),
    /// Where the field goes.
    field_at: At,
    /// What the handler and the resolver import, by file and where from,
    /// which the module's others may not.
    imports: &'static [(&'static str, &'static str, &'static str)],
    /// Its row in the table of refusals.
    row: &'static str,
    /// Whether the templates leave what it does to be written.
    unfinished: bool,
}

const GET: Kind = Kind {
    folder: "use-case/get",
    route: ("get", "/api/v1/tiny-widgets/{id}"),
    field: ("Query", "tinyWidget"),
    field_at: At::EndOfBlock(&[
        "pub struct WarehouseQuery {",
        "#[Object]",
        "impl WarehouseQuery {",
    ]),
    imports: &[
        (REST, "uuid", "Uuid"),
        (REST, "web", "Path"),
        (GRAPHQL, "kernel", "ErrorKind"),
        (GRAPHQL, "uuid", "Uuid"),
    ],
    row: r##"    ask(
        "warehouse:GetTinyWidget",
        "warehouse:tiny-widget/<row-id>",
        Hidden("warehouse.not_found"),
        "GET /api/v1/tiny-widgets/<row-id>",
        r#"{ tinyWidget(id: "<row-id>") { id } }"#,
    ),"##,
    unfinished: false,
};

const DELETE: Kind = Kind {
    folder: "use-case/delete",
    route: ("delete", "/api/v1/tiny-widgets/{id}"),
    field: ("Mutation", "deleteTinyWidget"),
    field_at: MUTATION,
    imports: &[
        (REST, "axum::http", "StatusCode"),
        (REST, "uuid", "Uuid"),
        (REST, "web", "Path"),
        (GRAPHQL, "uuid", "Uuid"),
    ],
    row: r##"    ask(
        "warehouse:DeleteTinyWidget",
        "warehouse:tiny-widget/<row-id>",
        HiddenUnlessReadable("warehouse.not_found"),
        "DELETE /api/v1/tiny-widgets/<row-id>",
        r#"mutation { deleteTinyWidget(id: "<row-id>") }"#,
    ),"##,
    unfinished: true,
};

const CHANGE: Kind = Kind {
    folder: "use-case/change",
    route: ("post", "/api/v1/tiny-widgets/{id}/buff-up"),
    field: ("Mutation", "buffUpTinyWidget"),
    field_at: MUTATION,
    imports: &[
        (REST, "uuid", "Uuid"),
        (REST, "web", "Path"),
        (GRAPHQL, "uuid", "Uuid"),
    ],
    row: r##"    ask(
        "warehouse:BuffUpTinyWidget",
        "warehouse:tiny-widget/<row-id>",
        HiddenUnlessReadable("warehouse.not_found"),
        "POST /api/v1/tiny-widgets/<row-id>/buff-up",
        r#"mutation { buffUpTinyWidget(id: "<row-id>") { id } }"#,
    ),"##,
    unfinished: true,
};

const MUTATION: At = At::EndOfBlock(&[
    "pub struct WarehouseMutation {",
    "#[Object]",
    "impl WarehouseMutation {",
]);

/// Writes the use case `use_case` of `module`. What it refuses, it refuses
/// before it writes.
pub fn write(root: &Path, module: &str, use_case: &str) -> Result<Made, String> {
    let (module, entity, verb) = names(root, module, use_case)?;
    let kind = match verb.to_snake().as_str() {
        "get" => GET,
        "delete" => DELETE,
        "create" | "list" => {
            return Err(format!(
                "`{use_case}` acts on no one `{}` that is there already: `cargo xtask \
                 new-module` writes a module's first two of that kind. For another, copy one, \
                 as docs/guides/add-a-use-case.md says.",
                entity.to_pascal()
            ));
        }
        _ => CHANGE,
    };
    let read = |path: &str| fs::read_to_string(root.join(path)).unwrap_or_default();
    let [short, long] = row_ids(&module, &entity);
    let row_id = if is_row_id(&read(REFUSALS), &long) {
        long
    } else {
        short
    };
    let word = |text| Name::snake(text).expect("lower-case words");
    let names = Names::of(&module, &entity)
        .with(&word("buff_up"), &verb)
        .with(&word("buff_up").third_person(), &verb.third_person())
        .with_text("<row-id>", &row_id);

    let file = names.fill(USE_CASE);
    if root.join(&file).exists() {
        return Err(format!("{file} is there already"));
    }
    if let Some((path, text)) = missing(&names, read) {
        return Err(format!(
            "{path} has no `{text}`, which the command's use cases need. It writes them for a \
             module that `cargo xtask new-module` made, or that follows orders: write this one \
             by hand, as docs/guides/add-a-use-case.md says."
        ));
    }
    let files = templates::under(kind.folder);
    if let Some((_, name)) = two_meanings(&files, &names)? {
        return Err(format!(
            "`{name}` would mean two things in the code of `{use_case}`: write this one by hand, \
             as docs/guides/add-a-use-case.md says."
        ));
    }
    let document: Value = serde_json::from_str(&read("server/openapi.json")).unwrap_or_default();
    let (method, path) = (kind.route.0, names.fill(kind.route.1));
    let documented = document["paths"].get(&path);
    if documented.is_some_and(|known| known.get(method).is_some()) {
        return Err(format!(
            "server/openapi.json has `{} {path}` already",
            method.to_uppercase()
        ));
    }
    let id = names.fill("buff_up_tiny_widget");
    if operation_ids(&document).contains(id.as_str()) {
        return Err(format!(
            "server/openapi.json has an operation `{id}` already, of another path: name the use \
             case in other words"
        ));
    }
    // The document may lag the code, until the snapshots are updated.
    let new_path =
        documented.is_none() && !read(&names.fill(REST)).contains(&format!("path = \"{path}\""));
    let field = format!("{}.{}", kind.field.0, names.fill(kind.field.1));
    if names_in_schema(&read("server/schema.graphql")).contains(&field) {
        return Err(format!("server/schema.graphql has `{field}` already"));
    }

    let action = names.fill("warehouse:BuffUpTinyWidget");
    let new_action = !read(&names.fill(AUTHORIZATION)).contains(&format!("\"{action}\""));
    let files: BTreeMap<&str, &str> = files.into_iter().collect();
    let template = |name: &str| {
        files
            .get(name)
            .copied()
            .ok_or_else(|| format!("xtask/templates/{} has no {name}.tmpl", kind.folder))
    };
    let mut resolver = template("graphql.rs")?.trim_end().to_owned();
    let mut imports = kind.imports.to_vec();
    let mut number = None;
    if resolver.contains("<TinyWidgetDto>") {
        number = wide_number(&read(&names.fill(GRAPHQL)), &names)?;
    }
    if number.is_some() {
        resolver = resolver
            .replace("<TinyWidgetDto>", "<NullableIntObject<TinyWidgetDto>>")
            .replace(
                "tiny_widget.into()",
                r#"NullableIntObject(tiny_widget.into(), "<number>")"#,
            );
        imports.push((GRAPHQL, "web", "NullableIntObject"));
    }
    let names = names.with_text("<number>", &number.unwrap_or_default());

    let mut plan = Plan::new(root, names);
    plan.create(USE_CASE, template("use_case.rs")?)?;
    if new_action {
        for (path, at, addition) in ACTION {
            plan.add(path, *at, addition)?;
        }
    }
    for (path, at, addition) in ADDITIONS {
        plan.add(path, *at, addition)?;
    }
    plan.add(REST, At::EndOfFile, template("rest.rs")?.trim_end())?;
    plan.add(GRAPHQL, kind.field_at, &format!("\n{resolver}"))?;
    for (path, from, name) in imports {
        plan.import(path, from, name).map_err(|why| {
            format!("{why}: write this one by hand, as docs/guides/add-a-use-case.md says.")
        })?;
    }
    // Below the module's other rows.
    plan.add(
        REFUSALS,
        At::After(&["const ASKS: &[Ask] = &["], "\"warehouse:"),
        kind.row,
    )?;
    // A project whose tests count nothing has neither number.
    for (count, one_more) in [
        ("const PATHS: usize =", new_path),
        ("const OPERATIONS: usize =", true),
    ] {
        if one_more && read(COUNTS).contains(count) {
            plan.raise(COUNTS, count, 1);
        }
    }
    Ok(Made {
        action,
        new_action,
        unfinished: kind.unfinished.then(|| PathBuf::from(file)),
        written: plan.write()?,
    })
}

/// The names of the module, of what it keeps that the use case acts on, and
/// of what the use case does to it.
fn names(root: &Path, module: &str, use_case: &str) -> Result<(Name, Name, Name), String> {
    let modules = migrations::modules(root)?;
    let name = Name::snake(module)
        .filter(|_| modules.iter().any(|known| known == module))
        .ok_or_else(|| migrations::no_module(module, &modules))?;
    let entities = entities(root, module);
    let verb_and_entity = Name::pascal(use_case).and_then(|use_case| {
        // The longest, for a module that keeps items and line items.
        entities
            .iter()
            .filter_map(|entity| Some((entity.clone(), entity.verb_of(&use_case)?)))
            .max_by_key(|(entity, _)| entity.to_snake().len())
    });
    let Some((entity, verb)) = verb_and_entity else {
        let kept: Vec<String> = entities
            .iter()
            .map(|entity| format!("`{}`", entity.to_pascal()))
            .collect();
        return Err(if kept.is_empty() {
            format!(
                "the module `{module}` keeps nothing that the command can act on: its \
                 domain/src/ports.rs has no trait called `…Repository`. Write the use case by \
                 hand, as docs/guides/add-a-use-case.md says."
            )
        } else {
            format!(
                "a use case is named by a verb and what it acts on, as `GetOrder` is, and this \
                 one is `{use_case}`. The module `{module}` keeps {}.",
                kept.join(", ")
            )
        });
    };
    Ok((name, entity, verb))
}

/// What `module` keeps: `Order`, by its port `OrderRepository`.
fn entities(root: &Path, module: &str) -> Vec<Name> {
    let ports = root.join(format!("modules/{module}/domain/src/ports.rs"));
    let ports = fs::read_to_string(ports).unwrap_or_default();
    ports
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("pub trait "))
        .filter_map(|rest| rest.split_once("Repository"))
        .filter_map(|(entity, _)| Name::pascal(entity))
        .collect()
}

/// The number of what the module keeps that may not fit GraphQL's `Int`, as
/// the resolvers in `graphql` name it where they answer with one, such as
/// orders' `totalCents`. `None` where they answer without a wrapper for it.
fn wide_number(graphql: &str, names: &Names) -> Result<Option<String>, String> {
    let graphql = unbroken(graphql);
    let wrapped = ["Object", "Connection"]
        .map(|of| names.fill(&format!("NullableInt{of}<TinyWidgetDto>")))
        .into_iter()
        .find(|wrapped| graphql.contains(wrapped));
    let Some(wrapped) = wrapped else {
        return Ok(None);
    };
    let answer = names.fill("NullableIntObject(tiny_widget.into(),\"");
    let number = graphql
        .split_once(&answer)
        .and_then(|(_, after)| after.split_once('"'));
    match number {
        Some((number, _)) => Ok(Some(number.to_owned())),
        None => Err(format!(
            "{} answers with `{wrapped}`, and the command does not see for which number: write \
             this one by hand, as docs/guides/add-a-use-case.md says.",
            names.fill(GRAPHQL)
        )),
    }
}

/// The first of what the templates need that the module does not have.
fn missing(names: &Names, read: impl Fn(&str) -> String) -> Option<(String, String)> {
    NEEDS
        .iter()
        .map(|(path, text)| (names.fill(path), names.fill(text)))
        .find(|(path, text)| !has(&read(path), text))
}

/// `code` without its spaces, nor what `cargo fmt` adds as it breaks a line
/// that is too long: a comma after the last of a list, and braces around what
/// an arm of a `match` gives.
fn unbroken(code: &str) -> String {
    let code: String = code.split_whitespace().collect();
    code.replace(",)", ")")
        .replace(",>", ">")
        .replace("=>{", "=>")
}

/// Whether `code` has `text`, with any name in place of each `…` of it,
/// however `cargo fmt` breaks the lines of either.
fn has(code: &str, text: &str) -> bool {
    let (code, text) = (unbroken(code), unbroken(text));
    let mut parts = text.split('…');
    let start = parts.next().unwrap_or_default();
    code.match_indices(start).any(|(at, _)| {
        let after = &code[at + start.len()..];
        parts
            .clone()
            .try_fold(after, |rest, part| {
                rest.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_')
                    .strip_prefix(part)
            })
            .is_some()
    })
}

#[cfg(test)]
mod tests {
    use time::UtcDateTime;

    use super::*;
    use crate::{Fixture, generate::stand_in_left, new_module};

    /// A copy of this workspace with a module `menagerie`, which keeps arctic
    /// foxes, as `cargo xtask new-module` leaves it. A project built on
    /// Bento runs these tests too, so the modules in them have names that it
    /// gives none of its own.
    fn with_a_menagerie() -> Fixture {
        let copy = Fixture::of_workspace();
        new_module::write(
            &copy.0,
            "menagerie",
            Some("arctic_fox"),
            UtcDateTime::UNIX_EPOCH,
        )
        .expect("a module");
        copy
    }

    /// The paths and the operations that the tests expect of the REST API.
    fn counts(copy: &Fixture) -> [u32; 2] {
        let text = copy.read(COUNTS);
        ["PATHS", "OPERATIONS"].map(|name| {
            let (_, after) = text
                .split_once(&format!("const {name}: usize = "))
                .expect("a count");
            let (number, _) = after.split_once(';').expect("its end");
            number.parse().expect("a number")
        })
    }

    /// It fails when the templates break a rule, or no longer fit what
    /// `cargo xtask new-module` writes. That what they write compiles, and
    /// passes its tests, is for CI's last step of "Tests without services".
    #[test]
    fn each_kind_of_use_case_fits_a_new_module() {
        let copy = with_a_menagerie();
        let [paths, operations] = counts(&copy);

        for (use_case, file, finished) in [
            ("GetArcticFox", "get_arctic_fox.rs", true),
            ("DeleteArcticFox", "delete_arctic_fox.rs", false),
            ("FeedArcticFox", "feed_arctic_fox.rs", false),
            ("MarkFedArcticFox", "mark_fed_arctic_fox.rs", false),
        ] {
            let made = write(&copy.0, "menagerie", use_case).expect("a use case");

            let file = Path::new("modules/menagerie/application/src").join(file);
            assert_eq!(made.action, format!("menagerie:{use_case}"));
            assert_eq!(made.new_action, !finished, "lists ask to read each fox");
            assert_eq!(made.unfinished, (!finished).then(|| file.clone()));
            assert_eq!(made.written.new, [file]);
            assert_eq!(made.written.by_hand, [""; 0], "{use_case}");
            assert_eq!(stand_in_left(&copy, &made.written), None);
        }
        // Reading and deleting one share a path, though the document, which
        // the snapshots' tests write, has neither yet.
        assert_eq!(counts(&copy), [paths + 3, operations + 4]);
        assert_eq!(copy.new_violations(), [""; 0]);
    }

    /// The templates' own words go in the place of theirs, once.
    #[test]
    fn what_a_module_keeps_may_hold_the_templates_names() {
        let copy = Fixture::of_workspace();
        new_module::write(
            &copy.0,
            "menagerie",
            Some("warehouse_okapi"),
            UtcDateTime::UNIX_EPOCH,
        )
        .expect("a module");
        let made = write(&copy.0, "menagerie", "BuffUpWarehouseOkapi").expect("a use case");
        let file = "modules/menagerie/application/src/buff_up_warehouse_okapi.rs";
        assert_eq!(made.written.new, [PathBuf::from(file)]);
        assert_eq!(copy.new_violations(), [""; 0]);
    }

    /// An okapi of the vivarium's is no vivarium okapi, and where the table
    /// has a quokka already, the terrarium's is another.
    #[test]
    fn a_row_asks_for_what_its_own_module_keeps() {
        let copy = Fixture::of_workspace();
        let known = "\n// \"<quokka>\", stands for another module's.\n";
        copy.write(REFUSALS, &(copy.read(REFUSALS) + known));
        let mut rows = Vec::new();
        for (module, entity, row) in [
            (
                "menagerie",
                "vivarium_okapi",
                "GET /api/v1/vivarium-okapis/<vivarium-okapi>",
            ),
            ("vivarium", "okapi", "GET /api/v1/okapis/<okapi>"),
            (
                "terrarium",
                "quokka",
                "GET /api/v1/quokkas/<terrarium:quokka>",
            ),
        ] {
            new_module::write(&copy.0, module, Some(entity), UtcDateTime::UNIX_EPOCH)
                .expect("a module");
            rows.push((
                module,
                format!("Get{}", Name::snake(entity).expect("a name").to_pascal()),
                row,
            ));
        }
        for (module, use_case, row) in rows {
            write(&copy.0, module, &use_case).expect("a use case");
            let table = copy.read(REFUSALS);
            assert!(
                table.contains(&format!("        \"{row}\",\n")),
                "{module}: {row}"
            );
        }
    }

    /// What has a number that may not fit GraphQL's `Int` is wrapped where
    /// the module's resolvers answer with it (docs/conventions.md).
    #[test]
    fn a_resolver_answers_as_the_modules_others_do() {
        let copy = with_a_menagerie();
        let graphql = "modules/menagerie/api/src/graphql.rs";
        let plain = copy.read(graphql);
        let with = |answer: &str| {
            let other = format!(
                "\nfn other(arctic_fox: ArcticFoxView) -> NullableIntConnection<ArcticFoxDto> {{\n    \
                 {answer}\n}}\n"
            );
            copy.write(graphql, &format!("{plain}{other}"));
        };

        with("NullableIntObject(ArcticFoxDto::from(arctic_fox), \"grams\")");
        let refused = write(&copy.0, "menagerie", "GetArcticFox").expect_err("which number?");
        assert!(
            refused.contains("graphql.rs answers with `NullableIntConnection<ArcticFoxDto>`"),
            "{refused}"
        );

        // As `cargo fmt` breaks a long line, and with a name that holds one
        // of the templates'.
        with("NullableIntObject(\n        arctic_fox.into(),\n        \"warehouseGrams\",\n    )");
        for use_case in ["GetArcticFox", "FeedArcticFox", "DeleteArcticFox"] {
            write(&copy.0, "menagerie", use_case).expect("a use case");
        }
        let written = copy.read(graphql);
        for code in [
            "use web::{NullableIntObject, ",
            "id: Uuid) -> Result<Option<NullableIntObject<ArcticFoxDto>>> {",
            "Ok(Some(NullableIntObject(arctic_fox.into(), \"warehouseGrams\")))",
            "id: Uuid) -> Result<NullableIntObject<ArcticFoxDto>> {",
            "        Ok(NullableIntObject(arctic_fox.into(), \"warehouseGrams\"))\n",
            "id: Uuid) -> Result<bool> {",
        ] {
            assert!(written.contains(code), "no `{code}` in {written}");
        }
    }

    /// Orders is the example that a module written by hand follows, for as
    /// long as a project keeps it.
    #[test]
    fn a_use_case_fits_the_example() {
        let copy = Fixture::of_workspace();
        if !copy.0.join("modules/orders").is_dir() {
            return;
        }
        let made = write(&copy.0, "orders", "JuggleOrder").expect("a use case");
        assert_eq!(made.written.by_hand, [""; 0]);
        assert_eq!(copy.new_violations(), [""; 0]);
    }

    /// What it refuses, it refuses before it writes anything.
    #[test]
    fn a_use_case_that_the_command_cannot_write_is_refused() {
        let copy = with_a_menagerie();
        write(&copy.0, "menagerie", "GetArcticFox").expect("a use case");
        copy.write(
            "server/openapi.json",
            r#"{ "paths": {
                "/api/v1/arctic-foxes/{id}/feed": { "post": {} },
                "/api/v1/kennels/{id}": { "post": { "operationId": "wash_arctic_fox" } }
            } }"#,
        );
        copy.write(
            "server/schema.graphql",
            "type Mutation {\n\tdeleteArcticFox(id: UUID!): Boolean!\n}\n",
        );
        copy.write("modules/terrarium/domain/src/lib.rs", "");
        copy.write(
            "modules/aviary/domain/src/ports.rs",
            "pub trait HoopoeRepository {}\n",
        );
        // Written by hand, a module may keep what `new-module` refuses.
        let word = |text| Name::snake(text).expect("a word");
        let by_hand = Names::of(&word("vivarium"), &word("hidden"))
            .with_text("<row-id>", "<hidden>")
            .with_text("…", "id");
        copy.write(
            "modules/vivarium/domain/src/ports.rs",
            "pub trait HiddenRepository {\n",
        );
        for (path, text) in NEEDS {
            let path = by_hand.fill(path);
            let known = fs::read_to_string(copy.0.join(&path)).unwrap_or_default();
            copy.write(&path, &format!("{known}{}\n", by_hand.fill(text)));
        }
        new_module::write(
            &copy.0,
            "formicarium",
            Some("axolotl"),
            UtcDateTime::UNIX_EPOCH,
        )
        .expect("a module");
        let rest = "modules/formicarium/api/src/rest.rs";
        copy.write(rest, &format!("use std::path::Path;\n{}", copy.read(rest)));
        let files = || crate::links::files(&copy.0, &mut Vec::new());
        let before = files();
        for (module, use_case, why) in [
            ("kernel", "GetHat", "there is no module `kernel`"),
            (
                "terrarium",
                "GetGecko",
                "the module `terrarium` keeps nothing",
            ),
            ("menagerie", "getArcticFox", "a use case is named by a verb"),
            ("menagerie", "ArcticFox", "a use case is named by a verb"),
            (
                "menagerie",
                "GetPenguin",
                "The module `menagerie` keeps `ArcticFox`",
            ),
            ("menagerie", "CreateArcticFox", "acts on no one `ArcticFox`"),
            ("menagerie", "ListArcticFox", "acts on no one `ArcticFox`"),
            (
                "menagerie",
                "GetArcticFox",
                "get_arctic_fox.rs is there already",
            ),
            (
                "menagerie",
                "FeedArcticFox",
                "has `POST /api/v1/arctic-foxes/{id}/feed`",
            ),
            (
                "menagerie",
                "WashArcticFox",
                "has an operation `wash_arctic_fox` already",
            ),
            (
                "menagerie",
                "DeleteArcticFox",
                "has `Mutation.deleteArcticFox` already",
            ),
            ("aviary", "GetHoopoe", "which the command's use cases need"),
            ("vivarium", "FindHidden", "`hidden` would mean two things"),
            (
                "formicarium",
                "FindAxolotl",
                "rest.rs imports `std::path::Path`, so `Path` would mean two",
            ),
        ] {
            let refused = write(&copy.0, module, use_case).expect_err(why);
            assert!(refused.contains(why), "{module} {use_case}: {refused}");
            assert_eq!(files(), before, "{module} {use_case} wrote files");
        }
    }

    #[test]
    fn a_use_case_acts_on_what_its_name_ends_with() {
        let shop = Fixture::new();
        shop.write(
            "modules/shop/domain/src/ports.rs",
            "pub trait ItemRepository {}\npub trait LineItemRepository: Send {}\npub trait Clock {}\n",
        );
        for (use_case, entity, verb) in [
            ("GetItem", "item", "get"),
            ("GetLineItem", "line_item", "get"),
            ("MarkPaidItem", "item", "mark_paid"),
        ] {
            let [entity, verb] = [entity, verb].map(|words| Name::snake(words).expect("a name"));
            let named = names(&shop.0, "shop", use_case).map(|(_, entity, verb)| (entity, verb));
            assert_eq!(named, Ok((entity, verb)), "{use_case}");
        }
    }

    #[test]
    fn what_a_module_must_have_may_hold_any_name() {
        let code = "pub async fn stored_order(orders: &InMemoryOrderRepository, customer: Uuid,";
        for (text, there) in [
            (
                "stored_order(orders: &InMemoryOrderRepository, …: Uuid",
                true,
            ),
            ("stored_order(", true),
            (
                "stored_order(orders: &InMemoryOrderRepository, …: u64",
                false,
            ),
            ("stored_file(", false),
            ("stored_order(…: &InMemoryOrderRepository, …: Uuid,", true),
            ("stored_order(…: &InMemoryOrderRepository, …: u64,", false),
            ("stored_order(…: &InMemoryUserRepository, …: Uuid,", false),
        ] {
            assert_eq!(has(code, text), there, "{text}");
        }
    }

    /// The templates give a function its arguments by their place. So what
    /// a module calls them is its own choice, and what they are is not.
    #[test]
    fn a_module_may_name_its_arguments_as_it_likes() {
        const PORTS: &str = "modules/menagerie/domain/src/ports.rs";
        const AUTHORIZATION: &str = "modules/menagerie/domain/src/authorization.rs";
        const APPLICATION: &str = "modules/menagerie/application/src/lib.rs";
        let copy = with_a_menagerie();
        let renamed = [
            (PORTS, "find_by_id(&self, id: ", "find_by_id(&self, fox: "),
            (AUTHORIZATION, "arctic_fox(id: ", "arctic_fox(fox: "),
            (
                AUTHORIZATION,
                "on_arctic_fox(action: Action, arctic_fox: ",
                "on_arctic_fox(asked: Action, fox: ",
            ),
            (
                APPLICATION,
                "arctic_foxes: &InMemoryArcticFoxRepository",
                "kept: &InMemoryArcticFoxRepository",
            ),
        ];
        for (path, from, to) in renamed {
            let code = copy.read(path);
            assert_eq!(code.matches(from).count(), 1, "`{from}` in {path}");
            copy.write(path, &code.replace(from, to));
        }
        let made = write(&copy.0, "menagerie", "GetArcticFox").expect("a use case");
        assert_eq!(made.written.by_hand, [""; 0]);

        // Another type is another function, which the templates do not call.
        for (path, from, to) in [
            (PORTS, "fox: ArcticFoxId", "fox: Uuid"),
            (AUTHORIZATION, "fox: &ArcticFox", "fox: ArcticFox"),
        ] {
            let code = copy.read(path);
            copy.write(path, &code.replace(from, to));
            let refused = write(&copy.0, "menagerie", "FeedArcticFox").expect_err(to);
            assert!(refused.contains(path), "{to}: {refused}");
            copy.write(path, &code);
        }
    }

    #[test]
    fn what_a_module_must_have_may_be_on_more_lines() {
        for (text, broken) in [
            (
                "fn f(a: A) -> B<C>;",
                "fn f(\n    a: A,\n) -> B<\n    C,\n>;",
            ),
            ("E::F => g(\"h\",", "E::F => {\n    g(\"h\", i)\n}"),
        ] {
            assert!(has(broken, text), "{broken}");
            assert!(has(text, text), "{text}");
        }
        assert!(!has("fn f(a: A, b: B) -> B<C>;", "fn f(a: A) -> B<C>;"));
    }

    /// `cargo fmt`, with which `new-module` ends, breaks the lines that a
    /// long name makes too long, and joins those that a short one leaves
    /// room for.
    #[test]
    fn a_use_case_fits_a_module_whatever_the_length_of_its_names() {
        let copy = Fixture::of_workspace();
        let kept = [
            ("menagerie", "yak"),
            ("vivarium", "yellow_bellied_sea_snake"),
        ];
        for (module, entity) in kept {
            new_module::write(&copy.0, module, Some(entity), UtcDateTime::UNIX_EPOCH)
                .expect("a module");
        }
        // What the two commands write is in these packages. The others are
        // formatted already, and take seconds.
        let mut format = crate::cargo(&copy.0);
        format.args(["fmt", "-p", "server"]);
        for (module, _) in kept {
            for layer in ["domain", "application", "infrastructure", "api"] {
                format.args(["-p", &format!("{module}-{layer}")]);
            }
        }
        for verb in ["Get", "Feed", "Delete"] {
            assert!(format.status().expect("cargo runs").success());
            for (module, entity) in kept {
                let entity = Name::snake(entity).expect("a name").to_pascal();
                let made = write(&copy.0, module, &format!("{verb}{entity}")).expect("a use case");
                assert_eq!(made.written.by_hand, [""; 0], "{verb}{entity}");
            }
        }
    }
}
