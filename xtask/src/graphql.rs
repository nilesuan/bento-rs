//! Whether a change to the GraphQL schema can break a client that worked
//! before it: `cargo xtask graphql-compatibility`
//! ([ADR 0238](../../docs/adr/0238-fail-a-change-that-breaks-a-graphql-client-unless-it-says-so.md)).
//!
//! It compares `server/schema.graphql`, which a test keeps as the server's
//! code has it, with the one where the change left its base. What breaks a
//! client is as
//! [ADR 0037](../../docs/adr/0037-what-the-api-promises-its-clients.md) says,
//! so what the base had deprecated may go. A break that is meant is declared
//! in `server/graphql-breaking.md`.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::Path,
};

use async_graphql_parser::{
    Positioned, parse_schema,
    types::{
        BaseType, ConstDirective, DirectiveLocation, FieldDefinition, InputValueDefinition, Type,
        TypeKind, TypeSystemDefinition,
    },
};

use crate::affected::git;

/// The schema that the clients rely on.
pub const SCHEMA: &str = "server/schema.graphql";

/// Where a change declares each break that it means.
pub const DECLARED: &str = "server/graphql-breaking.md";

/// Stands for the reason in a line that the command prints.
pub const REASON: &str = "<what replaces it, or why no client that worked can fail>";

/// What a change does to the clients of its base.
#[derive(Debug)]
pub struct Compared {
    /// The breaks that nothing declares.
    pub breaks: Vec<Break>,
    /// Those that [`DECLARED`] does.
    pub declared: Vec<Break>,
}

/// A change after which a client that worked before can fail.
#[derive(Debug)]
pub struct Break {
    /// What changed, in one line, with each part of the schema as GraphQL's
    /// own coordinates name it, such as `Query.orders(first:)`. It holds no
    /// colon with a space after it: in a declaration, that ends it.
    pub what: String,
    /// What a client meets, and what to do instead.
    pub advice: &'static str,
}

/// Compares the schema of the workspace at `root`, as it is there, with the
/// one where the change left `base`. Nothing, where that commit has none.
pub fn check(root: &Path, base: &str) -> Result<Option<Compared>, String> {
    let fork = git(root, &["merge-base", base, "HEAD"]).map_err(|err| {
        format!("{err}\nPass --base <ref>: the change is compared with where it left <ref>.")
    })?;
    let fork = fork.trim();
    // A git that fails is not taken for a base that has no schema.
    if git(root, &["ls-tree", fork, "--", SCHEMA])?.is_empty() {
        return Ok(None);
    }
    let old = git(root, &["cat-file", "blob", &format!("{fork}:./{SCHEMA}")])?;
    let new = match read(root, SCHEMA)? {
        Some(new) => Schema::read(&new).map_err(|err| format!("{SCHEMA}: {err}"))?,
        None => Schema::default(),
    };
    let found = match Schema::read(&old) {
        Ok(old) => compare(&old, &new),
        // No error, or not even the change that repairs it could pass.
        Err(_) => vec![Break {
            what: format!("`{SCHEMA}` could not be read before this change"),
            advice: UNREADABLE,
        }],
    };
    let declarations = read(root, DECLARED)?.unwrap_or_default();
    let (declared, breaks) = found
        .into_iter()
        .partition(|it| is_declared(&declarations, &it.what));
    Ok(Some(Compared { breaks, declared }))
}

fn read(root: &Path, file: &str) -> Result<Option<String>, String> {
    match fs::read_to_string(root.join(file)) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{file}: {err}")),
    }
}

/// Whether a line of `declarations` declares this break:
/// `- <date>: <what>: <what replaces it, or why no client can fail>`.
fn is_declared(declarations: &str, what: &str) -> bool {
    declarations.lines().any(|line| {
        let why = line
            .strip_prefix("- ")
            .and_then(|line| line.split_once(": "))
            .filter(|(date, _)| is_date(date))
            .and_then(|(_, line)| line.strip_prefix(what)?.strip_prefix(": "));
        why.is_some_and(|why| !why.trim().is_empty() && !why.starts_with(REASON))
    })
}

/// Whether `text` is as `2027-01-01`.
fn is_date(text: &str) -> bool {
    text.len() == 10
        && text.char_indices().all(|(at, c)| match at {
            4 | 7 => c == '-',
            _ => c.is_ascii_digit(),
        })
}

/// What a schema holds that a client can rely on, by name.
#[derive(Debug, Default)]
struct Schema {
    /// The type that each kind of operation starts from.
    roots: BTreeMap<&'static str, String>,
    types: BTreeMap<String, Definition>,
    /// Those that a client may write.
    directives: BTreeMap<String, Directive>,
}

#[derive(Debug, Default)]
struct Definition {
    /// Which kind of type it is, in words.
    kind: &'static str,
    /// An object's or an interface's.
    fields: BTreeMap<String, Field>,
    /// An input object's fields.
    inputs: BTreeMap<String, Input>,
    /// An enum's values, and whether each is deprecated.
    values: BTreeMap<String, bool>,
    /// A union's members, or the interfaces that an object or an interface
    /// implements.
    linked: BTreeSet<String>,
    /// Whether an input object takes exactly one of its fields.
    one_of: bool,
}

#[derive(Debug)]
struct Field {
    of: Type,
    arguments: BTreeMap<String, Input>,
    deprecated: bool,
}

/// An argument, or a field of an input object.
#[derive(Debug)]
struct Input {
    of: Type,
    /// Whether a request that leaves it out is refused.
    required: bool,
    /// Never while it is required, whatever the schema says: a client cannot
    /// stop to send it before it goes.
    deprecated: bool,
}

/// Not whether a request may repeat it: the parser says so of every one.
#[derive(Debug)]
struct Directive {
    arguments: BTreeMap<String, Input>,
    /// Where in a request it may stand.
    places: BTreeSet<&'static str>,
}

impl Schema {
    fn read(text: &str) -> Result<Self, String> {
        // async-graphql does not escape a quote in a deprecation's reason, and
        // the text ends there.
        let document = parse_schema(text).map_err(|err| {
            format!("{err}\nIf this is the reason of a deprecation, write it without a `\"`.")
        })?;
        let mut schema = Self::default();
        for definition in document.definitions {
            match definition {
                TypeSystemDefinition::Schema(roots) => {
                    let roots = roots.node;
                    for (operation, root) in [
                        ("query", roots.query),
                        ("mutation", roots.mutation),
                        ("subscription", roots.subscription),
                    ] {
                        if let Some(root) = root {
                            schema.roots.insert(operation, root.node.to_string());
                        }
                    }
                }
                // What `extend` adds joins the type that it extends.
                TypeSystemDefinition::Type(it) => {
                    let name = it.node.name.node.to_string();
                    let one_of = has(&it.node.directives, "oneOf");
                    let definition = schema.types.entry(name).or_default();
                    definition.one_of |= one_of;
                    definition.add(it.node.kind);
                }
                TypeSystemDefinition::Directive(it) => {
                    let it = it.node;
                    let places = it.locations.iter().filter_map(|at| in_a_request(at.node));
                    let places: BTreeSet<_> = places.collect();
                    if !places.is_empty() {
                        let arguments = inputs(it.arguments);
                        let directive = Directive { arguments, places };
                        schema
                            .directives
                            .insert(it.name.node.to_string(), directive);
                    }
                }
            }
        }
        // Without it, no type would be in use, and each could go.
        if schema.roots.is_empty() {
            return Err("it has no `schema { query: … }`".to_owned());
        }
        Ok(schema)
    }

    /// The types that a client comes to from an operation, or from a
    /// directive, through nothing that is deprecated.
    fn in_use(&self) -> BTreeSet<&str> {
        let mut in_use = BTreeSet::new();
        let arguments = self
            .directives
            .values()
            .flat_map(|it| it.arguments.values());
        let mut next: Vec<&str> = arguments.map(|it| name_of(&it.of)).collect();
        next.extend(self.roots.values().map(String::as_str));
        while let Some(name) = next.pop() {
            let Some(definition) = self.types.get(name) else {
                continue;
            };
            if !in_use.insert(name) {
                continue;
            }
            for field in definition.fields.values().filter(|it| !it.deprecated) {
                next.push(name_of(&field.of));
                let arguments = field.arguments.values().filter(|it| !it.deprecated);
                next.extend(arguments.map(|it| name_of(&it.of)));
            }
            let inputs = definition.inputs.values().filter(|it| !it.deprecated);
            next.extend(inputs.map(|it| name_of(&it.of)));
            next.extend(definition.linked.iter().map(String::as_str));
            // A fragment goes either way between a type and what it is part of.
            let linked = self.types.iter().filter(|(_, it)| it.linked.contains(name));
            next.extend(linked.map(|(name, _)| name.as_str()));
        }
        in_use
    }

    /// The objects that an answer may hold where its type has this name.
    /// Nothing, where that holds no objects.
    fn objects(&self, name: &str) -> Option<BTreeSet<&str>> {
        let (name, it) = self.types.get_key_value(name)?;
        Some(match it.kind {
            "an object" => BTreeSet::from([name.as_str()]),
            "a union" => it.linked.iter().map(String::as_str).collect(),
            "an interface" => {
                let types = self.types.iter();
                let of_it =
                    types.filter(|(_, it)| it.kind == "an object" && it.linked.contains(name));
                of_it.map(|(object, _)| object.as_str()).collect()
            }
            _ => return None,
        })
    }

    /// Whether an answer may hold a value of the type of this name.
    fn answers_with(&self, name: &str) -> bool {
        let mut fields = self.types.values().flat_map(|it| it.fields.values());
        fields.any(|field| name_of(&field.of) == name)
    }
}

impl Definition {
    fn add(&mut self, kind: TypeKind) {
        self.kind = match kind {
            TypeKind::Scalar => "a scalar",
            TypeKind::Object(it) => {
                self.fields.extend(fields(it.fields));
                let interfaces = it.implements.iter();
                self.linked.extend(interfaces.map(|it| it.node.to_string()));
                "an object"
            }
            TypeKind::Interface(it) => {
                self.fields.extend(fields(it.fields));
                let interfaces = it.implements.iter();
                self.linked.extend(interfaces.map(|it| it.node.to_string()));
                "an interface"
            }
            TypeKind::Union(it) => {
                let members = it.members.iter();
                self.linked.extend(members.map(|it| it.node.to_string()));
                "a union"
            }
            TypeKind::Enum(it) => {
                self.values.extend(it.values.iter().map(|it| {
                    let deprecated = has(&it.node.directives, "deprecated");
                    (it.node.value.node.to_string(), deprecated)
                }));
                "an enum"
            }
            TypeKind::InputObject(it) => {
                self.inputs.extend(inputs(it.fields));
                "an input object"
            }
        };
    }
}

fn fields(fields: Vec<Positioned<FieldDefinition>>) -> impl Iterator<Item = (String, Field)> {
    fields.into_iter().map(|it| {
        let it = it.node;
        let field = Field {
            of: it.ty.node,
            arguments: inputs(it.arguments),
            deprecated: has(&it.directives, "deprecated"),
        };
        (it.name.node.to_string(), field)
    })
}

fn inputs(inputs: Vec<Positioned<InputValueDefinition>>) -> BTreeMap<String, Input> {
    let inputs = inputs.into_iter().map(|it| {
        let it = it.node;
        let required = !it.ty.node.nullable && it.default_value.is_none();
        let input = Input {
            of: it.ty.node,
            required,
            deprecated: !required && has(&it.directives, "deprecated"),
        };
        (it.name.node.to_string(), input)
    });
    inputs.collect()
}

fn has(directives: &[Positioned<ConstDirective>], name: &str) -> bool {
    directives.iter().any(|it| it.node.name.node == *name)
}

/// The name in a type such as `[Order!]!`.
fn name_of(of: &Type) -> &str {
    match &of.base {
        BaseType::Named(name) => name,
        BaseType::List(of) => name_of(of),
    }
}

/// What GraphQL calls a place in a request where a directive may stand. The
/// others are places in a schema, where no client writes one.
fn in_a_request(place: DirectiveLocation) -> Option<&'static str> {
    Some(match place {
        DirectiveLocation::Query => "QUERY",
        DirectiveLocation::Mutation => "MUTATION",
        DirectiveLocation::Subscription => "SUBSCRIPTION",
        DirectiveLocation::Field => "FIELD",
        DirectiveLocation::FragmentDefinition => "FRAGMENT_DEFINITION",
        DirectiveLocation::FragmentSpread => "FRAGMENT_SPREAD",
        DirectiveLocation::InlineFragment => "INLINE_FRAGMENT",
        DirectiveLocation::VariableDefinition => "VARIABLE_DEFINITION",
        _ => return None,
    })
}

/// Whether who reads answers of type `old` can read those of type `new`: the
/// same, or one that is never null where the old one may be.
fn reads(old: &Type, new: &Type) -> bool {
    (old.nullable || !new.nullable)
        && match (&old.base, &new.base) {
            (BaseType::Named(old), BaseType::Named(new)) => old == new,
            (BaseType::List(old), BaseType::List(new)) => reads(old, new),
            _ => false,
        }
}

/// Whether type `new` takes all that could be sent for type `old`: the same,
/// or one that may be null where the old one may not.
fn takes(old: &Type, new: &Type) -> bool {
    (new.nullable || !old.nullable)
        && match (&old.base, &new.base) {
            (BaseType::Named(old), BaseType::Named(new)) => old == new,
            (BaseType::List(old), BaseType::List(new)) => takes(old, new),
            _ => false,
        }
}

const GONE: &str = "a client that asks for it gets an error. Keep it, marked deprecated \
    (`#[graphql(deprecation = \"use … instead\")]`), beside what replaces it, and take it out in a \
    later release.";
const INPUT_GONE: &str = "a client that sends it gets an error. Keep it, optional and marked \
    deprecated, beside what replaces it, and take it out in a later release.";
const TYPE_GONE: &str = "a client that names it, in a fragment or for a variable, gets an error. \
    Keep what leads to it, marked deprecated, and take both out in a later release. A union or an \
    interface that leads to it cannot say so: declare this one then.";
const SET_GONE: &str = "a client that names it in a fragment gets an error, also where it came to \
    one of its types another way. Keep what leads to it, marked deprecated. Take both out in a \
    later release, and declare this one there, with that as the reason.";
const ANOTHER: &str =
    "a client uses it as it was. Keep it, and give the new one a name of its own.";
const READ: &str = "a client reads it as it was. Keep it, marked deprecated, and add the new one \
    beside it.";
const SENT: &str = "a client that sends what it took gets an error. Keep it, optional and marked \
    deprecated, and add the new one beside it, optional too.";
const REQUIRED: &str = "a client that does not send it gets an error. Make it optional, or give it \
    a default.";
const VALUE: &str = "a client that knows what to do with each value it may get fails on another. \
    If the enum's description said that more may come, declare it with that as the reason.";
const LINK: &str = "a client that asks for one through the other gets an error. Keep it so, or \
    declare it with what to ask for instead.";
const USED: &str = "a client that uses it gets an error. Keep it, or declare it with what replaces \
    it.";
const START: &str = "a client that names the type in a fragment there gets an error. Keep it, or \
    declare it with the name to use instead.";
const UNREADABLE: &str = "so what this change breaks is not known. Look for it yourself, and declare \
    this line once you have.";

/// What the change from `old` to `new` breaks.
fn compare(old: &Schema, new: &Schema) -> Vec<Break> {
    let mut found = Found {
        old,
        new,
        breaks: Vec::new(),
        replaced: BTreeSet::new(),
    };
    for (operation, was) in &old.roots {
        match new.roots.get(operation) {
            None => found.add(format!("the operation `{operation}` is gone"), USED),
            Some(is) if was != is => {
                let what = format!("the operation `{operation}` starts at `{is}`, and not `{was}`");
                found.add(what, START);
                let lives_on = new.types.contains_key(was);
                found.types(if lives_on { is } else { was }, was, is, false);
            }
            Some(_) => {}
        }
    }
    let in_use = old.in_use();
    for (name, was) in &old.types {
        match new.types.get(name) {
            None if !in_use.contains(name.as_str()) => {}
            None => {
                let set = matches!(was.kind, "a union" | "an interface");
                let advice = if set { SET_GONE } else { TYPE_GONE };
                found.add(format!("`{name}` is gone"), advice);
            }
            Some(_) => {
                let in_answers = old.answers_with(name) && new.answers_with(name);
                found.types(name, name, name, in_answers);
            }
        }
    }
    for (name, was) in &old.directives {
        let Some(is) = new.directives.get(name) else {
            // Every server has these two, and a schema need not say so.
            if !matches!(name.as_str(), "include" | "skip") {
                found.add(format!("`@{name}` is gone"), USED);
            }
            continue;
        };
        found.inputs(&was.arguments, &is.arguments, |argument| {
            format!("@{name}({argument}:)")
        });
        for place in was.places.difference(&is.places) {
            let what = format!("`@{name}` may not stand at `{place}` any more");
            found.add(what, USED);
        }
    }
    found.breaks
}

/// A comparison of two schemas, with what it found so far.
struct Found<'a> {
    old: &'a Schema,
    new: &'a Schema,
    breaks: Vec<Break>,
    /// The types that were compared with one that stands in their place, and
    /// whether in an answer.
    replaced: BTreeSet<(&'a str, &'a str, bool)>,
}

impl<'a> Found<'a> {
    /// A type that stands in the place of two may lack a thing twice.
    fn add(&mut self, what: String, advice: &'static str) {
        if self.breaks.iter().all(|it| it.what != what) {
            self.breaks.push(Break { what, advice });
        }
    }

    /// Compares what type `old` held with what type `new` holds, which has
    /// its name or stands in its place. `at` is what a client knows it by.
    fn types(&mut self, at: &str, old: &'a str, new: &'a str, in_answers: bool) {
        let types = (self.old.types.get(old), self.new.types.get(new));
        let (Some(was), Some(is)) = types else {
            return;
        };
        if was.kind != is.kind {
            let what = format!("`{at}` was {}, and is {}", was.kind, is.kind);
            self.add(what, ANOTHER);
        }
        // An object that leaves an interface says so itself, below.
        if was.kind == "a union" || was.kind == "an interface" && old != new {
            let objects = self.old.objects(old).zip(self.new.objects(new));
            let (before, now) = objects.unwrap_or_default();
            for object in before.difference(&now) {
                self.add(format!("`{object}` is no member of `{at}` any more"), LINK);
            }
        }
        // An object and an interface are read alike. Two other kinds have
        // nothing else in common.
        if was.kind != is.kind && (was.fields.is_empty() || is.fields.is_empty()) {
            return;
        }
        for (field, was) in &was.fields {
            let at = format!("{at}.{field}");
            match is.fields.get(field) {
                None if was.deprecated => {}
                None => self.add(format!("`{at}` is gone"), GONE),
                Some(is) => {
                    if !reads(&was.of, &is.of) {
                        let what = format!("`{at}` was `{}`, and is `{}`", was.of, is.of);
                        self.add(what, READ);
                        self.in_its_place(&at, &was.of, &is.of, true);
                    }
                    self.inputs(&was.arguments, &is.arguments, |argument| {
                        format!("{at}({argument}:)")
                    });
                }
            }
        }
        self.inputs(&was.inputs, &is.inputs, |input| format!("{at}.{input}"));
        if is.one_of && !was.one_of {
            let what = format!("`{at}` takes one of its fields, and no more");
            self.add(what, ANOTHER);
        }
        for (value, deprecated) in &was.values {
            if !deprecated && !is.values.contains_key(value) {
                self.add(format!("`{at}.{value}` is gone"), GONE);
            }
        }
        for value in is.values.keys() {
            if in_answers && !was.values.contains_key(value) {
                self.add(format!("`{at}.{value}` is new in answers"), VALUE);
            }
        }
        if was.kind != "a union" {
            for interface in was.linked.difference(&is.linked).filter(|it| *it != new) {
                let what = format!("`{at}` does not implement `{interface}` any more");
                self.add(what, LINK);
            }
        }
    }

    /// Compares the types that `old` and `new` name, where these differ in
    /// that at `at`. Many clients never name a type, such as one that got
    /// another name: to declare that must not hide what else they lose.
    fn in_its_place(&mut self, at: &str, old: &'a Type, new: &'a Type, in_answers: bool) {
        match (&old.base, &new.base) {
            (BaseType::List(old), BaseType::List(new)) => {
                self.in_its_place(at, old, new, in_answers);
            }
            (BaseType::Named(old), BaseType::Named(new)) => {
                let first = old != new && self.replaced.insert((old, new, in_answers));
                let lives_on = self.new.types.contains_key(old.as_str());
                if first {
                    self.types(if lives_on { at } else { old }, old, new, in_answers);
                }
            }
            _ => {}
        }
    }

    /// Compares two versions of a field's arguments, or of an input object's
    /// fields, each at the coordinate that `at` gives it.
    fn inputs(
        &mut self,
        old: &'a BTreeMap<String, Input>,
        new: &'a BTreeMap<String, Input>,
        at: impl Fn(&str) -> String,
    ) {
        for (name, was) in old {
            let at = at(name);
            match new.get(name) {
                None if was.deprecated => {}
                None => self.add(format!("`{at}` is gone"), INPUT_GONE),
                Some(is) => {
                    if !takes(&was.of, &is.of) {
                        let what = format!("`{at}` took `{}`, and takes `{}`", was.of, is.of);
                        self.add(what, SENT);
                        self.in_its_place(&at, &was.of, &is.of, false);
                    }
                    // Where it could be null and may not any more, that says it.
                    if is.required && !was.required && !was.of.nullable {
                        let what = format!("`{at}` has no default any more, and is required");
                        self.add(what, REQUIRED);
                    }
                }
            }
        }
        for (name, is) in new {
            if is.required && !old.contains_key(name) {
                let what = format!("`{}` is new, and required", at(name));
                self.add(what, REQUIRED);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_root;

    const BASE: &str = r#"
schema { query: Query mutation: Mutation }

type Query {
  order(id: ID!): Order
  orders(first: Int = 20, status: Status, sort: [Sort!]): [Order!]!
  search(text: String!, in: Shop! = HERE): [Found!]!
  node(key: ID!, depth: Int! @deprecated): Node
  past(year: Int @deprecated): Past @deprecated(reason: "use `order` instead")
}

type Mutation { placeOrder(input: PlaceOrder!): Order! }

interface Node { id: ID! }

type Order implements Node {
  id: ID!
  note: String
  lines: [Line]!
  state: Status!
  customer: String @deprecated
}

type Line { sku: String! parts: [Line!] }

type Past { reason: Reason }

enum Reason { AGE SPACE }

union Found = Order | Line

enum Status { PLACED CANCELLED LOST @deprecated }

enum Sort { NEWEST OLDEST }

enum Shop { HERE THERE }

input PlaceOrder {
  total: Int!
  currency: String! = "EUR"
  remark: String
  agent: Agent @deprecated
}

input Agent { name: String }

directive @only(if: Boolean!) on FIELD | INLINE_FRAGMENT
directive @skip on FRAGMENT_SPREAD
directive @specifiedBy(url: String!) on SCALAR
directive @mark on
  | QUERY | MUTATION | SUBSCRIPTION
  | FRAGMENT_DEFINITION | FRAGMENT_SPREAD | VARIABLE_DEFINITION
"#;

    /// Changes of one place in [`BASE`], each with the break that it makes.
    const BREAKS: &str = "\
mutation: Mutation -> -> the operation `mutation` is gone
type Line -> interface Line -> `Line` was an object, and is an interface
note: String -> -> `Order.note` is gone
note: String -> memo: String -> `Order.note` is gone
note: String -> note: Int -> `Order.note` was `String`, and is `Int`
state: Status! -> state: Status -> `Order.state` was `Status!`, and is `Status`
[Order!]! -> [Order]! -> `Query.orders` was `[Order!]!`, and is `[Order]!`
(id: ID!): Order -> (id: ID!): [Order] -> `Query.order` was `Order`, and is `[Order]`
customer: String -> customer: Int -> `Order.customer` was `String`, and is `Int`
first: Int = 20, -> -> `Query.orders(first:)` is gone
first: Int -> first: Int! -> `Query.orders(first:)` took `Int`, and takes `Int!`
[Sort!] -> Sort -> `Query.orders(sort:)` took `[Sort!]`, and takes `Sort`
key: ID! -> key: ID!, of: Int! -> `Query.node(of:)` is new, and required
, depth: Int! @deprecated -> -> `Query.node(depth:)` is gone
= HERE -> -> `Query.search(in:)` has no default any more, and is required
total: Int! -> -> `PlaceOrder.total` is gone
total: Int! -> total: Int! tax: Int! -> `PlaceOrder.tax` is new, and required
remark: String -> remark: String! -> `PlaceOrder.remark` took `String`, and takes `String!`
= \"EUR\" -> -> `PlaceOrder.currency` has no default any more, and is required
input PlaceOrder -> input PlaceOrder @oneOf -> `PlaceOrder` takes one of its fields, and no more
CANCELLED -> -> `Status.CANCELLED` is gone
CANCELLED -> CANCELLED PAID -> `Status.PAID` is new in answers
OLDEST -> -> `Sort.OLDEST` is gone
| Line -> -> `Line` is no member of `Found` any more
implements Node -> -> `Order` does not implement `Node` any more
@only -> @unless -> `@only` is gone
(if: Boolean!) -> -> `@only(if:)` is gone
if: Boolean! -> if: Boolean!, of: Int! -> `@only(of:)` is new, and required
| INLINE_FRAGMENT -> -> `@only` may not stand at `INLINE_FRAGMENT` any more
FIELD | -> -> `@only` may not stand at `FIELD` any more
| QUERY -> -> `@mark` may not stand at `QUERY` any more
| MUTATION -> -> `@mark` may not stand at `MUTATION` any more
| SUBSCRIPTION -> -> `@mark` may not stand at `SUBSCRIPTION` any more
| FRAGMENT_DEFINITION -> -> `@mark` may not stand at `FRAGMENT_DEFINITION` any more
| FRAGMENT_SPREAD -> -> `@mark` may not stand at `FRAGMENT_SPREAD` any more
| VARIABLE_DEFINITION -> -> `@mark` may not stand at `VARIABLE_DEFINITION` any more
";

    /// Changes of one place in [`BASE`] that break no client.
    const PASSES: &str = "\
type Line -> type Tax { rate: Int! } type Line
type Line { -> type Line implements Node { id: ID!
note: String -> note: String!
lines: [Line]! -> lines: [Line!]! tax(of: Int): Int
state: Status! -> state: Status! @deprecated
status: Status, -> status: Status, by: Int, page: Int! = 1,
text: String! -> text: String
first: Int = 20 -> first: Int = 50
depth: Int! @deprecated -> depth: Int @deprecated
total: Int! -> total: Int tax: Int rate: Int! = 1
Found = Order | Line -> Found = Order | Line | Past
OLDEST -> OLDEST LARGEST
on FIELD | INLINE_FRAGMENT -> on QUERY | INLINE_FRAGMENT | FIELD
directive @skip on FRAGMENT_SPREAD ->
directive @specifiedBy(url: String!) on SCALAR ->
customer: String @deprecated ->
LOST @deprecated ->
agent: Agent @deprecated ->
(year: Int @deprecated) ->
";

    fn between(old: &str, new: &str) -> Vec<(String, &'static str)> {
        let [old, new] = [old, new].map(|text| Schema::read(text).expect("a schema"));
        let found = compare(&old, &new).into_iter();
        found.map(|it| (it.what, it.advice)).collect()
    }

    /// The breaks between [`BASE`] and the same with each of these texts,
    /// which it holds once, replaced by the one beside it.
    fn after(edits: &[(&str, &str)]) -> Vec<String> {
        let mut changed = BASE.to_owned();
        for (old, new) in edits {
            assert_eq!(changed.matches(old).count(), 1, "{old}");
            changed = changed.replace(old, new);
        }
        let found = between(BASE, &changed).into_iter();
        found.map(|(what, _)| what).collect()
    }

    /// The parts of each line of a table.
    fn rows<const PARTS: usize>(table: &str) -> impl Iterator<Item = [&str; PARTS]> {
        table.lines().map(|line| {
            let parts: Vec<&str> = line.split("->").map(str::trim).collect();
            parts.try_into().expect("as many parts in each line")
        })
    }

    #[test]
    fn each_change_that_can_break_a_client_is_named() {
        for [old, new, what] in rows(BREAKS) {
            assert_eq!(after(&[(old, new)]), [what], "{old} -> {new}");
        }
    }

    #[test]
    fn what_only_adds_or_asks_for_less_breaks_no_one() {
        for [old, new] in rows(PASSES) {
            assert_eq!(after(&[(old, new)]), [""; 0], "{old} -> {new}");
        }

        // A value is new in answers only where the enum was in some before,
        // and still is.
        let begins = after(&[
            ("OLDEST", "OLDEST LARGEST"),
            ("note: String", "note: String by: Sort"),
        ]);
        assert_eq!(begins, [""; 0]);
        let ends = after(&[("reason: Reason", "at: Int"), ("SPACE", "SPACE OTHER")]);
        assert_eq!(ends, ["`Past.reason` is gone"]);
    }

    #[test]
    fn a_type_goes_with_what_led_to_it() {
        let found = after(&[
            ("type Line { sku: String! parts: [Line!] }", ""),
            ("lines: [Line]!", ""),
            ("| Line", ""),
        ]);
        let union = "`Line` is no member of `Found` any more";
        assert_eq!(found, [union, "`Line` is gone", "`Order.lines` is gone"]);

        // Only what was deprecated led to these.
        let past = BASE
            .lines()
            .find(|line| line.contains("past("))
            .expect("the field");
        let found = after(&[
            (past, ""),
            ("type Past { reason: Reason }", ""),
            ("enum Reason { AGE SPACE }", ""),
            ("agent: Agent @deprecated", ""),
            ("input Agent { name: String }", ""),
        ]);
        assert_eq!(found, [""; 0]);
    }

    #[test]
    fn a_type_is_in_use_while_a_request_comes_to_it() {
        let schema = |query: &str, rest: &str| {
            let order = "type Order { id: ID }";
            format!("schema {{ query: Query }} type Query {{ {query} }} {order} {rest}")
        };
        let argument = between(
            &schema("order(tint: Tint @deprecated): Order", "enum Tint { RED }"),
            &schema("order: Order", ""),
        );
        assert_eq!(argument, []);
        let directive = between(
            &schema(
                "order: Order",
                "enum Tint { RED } directive @in(tint: Tint) on FIELD",
            ),
            &schema("order: Order", "directive @in on FIELD"),
        );
        let gone = [
            ("`Tint` is gone", TYPE_GONE),
            ("`@in(tint:)` is gone", INPUT_GONE),
        ];
        assert_eq!(
            directive,
            gone.map(|(what, advice)| (what.to_owned(), advice))
        );

        // A fragment goes from a union to its member, and back.
        let note = between(
            &schema(
                "found: Found note: Note @deprecated",
                "union Found = Order | Note type Note { id: ID }",
            ),
            &schema("found: Found", "union Found = Order"),
        );
        let no_member = "`Note` is no member of `Found` any more";
        let gone = [(no_member, LINK), ("`Note` is gone", TYPE_GONE)];
        assert_eq!(note, gone.map(|(what, advice)| (what.to_owned(), advice)));

        let found = between(
            &schema(
                "order: Order found: Found @deprecated",
                "union Found = Order",
            ),
            &schema("order: Order", ""),
        );
        assert_eq!(found, [("`Found` is gone".to_owned(), SET_GONE)]);
    }

    #[test]
    fn a_break_says_what_to_do_instead() {
        for (old, new, advice) in [
            ("note: String", "", GONE),
            ("CANCELLED", "", GONE),
            ("remark: String", "", INPUT_GONE),
            ("note: String", "note: Int", READ),
            ("total: Int!", "total: ID!", SENT),
            ("total: Int!", "total: Int! tax: Int!", REQUIRED),
            ("= HERE", "", REQUIRED),
            ("CANCELLED", "CANCELLED PAID", VALUE),
            ("type Line", "interface Line", ANOTHER),
            ("implements Node", "", LINK),
            ("mutation: Mutation", "", USED),
            ("@only", "@unless", USED),
            ("FIELD |", "", USED),
        ] {
            let [(_, said)] = &between(BASE, &BASE.replace(old, new))[..] else {
                panic!("{old} -> {new}");
            };
            assert_eq!(*said, advice, "{old} -> {new}");
        }
    }

    #[test]
    fn what_takes_the_place_of_a_type_hides_nothing_that_went_with_it() {
        let root = after(&[
            ("query: Query", "query: Root"),
            ("type Query {\n  order(id: ID!): Order\n", "type Root {\n"),
        ]);
        let start = "the operation `query` starts at `Root`, and not `Query`";
        assert_eq!(root, [start, "`Query.order` is gone", "`Query` is gone"]);
        // Also where the old one lives on, and only a fragment can tell.
        let query = BASE.find("type Query").zip(BASE.find("type Mutation"));
        let (from, to) = query.expect("both types");
        let twin = BASE[from..to].replace("type Query", "type Root");
        let changed = BASE.replace("query: Query", "query: Root") + &twin;
        assert_eq!(between(BASE, &changed), [(start.to_owned(), START)]);
        let (order, _) = twin.split_once("  orders(").expect("its first field");
        let first = between(
            BASE,
            &(BASE.replace("query: Query", "query: Root") + order + "}"),
        );
        assert!(first.contains(&("`Root.orders` is gone".to_owned(), GONE)));

        // Another name, each time. What holds itself is compared once.
        let object = after(&[
            (
                "type Line { sku: String! parts: [Line!] }",
                "type Item { sku: String parts: [Item!] }",
            ),
            ("lines: [Line]!", "lines: [Item]!"),
            ("| Line", "| Item"),
        ]);
        let line = [
            "`Line` is no member of `Found` any more",
            "`Line` is gone",
            "`Order.lines` was `[Line]!`, and is `[Item]!`",
            "`Line.parts` was `[Line!]`, and is `[Item!]`",
            "`Line.sku` was `String!`, and is `String`",
        ];
        assert_eq!(object, line);
        let input = after(&[
            ("(input: PlaceOrder!)", "(input: NewOrder!)"),
            ("input PlaceOrder {", "input NewOrder { tax: Int!"),
        ]);
        let place_order = [
            "`Mutation.placeOrder(input:)` took `PlaceOrder!`, and takes `NewOrder!`",
            "`PlaceOrder.tax` is new, and required",
            "`PlaceOrder` is gone",
        ];
        assert_eq!(input, place_order);
        // One that is sent and answered.
        let values = after(&[
            ("status: Status,", "status: State,"),
            ("state: Status!", "state: State!"),
            ("enum Status { PLACED CANCELLED", "enum State { PLACED PAID"),
        ]);
        let status = [
            "`Order.state` was `Status!`, and is `State!`",
            "`Status.CANCELLED` is gone",
            "`Status.PAID` is new in answers",
            "`Query.orders(status:)` took `Status`, and takes `State`",
            "`Status` is gone",
        ];
        assert_eq!(values, status);

        // Another type in one place, while the old one lives on in others.
        let narrower = after(&[("(id: ID!): Order", "(id: ID!): Node")]);
        let order = [
            "`Query.order` was `Order`, and is `Node`",
            "`Query.order` was an object, and is an interface",
            "`Query.order.lines` is gone",
            "`Query.order.note` is gone",
            "`Query.order.state` is gone",
        ];
        assert_eq!(narrower, order);

        let other = after(&[("(id: ID!): Order", "(id: ID!): Found")]);
        let order = [
            "`Query.order` was `Order`, and is `Found`",
            "`Query.order` was an object, and is a union",
        ];
        assert_eq!(other, order);

        // What an answer may hold no more, where no type says so itself.
        let interface = after(&[
            ("union Found = Order | Line", "interface Found { id: ID! }"),
            ("implements Node", "implements Node & Found"),
        ]);
        let found = "`Found` was a union, and is an interface";
        let line = "`Line` is no member of `Found` any more";
        assert_eq!(interface, [found, line]);
        let object = after(&[("): [Found!]!", "): [Line!]!")]);
        let search = [
            "`Query.search` was `[Found!]!`, and is `[Line!]!`",
            "`Query.search` was a union, and is an object",
            "`Order` is no member of `Query.search` any more",
        ];
        assert_eq!(object, search);
        let entity = [
            ("): Node", "): Entity"),
            ("enum Sort", "interface Entity { id: ID! } enum Sort"),
        ];
        let node = "`Query.node` was `Node`, and is `Entity`";
        let order = "`Order` is no member of `Query.node` any more";
        assert_eq!(after(&entity), [node, order]);
        let both = ("implements Node", "implements Node & Entity");
        assert_eq!(after(&[entity[0], entity[1], both]), [node]);

        // And what else a break of one place may go with.
        let null = after(&[("state: Status!", "state: Status"), ("CANCELLED", "")]);
        let state = "`Order.state` was `Status!`, and is `Status`";
        assert_eq!(null, [state, "`Status.CANCELLED` is gone"]);
        let kind = after(&[("type Line { sku: String!", "interface Line {")]);
        let was = "`Line` was an object, and is an interface";
        assert_eq!(kind, [was, "`Line.sku` is gone"]);
        let default = after(&[("String! = \"EUR\"", "Shop!")]);
        let currency = [
            "`PlaceOrder.currency` took `String!`, and takes `Shop!`",
            "`PlaceOrder.currency` has no default any more, and is required",
        ];
        assert_eq!(default, currency);
    }

    #[test]
    fn a_line_declares_its_own_break_and_no_other() {
        let all: BTreeSet<&str> = rows(BREAKS).map(|[_, _, what]| what).collect();
        for what in &all {
            let file = format!("# Breaks\n\n- 2027-01-01: {what}: nobody used it.\n");
            for other in &all {
                assert_eq!(is_declared(&file, other), what == other, "{file}{other}");
            }
        }
        for line in [
            "- 2027-01-01: `Order.note` is gone",
            "- 2027-01-01: `Order.note` is gone: ",
            &format!("- 2027-01-01: `Order.note` is gone: {REASON}"),
            "- 1 January 2027: `Order.note` is gone: use `remark`",
            "- 2027-01-01T00:00Z: `Order.note` is gone: use `remark`",
            "- 2027/01/01: `Order.note` is gone: use `remark`",
            "- `Order.note` is gone: use `remark`",
            "2027-01-01: `Order.note` is gone: use `remark`",
            "- 2027-01-01: `Order.notes` is gone: use `remark`",
        ] {
            assert!(!is_declared(line, "`Order.note` is gone"), "{line}");
        }
        let link = "- 2027-01-01: `Order.note` is gone: <https://example.com/orders> says why.";
        assert!(is_declared(link, "`Order.note` is gone"));
    }

    #[test]
    fn the_servers_schema_is_read_whole() {
        let text = fs::read_to_string(workspace_root().join(SCHEMA)).expect("the schema");
        let schema = Schema::read(&text).expect("it is read");

        // A line of a description may begin with such a word too.
        let code: String = text.split("\"\"\"").step_by(2).collect();
        let kinds = ["type", "enum", "input", "interface", "union", "scalar"];
        let types = code.lines().filter_map(|line| line.split_once(' '));
        let types = types.filter(|(first, _)| kinds.contains(first));
        assert_eq!(schema.types.len(), types.count());
        assert_eq!(compare(&schema, &schema).len(), 0);

        let headless = text.replace("schema {", "extend type Query {");
        let refused = Schema::read(&headless).expect_err("no root");
        assert!(refused.contains("schema { query"), "{refused}");
    }
}
