//! Use cases authorize ([AGENTS.md rule 13](../../AGENTS.md#rules),
//! [ADR 0080](../../docs/adr/0080-check-that-use-cases-authorize.md)).
//!
//! An entry point of a use case is an `async fn` of a module's application
//! crate that takes the caller's `Actor` and that other crates can call: one
//! that is `pub`, a method of a trait that the crate implements, or a
//! default method of a `pub` trait of the crate. Each must ask its
//! `Authorizer` with one of [`ASKS`], itself or through a function of its
//! crate that it calls, such as a method of its own type or another use case
//! that it holds in a field. Otherwise it is one of the exceptions of
//! [ADR 0033](../../docs/adr/0033-who-authorizes.md), and says which in a
//! comment on a line of its own above it: `// authorization: <reason>`.
//!
//! The check reads syntax, as any build without `test` compiles the crate,
//! whatever features and target it has: it sees what a function calls, not
//! what a value is. A call asks when its method is named as one of
//! [`ASKS`], whatever its receiver, since no other type has methods of those
//! names, or when it is a function of the `Authorizer` trait,
//! `Authorizer::authorize(…)`. A call to a function of the crate is followed
//! where its path leads: `self.check(…)` and `Self::check(…)` to the method
//! of the caller's type, `self.get_order.execute(…)` to the method of the
//! type of that field, `GetOrder::execute(…)` to the method of that type,
//! and `readable_file(…)` or `get_file::readable_file(…)` to the function of
//! the module that the path names, through `crate`, `self`, `super` and the
//! names that the caller's module brings in with `use`. A type is known by
//! its module as well as its name, wherever its `impl` is and however a path
//! names it. A call it cannot follow, such as one through a local variable
//! or into another crate, does not ask. It sees that a use case asks, not
//! what it asks nor what it does with the answer: its tests show that.
//!
//! It counts only what every build without `test` asks. In a function's
//! body, a statement, an expression, a match arm or a field whose `cfg` or
//! `cfg_attr` may leave it out of one of those builds, as one on a feature
//! or the target can, is read as absent, and so are the items declared in
//! the body, such as a nested `fn`: their calls are their own. A name that a
//! local binding or an item of the body takes there, as a closure does, is
//! not followed to the module's function of that name. Where a call may lead
//! to more than one function, as to a helper with a version for each
//! target, or to a field whose type a `cfg` chooses, it asks only if each of
//! them asks. A call that may lead out of the crate in some build does not
//! ask: one through a `use`, a glob or a re-export that may bring in
//! another crate's function, or through a module that a build may leave out
//! or read from another file, where another crate's may take its place. An
//! exception is named only by a comment, never by text in a string.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use syn::visit::Visit;

use crate::{
    architecture::{entries, file_name},
    integrations::{self, Build},
};

/// The methods of `kernel::Authorizer` that refuse a caller whom no policy
/// allows. `decide` only answers, and so does not count.
pub const ASKS: [&str; 4] = [
    "authorize",
    "authorize_each",
    "authorize_or_hide",
    "authorize_or_hide_unless_readable",
];

/// The trait whose functions [`ASKS`] names, when a path calls them:
/// `Authorizer::authorize(…)`.
const AUTHORIZER: &str = "Authorizer";

/// What starts the comment that names an exception, before its reason.
pub const EXCEPTION: &str = "// authorization:";

/// How many `use`s, one through another, the check follows to find where a
/// path leads. More would be a loop, which rustc refuses.
const USES: usize = 16;

/// Checks the application crate of each module under `root`. Returns one
/// message for each entry point of a use case that neither asks its
/// `Authorizer` nor names its exception, and for each file of the crate that
/// does not parse; each says how to fix it.
pub fn check(root: &Path) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    for module in entries(&root.join("modules"))? {
        let lib = Path::new("modules")
            .join(file_name(&module))
            .join("application/src/lib.rs");
        if root.join(&lib).is_file() {
            problems.extend(check_crate(root, &lib));
        }
    }
    Ok(problems)
}

/// The problems of the crate whose library starts at `lib`, relative to
/// `root`, read as any build without `test` compiles it.
fn check_crate(root: &Path, lib: &Path) -> Vec<String> {
    let build = Build::OutsideTests;
    let read = |path: &Path| fs::read_to_string(root.join(path)).ok();
    let declared = integrations::declared(lib, build, read);
    let mut problems: Vec<String> = declared
        .unread
        .iter()
        .map(|file| {
            format!(
                "{file} does not parse as Rust, so the check that use cases ask their \
                 Authorizer cannot read it. Fix its syntax: `cargo build` shows where.",
                file = file.display(),
            )
        })
        .collect();
    let mut code = Code::default();
    for file in declared
        .files
        .iter()
        .filter(|file| !declared.unread.contains(file))
    {
        let Some(text) = read(file) else { continue };
        let Ok(syntax) = syn::parse_file(&text) else {
            continue;
        };
        // A file that its own `#![cfg]` leaves out holds nothing there.
        if !integrations::compiled(&syntax.attrs, build) {
            continue;
        }
        let lines: Vec<&str> = text.lines().collect();
        let comments = comment_lines(&text);
        // A file that two `mod`s bring in, as a `#[path]` can, is read as
        // each of those modules, where its paths may lead elsewhere.
        let modules = declared.modules.get(file).cloned().unwrap_or_default();
        for module in modules {
            // One that its file's `#![cfg]` may leave out may be another
            // crate's where it is.
            if !integrations::always_compiled(&syntax.attrs) {
                code.conditional.insert(module.clone());
            }
            let source = Source {
                file,
                lines: &lines,
                comments: &comments,
                module,
            };
            code.read(&source, &syntax.items, build);
        }
    }
    for function in code.unauthorized() {
        let problem = format!(
            "{file}:{line}: `{name}` takes the caller's `Actor` but never asks its `Authorizer`. \
             A use case that reads or changes data asks before it returns or changes anything \
             (AGENTS.md rule 13): call `self.authorizer.authorize(actor, \
             &ACTION.on(resource)).await?`, or `authorize_or_hide`, \
             `authorize_or_hide_unless_readable` or `authorize_each`, in it or in a function of \
             its crate that it calls, such as a method of its own or another use case that it \
             holds. Write that call plainly, where every build without `test` makes it: one \
             under a `cfg` or `cfg_attr` that a feature or the target decides, in a function \
             declared inside the use case, or through a name that a local binding takes, such \
             as a closure's, does not count, and nor does a call that may lead to a version \
             that does not ask, or to another crate's function, as one through a glob, a `use`, \
             a re-export or a module that some builds leave out may: call the function by its \
             path from `crate`, where it is defined. If it is one of the exceptions of ADR \
             0033, an identity flow that proves who the caller is or a use case that only the \
             system or a bridge calls, say which in a comment on a line of its own above it: \
             `{EXCEPTION} <reason>`.",
            file = function.file.display(),
            line = function.line,
            name = function.name(),
        );
        // A file read as two modules can fail as both.
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    }
    problems
}

/// Where items are read from: their file, its lines, those of its lines
/// that start with a comment, and the module that holds them, by the names
/// of the modules from the crate's root.
struct Source<'a> {
    file: &'a Path,
    lines: &'a [&'a str],
    comments: &'a BTreeSet<usize>,
    module: Vec<String>,
}

/// The functions of a crate, the fields of its structs and the names that
/// its modules declare and bring in, as far as the check needs them.
#[derive(Debug, Default)]
struct Code {
    functions: Vec<Function>,
    /// The types that each field of a struct may name, by the struct, its
    /// module's names then its own, and by the field's name: one for each
    /// declaration of the field that a build without `test` may compile, as
    /// the struct's module writes it, `GetOrder` for `get_order: GetOrder`,
    /// or for `Arc<GetOrder>`, and `None` for a type it does not follow,
    /// such as a trait object.
    fields: BTreeMap<(Vec<String>, String), Vec<Option<Written>>>,
    /// Each module of the crate, by the names of the modules from its root:
    /// `[]` for `lib.rs`, `["get_file"]` for `get_file.rs`.
    modules: BTreeSet<Vec<String>>,
    /// For each module, by its names, whether each `mod` that declares it is
    /// in every build without `test` that compiles the module around it.
    declarations: BTreeMap<Vec<String>, Vec<bool>>,
    /// The files that each module is read from.
    files: BTreeMap<Vec<String>, BTreeSet<PathBuf>>,
    /// The modules whose file's own `#![cfg]` may leave them out of a build
    /// without `test`.
    conditional: BTreeSet<Vec<String>>,
    /// The types, traits and type aliases that each module declares, by the
    /// module's names.
    types: BTreeMap<Vec<String>, Vec<Type>>,
    /// What the `use`s of each module bring in, by the module's names.
    uses: BTreeMap<Vec<String>, Vec<Use>>,
}

/// A path to a type, as a module writes it.
#[derive(Debug, Clone)]
struct Written {
    /// The module, by its names from the crate's root.
    module: Vec<String>,
    /// The path's names: `["GetOrder"]`, or `["crate", "orders",
    /// "GetOrder"]`.
    path: Vec<String>,
}

/// A type, a trait or a type alias that a module declares.
#[derive(Debug)]
struct Type {
    name: String,
    /// For a type alias, the path that it stands for, as its module writes
    /// it: empty where the check cannot follow it.
    alias: Option<Vec<String>>,
    /// Whether every build without `test` that compiles its module compiles
    /// it.
    always: bool,
}

/// The type, or the trait, that a method belongs to, as the check knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Owner {
    /// Those of the crate that it may be, in one build or another, each by
    /// the names of its module from the crate's root, then its own.
    Known(Vec<Vec<String>>),
    /// One whose path the check cannot follow, such as a type that a macro
    /// declares, by its last name: it may be any type of that name.
    Unknown(String),
}

/// A name that a `use` brings into its module, and the path it stands for,
/// as the `use` writes it: `readable_file` for
/// `crate::get_file::readable_file`. A glob, `use crate::lookup::*;`, brings
/// in `*`, for the module it names.
#[derive(Debug)]
struct Use {
    name: String,
    path: Vec<String>,
    /// Whether every build without `test` compiles it.
    always: bool,
    /// Whether it is more than private, and so re-exports what it brings
    /// in, to a glob of its module.
    shared: bool,
}

/// A function or a method, and what it calls.
#[derive(Debug)]
struct Function {
    /// Its file, relative to the workspace root.
    file: PathBuf,
    /// The module that holds it, by the names of the modules from the
    /// crate's root.
    module: Vec<String>,
    /// The line of its `fn`, counted from 1.
    line: usize,
    /// The type whose method it is, or the trait whose default method it
    /// is, if it is either, as its module writes it: `["GetOrder"]`, or
    /// `["crate", "orders", "GetOrder"]`.
    owner: Option<Vec<String>>,
    name: String,
    /// Whether it is an entry point of a use case: an `async fn` that takes
    /// the caller's `Actor`, `pub`, a method of a trait, or a default method
    /// of a `pub` trait.
    entry: bool,
    /// Whether every build without `test` that compiles its module compiles
    /// it.
    always: bool,
    /// Whether a comment names its exception.
    excepted: bool,
    /// Whether it asks the `Authorizer` itself.
    asks: bool,
    /// The functions of its crate that it may call.
    calls: Vec<Call>,
}

impl Function {
    /// Its name, after its type's if it is a method: `GetOrder::execute`.
    fn name(&self) -> String {
        match self.owner.as_ref().and_then(|owner| owner.last()) {
            Some(owner) => format!("{owner}::{}", self.name),
            None => self.name.clone(),
        }
    }
}

/// A call that may be to a function of the crate.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    /// `self.name(…)`.
    OnSelf(String),
    /// `self.field.name(…)`.
    OnField { field: String, name: String },
    /// `name(…)`, or `path::name(…)`, where the path is `Self`, a type or a
    /// module: each of its names, the function's last.
    Path(Vec<String>),
}

impl Code {
    /// Adds what `items` hold, from `source`, as `build` compiles them.
    fn read(&mut self, source: &Source<'_>, items: &[syn::Item], build: Build<'_>) {
        self.modules.insert(source.module.clone());
        self.files
            .entry(source.module.clone())
            .or_default()
            .insert(source.file.to_path_buf());
        for item in items {
            match item {
                syn::Item::Fn(function) if integrations::compiled(&function.attrs, build) => {
                    let public = matches!(function.vis, syn::Visibility::Public(_));
                    let head = Head {
                        attrs: &function.attrs,
                        vis: &function.vis,
                        sig: &function.sig,
                        around: None,
                        always: integrations::always_compiled(&function.attrs),
                    };
                    self.add(source, None, public, &head, &function.block);
                }
                syn::Item::Impl(block) if integrations::compiled(&block.attrs, build) => {
                    let Some(owner) = type_path(&block.self_ty) else {
                        continue;
                    };
                    for inner in &block.items {
                        let syn::ImplItem::Fn(method) = inner else {
                            continue;
                        };
                        if !integrations::compiled(&method.attrs, build) {
                            continue;
                        }
                        // A trait's method can be called wherever the trait
                        // and the type can be named.
                        let public = block.trait_.is_some()
                            || matches!(method.vis, syn::Visibility::Public(_));
                        let head = Head {
                            attrs: &method.attrs,
                            vis: &method.vis,
                            sig: &method.sig,
                            around: Some(&block.generics),
                            always: integrations::always_compiled(&block.attrs)
                                && integrations::always_compiled(&method.attrs),
                        };
                        self.add(source, Some(owner.clone()), public, &head, &method.block);
                    }
                }
                syn::Item::Trait(definition)
                    if integrations::compiled(&definition.attrs, build) =>
                {
                    self.declare(source, &definition.ident, None, &definition.attrs);
                    // A default method of a `pub` trait can be called on
                    // each type that implements it and does not replace it.
                    let public = matches!(definition.vis, syn::Visibility::Public(_));
                    let inherited = syn::Visibility::Inherited;
                    for inner in &definition.items {
                        let syn::TraitItem::Fn(method) = inner else {
                            continue;
                        };
                        let Some(block) = &method.default else {
                            continue;
                        };
                        if !integrations::compiled(&method.attrs, build) {
                            continue;
                        }
                        let head = Head {
                            attrs: &method.attrs,
                            vis: &inherited,
                            sig: &method.sig,
                            around: Some(&definition.generics),
                            always: integrations::always_compiled(&definition.attrs)
                                && integrations::always_compiled(&method.attrs),
                        };
                        let owner = Some(vec![definition.ident.to_string()]);
                        self.add(source, owner, public, &head, block);
                    }
                }
                syn::Item::Struct(structure) if integrations::compiled(&structure.attrs, build) => {
                    self.declare(source, &structure.ident, None, &structure.attrs);
                    let mut owner = source.module.clone();
                    owner.push(structure.ident.to_string());
                    // Each declaration of a field that a build may compile
                    // is one of its types, as `#[cfg(not(test))]` and
                    // `#[cfg(test)]` give two.
                    for field in &structure.fields {
                        if let Some(name) = &field.ident
                            && integrations::compiled(&field.attrs, build)
                        {
                            let written = type_path(&field.ty).map(|path| Written {
                                module: source.module.clone(),
                                path,
                            });
                            self.fields
                                .entry((owner.clone(), name.to_string()))
                                .or_default()
                                .push(written);
                        }
                    }
                }
                syn::Item::Enum(enumeration)
                    if integrations::compiled(&enumeration.attrs, build) =>
                {
                    self.declare(source, &enumeration.ident, None, &enumeration.attrs);
                }
                syn::Item::Union(union) if integrations::compiled(&union.attrs, build) => {
                    self.declare(source, &union.ident, None, &union.attrs);
                }
                syn::Item::Type(alias) if integrations::compiled(&alias.attrs, build) => {
                    let path = type_path(&alias.ty).unwrap_or_default();
                    self.declare(source, &alias.ident, Some(path), &alias.attrs);
                }
                syn::Item::Use(used) if integrations::compiled(&used.attrs, build) => {
                    // `use ::other::f;` names another crate, which no module
                    // of this one is.
                    let mut prefix: Vec<String> =
                        used.leading_colon.iter().map(|_| "::".to_owned()).collect();
                    let uses = self.uses.entry(source.module.clone()).or_default();
                    let start = uses.len();
                    brought_in(&used.tree, &mut prefix, uses);
                    for brought in uses.iter_mut().skip(start) {
                        brought.always = integrations::always_compiled(&used.attrs);
                        brought.shared = !matches!(used.vis, syn::Visibility::Inherited);
                    }
                }
                syn::Item::Mod(module) if integrations::compiled(&module.attrs, build) => {
                    let mut inner = source.module.clone();
                    inner.push(module.ident.to_string());
                    self.declarations
                        .entry(inner.clone())
                        .or_default()
                        .push(integrations::always_compiled(&module.attrs));
                    if let Some((_, items)) = &module.content {
                        let inner = Source {
                            module: inner,
                            ..*source
                        };
                        self.read(&inner, items, build);
                    }
                }
                _ => {}
            }
        }
    }

    /// Adds `name`, a type, a trait or, with the path it stands for, a type
    /// alias, to what the module of `source` declares.
    fn declare(
        &mut self,
        source: &Source<'_>,
        name: &syn::Ident,
        alias: Option<Vec<String>>,
        attrs: &[syn::Attribute],
    ) {
        self.types
            .entry(source.module.clone())
            .or_default()
            .push(Type {
                name: name.to_string(),
                alias,
                always: integrations::always_compiled(attrs),
            });
    }

    /// Adds the function whose head is `head` and whose body is `block`, a
    /// method of `owner` if it has one.
    fn add(
        &mut self,
        source: &Source<'_>,
        owner: Option<Vec<String>>,
        public: bool,
        head: &Head<'_>,
        block: &syn::Block,
    ) {
        let takes_actor = head.sig.inputs.iter().any(|input| {
            matches!(input, syn::FnArg::Typed(typed) if type_name(&typed.ty).as_deref() == Some("Actor"))
        });
        let mut calls = Calls::default();
        calls.enter(head);
        calls.visit_block(block);
        self.functions.push(Function {
            file: source.file.to_path_buf(),
            module: source.module.clone(),
            line: line(head.sig.fn_token.span),
            owner,
            name: head.sig.ident.to_string(),
            entry: public && head.sig.asyncness.is_some() && takes_actor,
            always: head.always,
            excepted: excepted(
                source.comments,
                source.lines,
                head.first_line(),
                line(head.sig.fn_token.span),
            ),
            asks: calls.asks,
            calls: calls.calls,
        });
    }

    /// The entry points that neither ask nor name their exception.
    fn unauthorized(&self) -> Vec<&Function> {
        let asking = self.asking();
        self.functions
            .iter()
            .zip(asking)
            .filter(|(function, asks)| function.entry && !function.excepted && !asks)
            .map(|(function, _)| function)
            .collect()
    }

    /// Whether each function asks, itself or through a call whose every
    /// function asks, by the index of the function. A loop of calls that
    /// never reaches an ask does not ask.
    fn asking(&self) -> Vec<bool> {
        let owners: Vec<Option<Owner>> = self
            .functions
            .iter()
            .map(|function| self.owner(function))
            .collect();
        let callees: Vec<Vec<Option<Vec<usize>>>> = self
            .functions
            .iter()
            .zip(&owners)
            .map(|(function, owner)| {
                function
                    .calls
                    .iter()
                    .map(|call| self.callees(function, owner.as_ref(), call, &owners))
                    .collect()
            })
            .collect();
        let mut asking: Vec<bool> = self
            .functions
            .iter()
            .map(|function| function.asks)
            .collect();
        loop {
            let mut changed = false;
            for (index, calls) in callees.iter().enumerate() {
                if asking.get(index) == Some(&true) {
                    continue;
                }
                let asks = calls.iter().any(|callees| {
                    callees.as_ref().is_some_and(|callees| {
                        !callees.is_empty()
                            && callees
                                .iter()
                                .all(|callee| asking.get(*callee) == Some(&true))
                    })
                });
                if asks && let Some(found) = asking.get_mut(index) {
                    *found = true;
                    changed = true;
                }
            }
            if !changed {
                return asking;
            }
        }
    }

    /// The type or the trait whose method `function` is, if it is one: the
    /// ones of the crate that its path leads to, or, where the check cannot
    /// follow it, any of its last name.
    fn owner(&self, function: &Function) -> Option<Owner> {
        let path = function.owner.as_ref()?;
        Some(match self.types_at(&function.module, path, 0) {
            Some(types) => Owner::Known(types),
            None => Owner::Unknown(path.last().cloned().unwrap_or_default()),
        })
    }

    /// The functions of the crate that `call`, in `caller`, a method of
    /// `owner` if it is one, may be, in one build or another: `None` where
    /// it may lead to one that the check does not read, such as a method of
    /// a trait object, or a function of another crate. `owners` gives the
    /// owner of each function, by its index.
    fn callees(
        &self,
        caller: &Function,
        owner: Option<&Owner>,
        call: &Call,
        owners: &[Option<Owner>],
    ) -> Option<Vec<usize>> {
        match call {
            Call::OnSelf(name) => self.methods(owner?, name, owners),
            Call::OnField { field, name } => {
                let Owner::Known(structures) = owner? else {
                    return None;
                };
                let mut found = Vec::new();
                for structure in structures {
                    for named in self.fields.get(&(structure.clone(), field.clone()))? {
                        let written = named.as_ref()?;
                        let types = self.types_at(&written.module, &written.path, 0)?;
                        found.extend(self.methods(&Owner::Known(types), name, owners)?);
                    }
                }
                Some(found)
            }
            Call::Path(path) => self.along(caller, owner, path, owners),
        }
    }

    /// The functions of the crate that a call of `path`, in `caller`, may
    /// be, as [`Self::callees`] gives them.
    fn along(
        &self,
        caller: &Function,
        owner: Option<&Owner>,
        path: &[String],
        owners: &[Option<Owner>],
    ) -> Option<Vec<usize>> {
        let module = caller.module.as_slice();
        let (name, qualifier) = path.split_last()?;
        match qualifier {
            [] => self.bare(module, name, 0),
            [only] if only == "Self" => self.methods(owner?, name, owners),
            _ => match self.absolute(module, qualifier, 0) {
                // A function of a module of the crate, as a call of its name
                // there finds it, through what the module brings in too.
                Some(target) if self.modules.contains(&target) => self.bare(&target, name, 0),
                // A method of a type of the crate.
                _ => {
                    let types = self.types_at(module, qualifier, 0)?;
                    self.methods(&Owner::Known(types), name, owners)
                }
            },
        }
    }

    /// The functions of the crate that `name(…)`, in `module`, may call: the
    /// module's own functions of that name and those that its `use`s bring
    /// in by it, and, unless one of those is in every build, those that its
    /// globs bring in, which a build without them reads. `None` where a
    /// `use` may bring in one of another crate, or a glob one that its
    /// module only re-exports, or after `depth` `use`s too many.
    fn bare(&self, module: &[String], name: &str, depth: usize) -> Option<Vec<usize>> {
        if depth > USES {
            return None;
        }
        let uses = self.uses.get(module).map(Vec::as_slice).unwrap_or_default();
        // Where a `cfg` chooses between two places for the module, what is
        // in one may not be in the other.
        let single = self.single(module);
        let mut found = self.function(module, name);
        let mut always = single && self.any_always(&found);
        for used in uses.iter().filter(|used| used.name == name) {
            let target = self.absolute(module, &used.path, 0)?;
            let (last, home) = target.split_last()?;
            if !self.modules.contains(home) {
                return None;
            }
            // What the module that it names has by that name, its own
            // `use`s included.
            let functions = self.bare(home, last, depth + 1)?;
            if functions.is_empty() {
                return None;
            }
            found.extend(functions);
            always |= single && used.always;
        }
        if always {
            return Some(found);
        }
        let mut certain = false;
        let mut elsewhere = false;
        for glob in uses.iter().filter(|used| used.name == "*") {
            match self.absolute(module, &glob.path, 0) {
                Some(target) if self.modules.contains(&target) => {
                    // A glob brings in what its module re-exports, which
                    // the check does not follow: to a module inside it,
                    // as `use super::*;` is, what its private `use`s bring
                    // in too.
                    let inside = module.starts_with(&target);
                    if self.re_exports(&target, name, inside)
                        || self.re_exports(&target, "*", inside)
                    {
                        return None;
                    }
                    let functions = self.function(&target, name);
                    certain |= single
                        && glob.always
                        && self.single(&target)
                        && self.any_always(&functions);
                    found.extend(functions);
                }
                _ => elsewhere = true,
            }
        }
        // Two globs that bring in one name refuse to compile, unless a
        // build leaves one of them out.
        if elsewhere && !certain {
            return None;
        }
        Some(found)
    }

    /// The types and traits of the crate that `path`, as module `module`
    /// writes it, may name, in one build or another: `None` where it may
    /// name one of another crate, or one that the check does not follow, and
    /// where it names none.
    fn types_at(
        &self,
        module: &[String],
        path: &[String],
        depth: usize,
    ) -> Option<Vec<Vec<String>>> {
        let (name, qualifier) = path.split_last()?;
        let home = if qualifier.is_empty() {
            module.to_vec()
        } else {
            self.absolute(module, qualifier, 0)?
        };
        if !self.modules.contains(&home) {
            return None;
        }
        let (types, _) = self.type_in(&home, name, depth)?;
        (!types.is_empty()).then_some(types)
    }

    /// The types and traits of the crate that `name`, in `module`, may
    /// name, as [`Self::bare`] finds functions: those that the module
    /// declares by that name, or a type alias there stands for, and those
    /// that its `use`s bring in by it, and, unless one of those is in every
    /// build, those that its globs bring in. With them, whether one of them
    /// is in every build without `test` that compiles the module. `None`
    /// where it may name one of another crate, or one that the check does
    /// not follow, or after `depth` steps too many.
    fn type_in(
        &self,
        module: &[String],
        name: &str,
        depth: usize,
    ) -> Option<(Vec<Vec<String>>, bool)> {
        if depth > USES {
            return None;
        }
        let single = self.single(module);
        let mut found = Vec::new();
        let mut always = false;
        let declared = self
            .types
            .get(module)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for declared in declared.iter().filter(|declared| declared.name == name) {
            match &declared.alias {
                None => found.push(module.iter().cloned().chain([name.to_owned()]).collect()),
                Some(path) => found.extend(self.types_at(module, path, depth + 1)?),
            }
            always |= single && declared.always;
        }
        let uses = self.uses.get(module).map(Vec::as_slice).unwrap_or_default();
        for used in uses.iter().filter(|used| used.name == name) {
            let target = self.absolute(module, &used.path, 0)?;
            let (last, home) = target.split_last()?;
            if !self.modules.contains(home) {
                return None;
            }
            // A `use` of a function or a module brings in no type.
            let (types, _) = self.type_in(home, last, depth + 1)?;
            if !types.is_empty() {
                found.extend(types);
                always |= single && used.always;
            }
        }
        if always {
            return Some((found, true));
        }
        let mut certain = false;
        let mut elsewhere = false;
        for glob in uses.iter().filter(|used| used.name == "*") {
            match self.absolute(module, &glob.path, 0) {
                Some(target) if self.modules.contains(&target) => {
                    let (types, sure) = self.type_in(&target, name, depth + 1)?;
                    certain |= single && glob.always && sure;
                    found.extend(types);
                }
                _ => elsewhere = true,
            }
        }
        if elsewhere && !certain {
            return None;
        }
        Some((found, certain))
    }

    /// The names, from the crate's root, of `path` as module `module` writes
    /// it: from the root after `crate`, from `module` after `self`, from the
    /// module around it after each `super`, and otherwise from a module that
    /// `module` holds, or from what a `use` of it brings in by that name.
    /// `None` when the path leaves the crate, as one into another crate does,
    /// after `depth` `use`s too many, where its first name may be brought in
    /// more than one way, or only by some builds, and where it goes through
    /// a module that some build may leave out, where another crate's may take
    /// its place: as a first name, which another crate's name may be, or
    /// after it, where a `use` or a glob may bring one in.
    fn absolute(&self, module: &[String], path: &[String], depth: usize) -> Option<Vec<String>> {
        let (first, rest) = path.split_first()?;
        let mut absolute = match first.as_str() {
            "crate" => Vec::new(),
            "self" => module.to_vec(),
            "super" => module.split_last()?.1.to_vec(),
            _ => {
                let held: Vec<String> = module.iter().chain([first]).cloned().collect();
                let uses = self.uses.get(module).map(Vec::as_slice).unwrap_or_default();
                let mut used = uses.iter().filter(|used| used.name == *first);
                match (self.modules.contains(&held), used.next(), used.next()) {
                    (true, None, _) if self.holds(module, first) => held,
                    (false, Some(only), None)
                        if only.always && self.single(module) && depth < USES =>
                    {
                        self.absolute(module, &only.path, depth + 1)?
                    }
                    _ => return None,
                }
            }
        };
        for name in rest {
            if name == "super" {
                absolute.pop()?;
                continue;
            }
            // Past a name that is no module of the crate, such as a type,
            // the check does not follow.
            if !self.modules.contains(&absolute) {
                return None;
            }
            // Where a build may leave a module out, a `use` or a glob of the
            // one around it may bring in another crate's by its name.
            let next: Vec<String> = absolute.iter().chain([name]).cloned().collect();
            if self.modules.contains(&next)
                && !self.holds(&absolute, name)
                && self.uses.get(&absolute).is_some_and(|uses| {
                    uses.iter()
                        .any(|used| used.name == *name || used.name == "*")
                })
            {
                return None;
            }
            absolute = next;
        }
        Some(absolute)
    }

    /// Whether `module` is read from one place: one `mod` declares it, and
    /// one file holds it, so that each build that compiles it compiles all
    /// that it holds, but for their own `cfg`s.
    fn single(&self, module: &[String]) -> bool {
        self.declarations
            .get(module)
            .is_none_or(|declarations| declarations.len() <= 1)
            && self.files.get(module).is_none_or(|files| files.len() <= 1)
    }

    /// Whether module `module` holds a module `name` in every build without
    /// `test` that compiles it: one `mod` declares it, in the only place
    /// `module` is read from, and neither its own `cfg` nor its file's may
    /// leave it out.
    fn holds(&self, module: &[String], name: &str) -> bool {
        let inner: Vec<String> = module.iter().cloned().chain([name.to_owned()]).collect();
        self.single(module)
            && !self.conditional.contains(&inner)
            && self
                .declarations
                .get(&inner)
                .is_some_and(|declarations| declarations.as_slice() == [true])
    }

    /// Whether one of the functions at `indices` is in every build without
    /// `test` that compiles its module.
    fn any_always(&self, indices: &[usize]) -> bool {
        indices.iter().any(|index| {
            self.functions
                .get(*index)
                .is_some_and(|function| function.always)
        })
    }

    /// Whether a `use` of `module` that is more than private, or any where
    /// `private` says that its private ones count, brings in `name`, and so
    /// re-exports it.
    fn re_exports(&self, module: &[String], name: &str, private: bool) -> bool {
        self.uses.get(module).is_some_and(|uses| {
            uses.iter()
                .any(|used| (used.shared || private) && used.name == name)
        })
    }

    /// The methods named `name` of `owner`: for each type or trait of the
    /// crate that it may be, those of its own and those of each `impl` whose
    /// type the check cannot follow and has its last name. `None` where one
    /// that it may be has none, as where a trait gives it the method.
    /// `owners` gives the owner of each function, by its index.
    fn methods(&self, owner: &Owner, name: &str, owners: &[Option<Owner>]) -> Option<Vec<usize>> {
        let of = |index: usize, function: &Function, holds: &dyn Fn(&Owner) -> bool| {
            function.name == name
                && owners
                    .get(index)
                    .and_then(Option::as_ref)
                    .is_some_and(holds)
        };
        match owner {
            Owner::Known(types) => {
                let mut found = Vec::new();
                for named in types {
                    let last = named.last()?;
                    let methods = self.matching(|index, function| {
                        of(index, function, &|owner: &Owner| match owner {
                            Owner::Known(types) => types.contains(named),
                            Owner::Unknown(unknown) => unknown == last,
                        })
                    });
                    if methods.is_empty() {
                        return None;
                    }
                    found.extend(methods);
                }
                Some(found)
            }
            Owner::Unknown(last) => Some(self.matching(|index, function| {
                of(index, function, &|owner: &Owner| match owner {
                    Owner::Known(types) => types.iter().any(|named| named.last() == Some(last)),
                    Owner::Unknown(unknown) => unknown == last,
                })
            })),
        }
    }

    /// The function named `name` of `module` that is no method.
    fn function(&self, module: &[String], name: &str) -> Vec<usize> {
        self.matching(|_, function| {
            function.owner.is_none() && function.module == module && function.name == name
        })
    }

    fn matching(&self, holds: impl Fn(usize, &Function) -> bool) -> Vec<usize> {
        self.functions
            .iter()
            .enumerate()
            .filter(|(index, function)| holds(*index, function))
            .map(|(index, _)| index)
            .collect()
    }
}

/// Adds to `uses` what `tree`, a `use` after the names of `prefix`, brings
/// in, as a private `use` that every build compiles.
fn brought_in(tree: &syn::UseTree, prefix: &mut Vec<String>, uses: &mut Vec<Use>) {
    match tree {
        syn::UseTree::Path(path) => {
            prefix.push(path.ident.to_string());
            brought_in(&path.tree, prefix, uses);
            prefix.pop();
        }
        syn::UseTree::Name(name) => uses.push(used(prefix, &name.ident, &name.ident)),
        syn::UseTree::Rename(rename) => uses.push(used(prefix, &rename.ident, &rename.rename)),
        syn::UseTree::Glob(_) => uses.push(Use {
            name: "*".to_owned(),
            path: prefix.clone(),
            always: true,
            shared: false,
        }),
        syn::UseTree::Group(group) => {
            for tree in &group.items {
                brought_in(tree, prefix, uses);
            }
        }
    }
}

/// What `use prefix::item as name;` brings in, where `self` stands for the
/// module that `prefix` names.
fn used(prefix: &[String], item: &syn::Ident, name: &syn::Ident) -> Use {
    let mut path = prefix.to_vec();
    if item != "self" {
        path.push(item.to_string());
    }
    let name = if name == "self" {
        prefix.last().cloned().unwrap_or_default()
    } else {
        name.to_string()
    };
    Use {
        name,
        path,
        always: true,
        shared: false,
    }
}

/// What comes before a function's body, and what the item around it gives
/// it.
struct Head<'a> {
    attrs: &'a [syn::Attribute],
    vis: &'a syn::Visibility,
    sig: &'a syn::Signature,
    /// The generics of the `impl` or the trait that it is in.
    around: Option<&'a syn::Generics>,
    /// Whether every build without `test` that compiles its module compiles
    /// it.
    always: bool,
}

impl Head<'_> {
    /// The line it starts on: that of its first attribute, a doc comment
    /// included, or of its first word.
    fn first_line(&self) -> usize {
        let first = self
            .attrs
            .first()
            .map(|attr| attr.pound_token.span)
            .or(match self.vis {
                syn::Visibility::Public(token) => Some(token.span),
                syn::Visibility::Restricted(restricted) => Some(restricted.pub_token.span),
                syn::Visibility::Inherited => None,
            })
            .or(self.sig.constness.as_ref().map(|token| token.span))
            .or(self.sig.asyncness.as_ref().map(|token| token.span))
            .or(self.sig.unsafety.as_ref().map(|token| token.span))
            .or(self.sig.abi.as_ref().map(|abi| abi.extern_token.span))
            .unwrap_or(self.sig.fn_token.span);
        line(first)
    }
}

/// Whether a line of its own, above a function's `fn` on line `fn_line`,
/// names its exception: `// authorization: <reason>`, among its attributes
/// and doc comment, from line `first`, or in the comments just above them.
/// Only a line in `comments`, one that starts with a comment, counts: not
/// text in a string, such as a `#[doc]`'s, nor in a block comment.
fn excepted(comments: &BTreeSet<usize>, lines: &[&str], first: usize, fn_line: usize) -> bool {
    // Lines are counted from 1; `lines` from 0.
    let mut top = first;
    while top > 1 && comments.contains(&(top - 1)) {
        top -= 1;
    }
    (top..fn_line).any(|number| {
        comments.contains(&number)
            && lines.get(number - 1).is_some_and(|text| {
                text.trim_start()
                    .strip_prefix(EXCEPTION)
                    .is_some_and(|reason| !reason.trim().is_empty())
            })
    })
}

/// The lines of `text`, a Rust file, counted from 1, that start with a line
/// comment, after blanks: one that rustc reads as a comment, not `//` in a
/// string, a character or a block comment.
fn comment_lines(text: &str) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    let mut chars = text.chars().peekable();
    let mut line = 1;
    // Whether only blanks came before, on this line.
    let mut blank = true;
    while let Some(c) = chars.next() {
        match c {
            '\n' => {
                line += 1;
                blank = true;
            }
            c if c.is_whitespace() => {}
            '/' if chars.peek() == Some(&'/') => {
                if blank {
                    found.insert(line);
                }
                while chars.next_if(|next| *next != '\n').is_some() {}
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut depth = 1;
                while depth > 0 {
                    match chars.next() {
                        Some('\n') => line += 1,
                        Some('/') if chars.next_if_eq(&'*').is_some() => depth += 1,
                        Some('*') if chars.next_if_eq(&'/').is_some() => depth -= 1,
                        Some(_) => {}
                        None => break,
                    }
                }
                blank = false;
            }
            '"' => {
                line += quoted(&mut chars);
                blank = false;
            }
            '\'' => {
                // A character, `'x'` or `'\n'`, or a lifetime, `'a`.
                let mut ahead = chars.clone();
                match (ahead.next(), ahead.next()) {
                    (Some('\\'), _) => {
                        chars.next();
                        chars.next();
                        while chars.next_if(|next| *next != '\'').is_some() {}
                        chars.next();
                    }
                    (Some(_), Some('\'')) => {
                        chars.next();
                        chars.next();
                    }
                    _ => {}
                }
                blank = false;
            }
            c if c.is_alphanumeric() || c == '_' => {
                let mut word = String::from(c);
                while let Some(next) = chars.next_if(|next| next.is_alphanumeric() || *next == '_')
                {
                    word.push(next);
                }
                if ["r", "br", "cr"].contains(&word.as_str())
                    && matches!(chars.peek(), Some('#' | '"'))
                {
                    // A raw string, `r#"…"#`, unless it is a raw name,
                    // `r#match`.
                    let mut hashes = 0;
                    while chars.next_if_eq(&'#').is_some() {
                        hashes += 1;
                    }
                    if chars.next_if_eq(&'"').is_some() {
                        line += raw(&mut chars, hashes);
                    }
                } else if ["b", "c"].contains(&word.as_str()) && chars.peek() == Some(&'"') {
                    chars.next();
                    line += quoted(&mut chars);
                }
                blank = false;
            }
            _ => blank = false,
        }
    }
    found
}

/// Reads a string after its opening `"`, to its closing one. Returns the
/// number of lines it ends below where it starts.
fn quoted(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> usize {
    let mut lines = 0;
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => {
                if chars.next() == Some('\n') {
                    lines += 1;
                }
            }
            '\n' => lines += 1,
            _ => {}
        }
    }
    lines
}

/// Reads a raw string after its opening `"`, to the `"` that `hashes` `#`s
/// follow. Returns the number of lines it ends below where it starts.
fn raw(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, hashes: usize) -> usize {
    let mut lines = 0;
    while let Some(c) = chars.next() {
        match c {
            '\n' => lines += 1,
            '"' => {
                let mut closing = 0;
                while closing < hashes && chars.next_if_eq(&'#').is_some() {
                    closing += 1;
                }
                if closing == hashes {
                    break;
                }
            }
            _ => {}
        }
    }
    lines
}

/// The line that `span` starts on, counted from 1.
fn line(span: proc_macro2::Span) -> usize {
    span.start().line
}

/// The type that `ty` names, without the references and the pointers around
/// it: `GetOrder` for `GetOrder`, `&GetOrder` or `Arc<GetOrder>`. `None` for
/// a trait object, a tuple and the like.
fn type_name(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Reference(reference) => type_name(&reference.elem),
        syn::Type::Paren(inner) => type_name(&inner.elem),
        syn::Type::Group(inner) => type_name(&inner.elem),
        syn::Type::Path(path) => {
            let last = path.path.segments.last()?;
            if ["Arc", "Box", "Rc"].contains(&last.ident.to_string().as_str())
                && let syn::PathArguments::AngleBracketed(arguments) = &last.arguments
                && let Some(syn::GenericArgument::Type(inner)) = arguments.args.first()
            {
                return type_name(inner);
            }
            Some(last.ident.to_string())
        }
        _ => None,
    }
}

/// The path that `ty` names, as [`type_name`] reads it, with all its names:
/// `["GetOrder"]` for `Arc<GetOrder>`, `["crate", "orders", "GetOrder"]` for
/// `crate::orders::GetOrder`, and `["::", "other", "Type"]` for
/// `::other::Type`. `None` for `<T as Trait>::Type`, too.
fn type_path(ty: &syn::Type) -> Option<Vec<String>> {
    match ty {
        syn::Type::Reference(reference) => type_path(&reference.elem),
        syn::Type::Paren(inner) => type_path(&inner.elem),
        syn::Type::Group(inner) => type_path(&inner.elem),
        syn::Type::Path(path) if path.qself.is_none() => {
            let last = path.path.segments.last()?;
            if ["Arc", "Box", "Rc"].contains(&last.ident.to_string().as_str())
                && let syn::PathArguments::AngleBracketed(arguments) = &last.arguments
                && let Some(syn::GenericArgument::Type(inner)) = arguments.args.first()
            {
                return type_path(inner);
            }
            Some(
                path.path
                    .leading_colon
                    .iter()
                    .map(|_| "::".to_owned())
                    .chain(
                        path.path
                            .segments
                            .iter()
                            .map(|segment| segment.ident.to_string()),
                    )
                    .collect(),
            )
        }
        _ => None,
    }
}

/// What a function's body calls, as its syntax shows it, in every build
/// without `test`.
#[derive(Debug, Default)]
struct Calls {
    /// Whether it asks the `Authorizer`.
    asks: bool,
    calls: Vec<Call>,
    /// The names that bindings and the items of blocks take where the
    /// walk is, innermost last.
    scopes: Vec<Scope>,
}

/// The names that a scope of a body takes, which a path there does not
/// lead past to the module's.
#[derive(Debug, Default)]
struct Scope {
    /// Those that `name(…)` may call: bindings, and the functions,
    /// constants, statics and `use`s of a block.
    values: BTreeSet<String>,
    /// Those that a path may start with: the types, traits, modules and
    /// `use`s of a block, and the generics in scope.
    types: BTreeSet<String>,
    /// Whether a glob `use` of a block may bring in any name.
    glob: bool,
}

impl Calls {
    /// Starts the walk of the body of the function whose head is `head`,
    /// where its parameters and its generics are bound.
    fn enter(&mut self, head: &Head<'_>) {
        let mut scope = Scope::default();
        for generics in head.around.into_iter().chain([&head.sig.generics]) {
            for parameter in generics.type_params() {
                scope.types.insert(parameter.ident.to_string());
            }
        }
        for input in &head.sig.inputs {
            if let syn::FnArg::Typed(typed) = input {
                bindings(&typed.pat, &mut scope.values);
            }
        }
        self.scopes.push(scope);
    }

    /// The innermost scope.
    fn scope(&mut self) -> &mut Scope {
        if self.scopes.is_empty() {
            self.scopes.push(Scope::default());
        }
        self.scopes
            .last_mut()
            .expect("a scope was pushed above, if there was none")
    }

    /// Whether a scope of the walk takes `name` as a value, or may.
    fn value_taken(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .any(|scope| scope.glob || scope.values.contains(name))
    }

    /// Whether a scope of the walk takes `name` as a path's start, or may.
    fn type_taken(&self, name: &str) -> bool {
        !["crate", "self", "super", "Self"].contains(&name)
            && self
                .scopes
                .iter()
                .any(|scope| scope.glob || scope.types.contains(name))
    }

    /// Walks `pattern`, then binds its names in the innermost scope.
    fn bind(&mut self, pattern: &syn::Pat) {
        let mut names = BTreeSet::new();
        bindings(pattern, &mut names);
        self.scope().values.extend(names);
    }
}

/// Adds to `names` those that `pattern` binds, and those it may: a name
/// alone, such as `None`, may be a constant's instead.
fn bindings(pattern: &syn::Pat, names: &mut BTreeSet<String>) {
    struct Names<'a>(&'a mut BTreeSet<String>);
    impl<'ast> Visit<'ast> for Names<'_> {
        fn visit_pat_ident(&mut self, ident: &'ast syn::PatIdent) {
            self.0.insert(ident.ident.to_string());
            syn::visit::visit_pat_ident(self, ident);
        }
    }
    Names(names).visit_pat(pattern);
}

/// Adds to `scope` the names that `item`, declared in a block, takes there.
fn declares(item: &syn::Item, scope: &mut Scope) {
    let (values, types): (Vec<&syn::Ident>, Vec<&syn::Ident>) = match item {
        syn::Item::Fn(function) => (vec![&function.sig.ident], vec![]),
        syn::Item::Const(constant) => (vec![&constant.ident], vec![]),
        syn::Item::Static(statik) => (vec![&statik.ident], vec![]),
        // A tuple or unit struct is a value too, which `name(…)` would call;
        // one with named fields is only a type.
        syn::Item::Struct(structure) => match structure.fields {
            syn::Fields::Named(_) => (vec![], vec![&structure.ident]),
            syn::Fields::Unnamed(_) | syn::Fields::Unit => {
                (vec![&structure.ident], vec![&structure.ident])
            }
        },
        syn::Item::Enum(enumeration) => (vec![], vec![&enumeration.ident]),
        syn::Item::Union(union) => (vec![], vec![&union.ident]),
        syn::Item::Trait(definition) => (vec![], vec![&definition.ident]),
        syn::Item::TraitAlias(alias) => (vec![], vec![&alias.ident]),
        syn::Item::Type(alias) => (vec![], vec![&alias.ident]),
        syn::Item::Mod(module) => (vec![], vec![&module.ident]),
        syn::Item::ForeignMod(foreign) => (
            foreign
                .items
                .iter()
                .filter_map(|item| match item {
                    syn::ForeignItem::Fn(function) => Some(&function.sig.ident),
                    syn::ForeignItem::Static(statik) => Some(&statik.ident),
                    _ => None,
                })
                .collect(),
            vec![],
        ),
        syn::Item::ExternCrate(krate) => {
            let name = krate.rename.as_ref().map_or(&krate.ident, |(_, name)| name);
            (vec![], vec![name])
        }
        syn::Item::Use(used) => {
            let mut uses = Vec::new();
            brought_in(&used.tree, &mut Vec::new(), &mut uses);
            for used in uses {
                if used.name == "*" {
                    scope.glob = true;
                } else {
                    scope.values.insert(used.name.clone());
                    scope.types.insert(used.name);
                }
            }
            (vec![], vec![])
        }
        _ => (vec![], vec![]),
    };
    scope
        .values
        .extend(values.into_iter().map(ToString::to_string));
    scope
        .types
        .extend(types.into_iter().map(ToString::to_string));
}

/// The attributes of `expr`, inner ones included; `None` for an
/// expression whose attributes the check does not know where to find.
fn attributes(expr: &syn::Expr) -> Option<&[syn::Attribute]> {
    use syn::Expr;
    let attrs = match expr {
        Expr::Array(e) => &e.attrs,
        Expr::Assign(e) => &e.attrs,
        Expr::Async(e) => &e.attrs,
        Expr::Await(e) => &e.attrs,
        Expr::Binary(e) => &e.attrs,
        Expr::Block(e) => &e.attrs,
        Expr::Break(e) => &e.attrs,
        Expr::Call(e) => &e.attrs,
        Expr::Cast(e) => &e.attrs,
        Expr::Closure(e) => &e.attrs,
        Expr::Const(e) => &e.attrs,
        Expr::Continue(e) => &e.attrs,
        Expr::Field(e) => &e.attrs,
        Expr::ForLoop(e) => &e.attrs,
        Expr::Group(e) => &e.attrs,
        Expr::If(e) => &e.attrs,
        Expr::Index(e) => &e.attrs,
        Expr::Infer(e) => &e.attrs,
        Expr::Let(e) => &e.attrs,
        Expr::Lit(e) => &e.attrs,
        Expr::Loop(e) => &e.attrs,
        Expr::Macro(e) => &e.attrs,
        Expr::Match(e) => &e.attrs,
        Expr::MethodCall(e) => &e.attrs,
        Expr::Paren(e) => &e.attrs,
        Expr::Path(e) => &e.attrs,
        Expr::Range(e) => &e.attrs,
        Expr::RawAddr(e) => &e.attrs,
        Expr::Reference(e) => &e.attrs,
        Expr::Repeat(e) => &e.attrs,
        Expr::Return(e) => &e.attrs,
        Expr::Struct(e) => &e.attrs,
        Expr::Try(e) => &e.attrs,
        Expr::TryBlock(e) => &e.attrs,
        Expr::Tuple(e) => &e.attrs,
        Expr::Unary(e) => &e.attrs,
        Expr::Unsafe(e) => &e.attrs,
        Expr::While(e) => &e.attrs,
        Expr::Yield(e) => &e.attrs,
        // Tokens that `syn` does not parse hold nothing it walks.
        Expr::Verbatim(_) => return Some(&[]),
        _ => return None,
    };
    Some(attrs)
}

impl<'ast> Visit<'ast> for Calls {
    fn visit_block(&mut self, block: &'ast syn::Block) {
        // The items of a block take their names in all of it, from its
        // start; a `let` takes its from the next statement.
        let mut scope = Scope::default();
        for stmt in &block.stmts {
            if let syn::Stmt::Item(item) = stmt
                && integrations::compiled(item_attributes(item), Build::OutsideTests)
            {
                declares(item, &mut scope);
            }
        }
        self.scopes.push(scope);
        for stmt in &block.stmts {
            self.visit_stmt(stmt);
        }
        self.scopes.pop();
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        match stmt {
            syn::Stmt::Local(local) => {
                if !integrations::always_compiled(&local.attrs) {
                    // Its calls count in no build, but where a build
                    // compiles it, its names are bound.
                    if integrations::compiled(&local.attrs, Build::OutsideTests) {
                        self.bind(&local.pat);
                    }
                    return;
                }
                if let Some(init) = &local.init {
                    self.visit_expr(&init.expr);
                    if let Some((_, otherwise)) = &init.diverge {
                        self.visit_expr(otherwise);
                    }
                }
                self.bind(&local.pat);
            }
            // An item's calls are its own, whether or not the body calls it.
            syn::Stmt::Item(_) => {}
            syn::Stmt::Expr(expr, _) => self.visit_expr(expr),
            syn::Stmt::Macro(mac) => {
                if integrations::always_compiled(&mac.attrs) {
                    self.visit_macro(&mac.mac);
                }
            }
        }
    }

    fn visit_item(&mut self, _: &'ast syn::Item) {}

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        // What some build without `test` leaves out asks in none.
        if attributes(expr).is_some_and(integrations::always_compiled) {
            syn::visit::visit_expr(self, expr);
        }
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        if !integrations::always_compiled(&arm.attrs) {
            return;
        }
        self.scopes.push(Scope::default());
        self.bind(&arm.pat);
        if let Some((_, guard)) = &arm.guard {
            self.visit_expr(guard);
        }
        self.visit_expr(&arm.body);
        self.scopes.pop();
    }

    fn visit_field_value(&mut self, field: &'ast syn::FieldValue) {
        if integrations::always_compiled(&field.attrs) {
            syn::visit::visit_field_value(self, field);
        }
    }

    fn visit_expr_closure(&mut self, closure: &'ast syn::ExprClosure) {
        self.scopes.push(Scope::default());
        for input in &closure.inputs {
            self.bind(input);
        }
        self.visit_expr(&closure.body);
        self.scopes.pop();
    }

    fn visit_expr_if(&mut self, branch: &'ast syn::ExprIf) {
        // What `if let` binds, as a chain of `let`s may, is bound in its
        // condition's rest and its block, not after `else`.
        self.scopes.push(Scope::default());
        self.visit_expr(&branch.cond);
        self.visit_block(&branch.then_branch);
        self.scopes.pop();
        if let Some((_, otherwise)) = &branch.else_branch {
            self.visit_expr(otherwise);
        }
    }

    fn visit_expr_while(&mut self, looped: &'ast syn::ExprWhile) {
        self.scopes.push(Scope::default());
        self.visit_expr(&looped.cond);
        self.visit_block(&looped.body);
        self.scopes.pop();
    }

    fn visit_expr_let(&mut self, binding: &'ast syn::ExprLet) {
        self.visit_expr(&binding.expr);
        self.bind(&binding.pat);
    }

    fn visit_expr_for_loop(&mut self, looped: &'ast syn::ExprForLoop) {
        self.visit_expr(&looped.expr);
        self.scopes.push(Scope::default());
        self.bind(&looped.pat);
        self.visit_block(&looped.body);
        self.scopes.pop();
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        let name = call.method.to_string();
        if ASKS.contains(&name.as_str()) {
            self.asks = true;
        } else if is_self(&call.receiver) {
            self.calls.push(Call::OnSelf(name));
        } else if let syn::Expr::Field(field) = &*call.receiver
            && is_self(&field.base)
            && let syn::Member::Named(member) = &field.member
        {
            self.calls.push(Call::OnField {
                field: member.to_string(),
                name,
            });
        }
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = &*call.func {
            let names: Vec<String> = path
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect();
            // A path whose first name a binding or an item of the body may
            // take leads there, not to the module's.
            if let Some((name, qualifier)) = names.split_last()
                && !match qualifier.first() {
                    None => self.value_taken(name),
                    Some(first) => path.qself.is_none() && self.type_taken(first),
                }
            {
                // `Authorizer::authorize(…)`, or `<T as Authorizer>::…`.
                if qualifier.last().map(String::as_str) == Some(AUTHORIZER)
                    && ASKS.contains(&name.as_str())
                {
                    self.asks = true;
                } else if path.qself.is_none() && path.path.leading_colon.is_none() {
                    // `<T>::f(…)` and `::other::f(…)` are not followed.
                    self.calls.push(Call::Path(names));
                }
            }
        }
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        // A macro's arguments are only tokens: read them as expressions
        // where they are some, as in `try_join!(a, b)`.
        let parsed = mac.parse_body_with(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        );
        if let Ok(arguments) = parsed {
            for argument in &arguments {
                self.visit_expr(argument);
            }
        }
        syn::visit::visit_macro(self, mac);
    }
}

/// The attributes of `item`, as `syn` gives each kind of item its own.
fn item_attributes(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Const(item) => &item.attrs,
        syn::Item::Enum(item) => &item.attrs,
        syn::Item::ExternCrate(item) => &item.attrs,
        syn::Item::Fn(item) => &item.attrs,
        syn::Item::ForeignMod(item) => &item.attrs,
        syn::Item::Impl(item) => &item.attrs,
        syn::Item::Macro(item) => &item.attrs,
        syn::Item::Mod(item) => &item.attrs,
        syn::Item::Static(item) => &item.attrs,
        syn::Item::Struct(item) => &item.attrs,
        syn::Item::Trait(item) => &item.attrs,
        syn::Item::TraitAlias(item) => &item.attrs,
        syn::Item::Type(item) => &item.attrs,
        syn::Item::Union(item) => &item.attrs,
        syn::Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

/// Whether `expr` is `self`.
fn is_self(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Path(path) if path.qself.is_none() && path.path.is_ident("self"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the fixtures' crate is.
    const SRC: &str = "modules/billing/application/src";

    /// The problems that the check finds in an application crate whose
    /// `lib.rs` declares a module of each of `files`, given by its name and
    /// its text.
    fn problems(files: &[(&str, &str)]) -> Vec<String> {
        let fixture = crate::Fixture::new();
        let mut lib = String::new();
        for (name, text) in files {
            lib.push_str(&format!("mod {name};\n"));
            fixture.write(&format!("{SRC}/{name}.rs"), text);
        }
        fixture.write(&format!("{SRC}/lib.rs"), &lib);
        check(&fixture.0).expect("the fixture can be read")
    }

    /// A use case, `GetInvoice`, whose `execute` does `BODY`, with a
    /// method `check` that does `CHECK`.
    const USE_CASE: &str = "\
use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer};

/// Fetches an invoice.
pub struct GetInvoice {
    authorizer: Arc<dyn Authorizer>,
    invoices: Arc<dyn InvoiceRepository>,
}

impl GetInvoice {
    /// The invoice.
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {
        BODY
    }

    async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError> {
        CHECK
    }
}
";

    const ASK: &str = "self.authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await";
    const LOAD: &str = "self.invoices.find(id).await.map(|_| ())";

    fn use_case(body: &str, check: &str) -> String {
        USE_CASE.replace("BODY", body).replace("CHECK", check)
    }

    /// The line of the first line of `text` that holds `needle`, counted
    /// from 1.
    fn line_of(text: &str, needle: &str) -> usize {
        text.lines()
            .position(|line| line.contains(needle))
            .expect("the text holds it")
            + 1
    }

    #[test]
    fn a_use_case_that_asks_its_authorizer_passes() {
        for asks in ASKS {
            let body = ASK.replace("authorize(", &format!("{asks}("));
            let text = use_case(&body, LOAD);
            assert_eq!(
                problems(&[("get_invoice", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }
        // As a function of the trait, and inside a macro's arguments.
        for body in [
            "Authorizer::authorize(&*self.authorizer, actor, &GET_INVOICE.on(invoice(id))).await",
            "futures::try_join!(self.authorizer.authorize(actor, &request), load(id))",
        ] {
            let text = use_case(body, LOAD);
            assert_eq!(
                problems(&[("get_invoice", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }
    }

    #[test]
    fn a_use_case_that_never_asks_is_refused_with_how_to_fix_it() {
        let text = use_case(LOAD, LOAD);
        let found = problems(&[("get_invoice", &text)]);
        assert_eq!(found.len(), 1, "{found:#?}");
        let line = line_of(&text, "pub async fn execute");
        assert!(
            found[0].starts_with(&format!(
                "{SRC}/get_invoice.rs:{line}: `GetInvoice::execute` takes the caller's `Actor` \
                 but never asks its `Authorizer`."
            )),
            "{}",
            found[0]
        );
        for advice in [
            "(AGENTS.md rule 13)",
            "`self.authorizer.authorize(actor, &ACTION.on(resource)).await?`",
            "`authorize_or_hide_unless_readable`",
            "ADR 0033",
            "`// authorization: <reason>`",
        ] {
            assert!(found[0].contains(advice), "{advice}: {}", found[0]);
        }

        // `decide` answers, but refuses nobody.
        let decides = use_case(
            "self.authorizer.decide(actor, &request).await.map(|_| ())",
            LOAD,
        );
        assert_eq!(problems(&[("get_invoice", &decides)]).len(), 1, "{decides}");
        // A trait's method is an entry point too.
        let flags = "\
impl FeatureFlags for Flags {
    async fn is_enabled(&self, actor: &Actor, feature: Feature) -> Result<bool, AppError> {
        self.store.find(feature).await.map(|found| found.is_some())
    }
}
";
        let found = problems(&[("flags", flags)]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].starts_with(&format!("{SRC}/flags.rs:2: `Flags::is_enabled` takes")),
            "{}",
            found[0]
        );
    }

    #[test]
    fn a_use_case_may_ask_through_its_own_methods() {
        for body in [
            "self.check(actor, id).await",
            "Self::check(self, actor, id).await",
        ] {
            let text = use_case(body, ASK);
            assert_eq!(
                problems(&[("get_invoice", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }
        // Only if the method asks.
        let text = use_case("self.check(actor, id).await", LOAD);
        assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");
    }

    /// A function of `lookup.rs` that asks.
    const READABLE: &str = "\
pub(crate) async fn readable(authorizer: &dyn Authorizer, actor: &Actor, id: u64) -> Result<(), AppError> {
    authorizer.authorize_or_hide(actor, &GET_INVOICE.on(invoice(id)), NotFound.into()).await
}
";

    /// `GetInvoice` in a file that starts with `imports`, whose `execute`
    /// calls `function` with the authorizer.
    fn calling(imports: &str, function: &str) -> String {
        let body = format!("{function}(self.authorizer.as_ref(), actor, id).await");
        format!("{imports}\n{}", use_case(&body, LOAD))
    }

    #[test]
    fn a_use_case_may_ask_through_a_function_of_its_crate_or_another_use_case() {
        for (imports, function) in [
            ("use crate::lookup::readable;", "readable"),
            ("use crate::{lookup::readable as visible};", "visible"),
            ("use crate::lookup::*;", "readable"),
            ("use crate::lookup;", "lookup::readable"),
            ("", "crate::lookup::readable"),
            ("", "super::lookup::readable"),
        ] {
            let text = calling(imports, function);
            let found = problems(&[("get_invoice", &text), ("lookup", READABLE)]);
            assert_eq!(found, Vec::<String>::new(), "{text}");
        }

        let reorder = |field: &str| {
            format!(
                "\
use crate::get_invoice::GetInvoice;

pub struct Reorder {{
    get_invoice: {field},
}}

impl Reorder {{
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        self.get_invoice.execute(actor, id).await
    }}
}}
"
            )
        };
        let asks = use_case(ASK, LOAD);
        for field in ["GetInvoice", "Arc<GetInvoice>"] {
            let found = problems(&[("get_invoice", &asks), ("reorder", &reorder(field))]);
            assert_eq!(found, Vec::<String>::new(), "{field}");
        }

        // Only if what it calls asks: a use case that does not, or a port
        // whose method has the same name.
        let never = use_case(LOAD, LOAD);
        let found = problems(&[("get_invoice", &never), ("reorder", &reorder("GetInvoice"))]);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found[1].contains("`Reorder::execute` takes"),
            "{}",
            found[1]
        );
        let found = problems(&[
            ("get_invoice", &asks),
            ("reorder", &reorder("Arc<dyn InvoicePort>")),
        ]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].contains("`Reorder::execute` takes"),
            "{}",
            found[0]
        );
    }

    #[test]
    fn a_function_is_followed_to_its_own_module_and_not_to_another_of_the_same_name() {
        // Its own module's `readable`, which does not ask, not lookup.rs's.
        let own = format!(
            "{}\nasync fn readable(authorizer: &dyn Authorizer, actor: &Actor, id: u64) -> \
             Result<(), AppError> {{\n    Ok(())\n}}\n",
            calling("", "readable")
        );
        let found = problems(&[("get_invoice", &own), ("lookup", READABLE)]);
        assert_eq!(found.len(), 1, "{own}");
        // Another crate's, named or brought in, one that nothing brings in,
        // and a function named as the authorizer's that is no trait's.
        for (imports, function) in [
            ("", "invoices_domain::readable"),
            ("use invoices_domain::readable;", "readable"),
            ("use invoices_domain as lookup;", "lookup::readable"),
            ("", "readable"),
            ("", "policy::authorize"),
        ] {
            let text = calling(imports, function);
            let found = problems(&[("get_invoice", &text), ("lookup", READABLE)]);
            assert_eq!(found.len(), 1, "{text}");
        }
    }

    #[test]
    fn a_default_method_of_a_public_trait_is_checked() {
        let queries = |visibility: &str, body: &str| {
            format!(
                "\
{visibility}trait Queries {{
    fn authorizer(&self) -> &dyn Authorizer;

    async fn get(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {body}
    }}
}}
"
            )
        };
        let found = problems(&[("queries", &queries("pub ", LOAD))]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].starts_with(&format!("{SRC}/queries.rs:4: `Queries::get` takes")),
            "{}",
            found[0]
        );
        let asks = "self.authorizer().authorize(actor, &GET_INVOICE.on(invoice(id))).await";
        assert_eq!(
            problems(&[("queries", &queries("pub ", asks))]),
            Vec::<String>::new()
        );
        // Other crates cannot call a private trait's methods.
        assert_eq!(
            problems(&[("queries", &queries("", LOAD))]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_method_is_followed_to_its_own_type_and_not_to_another_of_the_same_name() {
        let other = "\
pub struct Audit {
    authorizer: Arc<dyn Authorizer>,
}

impl Audit {
    async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError> {
        self.authorizer.authorize(actor, &READ.on(invoice(id))).await
    }
}
";
        let text = use_case("self.check(actor, id).await", LOAD);
        let found = problems(&[("audit", other), ("get_invoice", &text)]);
        assert_eq!(found.len(), 1, "{found:#?}");
        // Two methods that call each other, and nothing else, end.
        let text = use_case(
            "self.check(actor, id).await",
            "self.execute(actor, id).await",
        );
        assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");
    }

    /// `UseCase`, whose `execute` does `call`.
    fn invoices(call: &str) -> String {
        format!(
            "\
use kernel::{{Actor, AppError, Authorizer}};

pub struct UseCase {{
    authorizer: Arc<dyn Authorizer>,
}}

impl UseCase {{
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {call}
    }}
}}
"
        )
    }

    /// An `impl` of `owner` whose `check` does `body`.
    fn checking(owner: &str, body: &str) -> String {
        format!(
            "\
impl {owner} {{
    async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {body}
    }}
}}
"
        )
    }

    #[test]
    fn a_type_is_known_by_its_module_as_well_as_its_name() {
        // CodeRabbit's review of 2d9cb06: `metrics::UseCase::check` is no
        // version of `invoices::UseCase::check`, whether or not it asks.
        let never = "Ok(())";
        let metrics = |body: &str| format!("pub struct UseCase;\n\n{}", checking("UseCase", body));
        for call in [
            "self.check(actor, id).await",
            "Self::check(self, actor, id).await",
            "UseCase::check(self, actor, id).await",
        ] {
            for (own, other, refused) in
                [(ASK, never, false), (never, ASK, true), (ASK, ASK, false)]
            {
                let text = format!("{}\n{}", invoices(call), checking("UseCase", own));
                let found = problems(&[("invoices", &text), ("metrics", &metrics(other))]);
                assert_eq!(found.len(), usize::from(refused), "{text}{found:#?}");
            }
        }
        // An `impl` in another module than its type's, which names it by a
        // path or brings it in.
        for (imports, owner) in [
            ("", "crate::invoices::UseCase"),
            ("", "super::invoices::UseCase"),
            ("use crate::invoices::UseCase;\n", "UseCase"),
            ("use crate::invoices::UseCase as Invoices;\n", "Invoices"),
            ("use crate::invoices::*;\n", "UseCase"),
        ] {
            for (own, other, refused) in [(ASK, never, false), (never, ASK, true)] {
                let checks = format!("{imports}{}", checking(owner, own));
                let found = problems(&[
                    ("checks", &checks),
                    ("invoices", &invoices("self.check(actor, id).await")),
                    ("metrics", &metrics(other)),
                ]);
                assert_eq!(found.len(), usize::from(refused), "{checks}{found:#?}");
            }
        }

        // A field's type, named by a path or brought in, and the fields of
        // two structs of one name.
        let reorder = |field: &str| {
            format!(
                "\
pub struct Reorder {{
    use_case: {field},
}}

impl Reorder {{
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        self.use_case.execute(actor, id).await
    }}
}}
"
            )
        };
        let asks = format!(
            "{}\n{}",
            invoices("self.check(actor, id).await"),
            checking("UseCase", ASK)
        );
        let other = "pub struct UseCase;\n\nimpl UseCase {\n    pub async fn execute(&self) -> bool \
                     {\n        true\n    }\n}\n\npub struct Reorder {\n    use_case: UseCase,\n}\n";
        for (imports, field, refused) in [
            ("", "crate::invoices::UseCase", false),
            ("use crate::invoices::UseCase;\n", "Arc<UseCase>", false),
            (
                "use crate::invoices::{self, UseCase};\n",
                "invoices::UseCase",
                false,
            ),
            ("", "crate::metrics::UseCase", true),
            ("use crate::metrics::UseCase;\n", "UseCase", true),
        ] {
            let text = format!("{imports}{}", reorder(field));
            let found = problems(&[("invoices", &asks), ("metrics", other), ("reorder", &text)]);
            assert_eq!(found.len(), usize::from(refused), "{text}{found:#?}");
        }

        // A type that a glob of another crate may bring in is not the
        // crate's of that name.
        let checker = "pub struct Checker;\n\nimpl Checker {\n    pub(crate) async fn check(authorizer: \
                       &dyn Authorizer, actor: &Actor, id: u64) -> Result<(), AppError> {\n        \
                       authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await\n    }\n}\n";
        for (imports, refused) in [
            ("use crate::checker::Checker;\n", false),
            ("use crate::checker::*;\n", false),
            ("use invoices_domain::*;\n", true),
        ] {
            let text = format!(
                "{imports}{}",
                invoices("Checker::check(self.authorizer.as_ref(), actor, id).await")
            );
            let found = problems(&[("checker", checker), ("invoices", &text)]);
            assert_eq!(found.len(), usize::from(refused), "{text}{found:#?}");
        }
    }

    /// The problems that the check finds in an application crate made of
    /// `files`, each given by its path from `src` and its text.
    fn crate_of(files: &[(&str, &str)]) -> Vec<String> {
        let fixture = crate::Fixture::new();
        for (path, text) in files {
            fixture.write(&format!("{SRC}/{path}"), text);
        }
        check(&fixture.0).expect("the fixture can be read")
    }

    #[test]
    fn a_call_through_a_module_that_some_builds_leave_out_or_vary_does_not_ask() {
        // CodeRabbit's review of 2d9cb06: a module that a `cfg` chooses
        // between two files, of which only one has `readable`, where a glob
        // of another crate may bring in its own.
        let variants = |other: &str, imports: &str| {
            crate_of(&[
                (
                    "lib.rs",
                    "mod get_invoice;\n#[cfg(unix)]\n#[path = \"lookup_unix.rs\"]\nmod lookup;\n\
                     #[cfg(not(unix))]\n#[path = \"lookup_other.rs\"]\nmod lookup;\n",
                ),
                ("lookup_unix.rs", READABLE),
                ("lookup_other.rs", other),
                ("get_invoice.rs", &calling(imports, "readable")),
            ])
        };
        let globs = "use crate::lookup::*;\nuse invoices_domain::*;";
        let found = variants("pub(crate) fn unrelated() {}\n", globs);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].contains("`GetInvoice::execute` takes")
                && found[0].contains("call the function by its path from `crate`"),
            "{}",
            found[0]
        );
        // Where each variant asks, and nothing else may bring it in.
        assert_eq!(
            variants(READABLE, "use crate::lookup::*;"),
            Vec::<String>::new()
        );

        // The caller's own module, chosen between two files.
        let found = crate_of(&[
            (
                "lib.rs",
                "#[cfg(unix)]\n#[path = \"get_invoice_unix.rs\"]\nmod get_invoice;\n\
                 #[cfg(not(unix))]\n#[path = \"get_invoice_other.rs\"]\nmod get_invoice;\n",
            ),
            ("get_invoice_unix.rs", READABLE),
            (
                "get_invoice_other.rs",
                &calling("use invoices_domain::*;", "readable"),
            ),
        ]);
        assert_eq!(found.len(), 1, "{found:#?}");

        // A module that only some builds declare, where another crate of
        // its name may be, and one that a path goes through.
        for (declared, refused) in [
            ("#[cfg(unix)]\nmod lookup;\n", true),
            ("mod lookup;\n", false),
        ] {
            let found = crate_of(&[
                ("lib.rs", "mod get_invoice;\n"),
                (
                    "get_invoice.rs",
                    &format!("{declared}{}", calling("", "lookup::readable")),
                ),
                ("get_invoice/lookup.rs", READABLE),
            ]);
            assert_eq!(found.len(), usize::from(refused), "{declared}{found:#?}");
        }
        for (outer, refused) in [
            (
                "#[cfg(unix)]\npub(crate) mod lookup;\n#[cfg(not(unix))]\npub(crate) use \
                 invoices_domain as lookup;\n",
                true,
            ),
            ("pub(crate) mod lookup;\n", false),
        ] {
            let found = crate_of(&[
                ("lib.rs", "mod get_invoice;\nmod outer;\n"),
                ("outer.rs", outer),
                ("outer/lookup.rs", READABLE),
                (
                    "get_invoice.rs",
                    &calling("", "crate::outer::lookup::readable"),
                ),
            ]);
            assert_eq!(found.len(), usize::from(refused), "{outer}{found:#?}");
        }
    }

    #[test]
    fn a_call_to_a_function_that_its_module_may_re_export_does_not_ask() {
        // CodeRabbit's review of 2d9cb06: `lookup::readable(…)`, where
        // lookup.rs defines `readable` under one `cfg` and brings in
        // another crate's under the other, by its name or by a glob.
        let asks = "authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await";
        let own = format!(
            "#[cfg(unix)]\npub(crate) async fn readable(authorizer: &dyn Authorizer, actor: \
             &Actor, id: u64) -> Result<(), AppError> {{\n    {asks}\n}}\n"
        );
        for (lookup, refused) in [
            (
                format!("{own}#[cfg(not(unix))]\npub use invoices_domain::readable;\n"),
                true,
            ),
            (format!("{own}pub use invoices_domain::*;\n"), true),
            (
                format!("{own}#[cfg(not(unix))]\npub(crate) use crate::other::readable;\n"),
                true,
            ),
            (
                format!(
                    "{own}#[cfg(not(unix))]\npub(crate) use crate::other::checked as readable;\n"
                ),
                false,
            ),
            (format!("{READABLE}pub use invoices_domain::*;\n"), false),
        ] {
            let other = format!(
                "pub(crate) async fn readable(_: &dyn Authorizer, _: &Actor, _: u64) -> \
                 Result<(), AppError> {{\n    Ok(())\n}}\n\n{}",
                READABLE.replace("fn readable", "fn checked")
            );
            for (imports, function) in [
                ("use crate::lookup;", "lookup::readable"),
                ("", "crate::lookup::readable"),
                ("", "super::lookup::readable"),
                ("use crate::lookup::readable;", "readable"),
            ] {
                let text = calling(imports, function);
                let found = problems(&[
                    ("get_invoice", &text),
                    ("lookup", &lookup),
                    ("other", &other),
                ]);
                assert_eq!(
                    found.len(),
                    usize::from(refused),
                    "{lookup}{text}{found:#?}"
                );
            }
        }

        // A glob of the module around brings in its private `use`s too.
        for (used, refused) in [
            ("#[cfg(not(unix))]\nuse invoices_domain::readable;\n", true),
            ("", false),
        ] {
            let found = crate_of(&[
                ("lib.rs", "mod lookup;\n"),
                ("lookup.rs", &format!("{own}{used}mod get_invoice;\n")),
                (
                    "lookup/get_invoice.rs",
                    &calling("use super::*;", "readable"),
                ),
            ]);
            assert_eq!(found.len(), usize::from(refused), "{used}{found:#?}");
        }
    }

    #[test]
    fn an_exception_says_which_in_a_comment_above_the_function() {
        let exception = "// authorization: identity's flow that proves who the caller is \
                         (ADR 0033)";
        let execute = "    pub async fn execute";
        let docs = "    /// The invoice.\n";
        for placed in [
            // Right above the function.
            format!("    {exception}\n{execute}"),
            // Above its doc comment, or among its attributes.
            format!("    {exception}\n{docs}{execute}"),
            format!("{docs}    {exception}\n    #[allow(clippy::too_many_arguments)]\n{execute}"),
        ] {
            let text = use_case(LOAD, LOAD).replace(&format!("{docs}{execute}"), &placed);
            assert_eq!(
                problems(&[("get_invoice", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }

        for misplaced in [
            // Without a reason.
            format!("{docs}    // authorization:\n{execute}"),
            // In a doc comment, apart from the function, or in its body.
            format!("    /{exception}\n{execute}"),
            format!("    {exception}\n\n{docs}{execute}"),
        ] {
            let text = use_case(LOAD, LOAD).replace(&format!("{docs}{execute}"), &misplaced);
            assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");
        }
        let in_the_body = use_case(&format!("{exception}\n        {LOAD}"), LOAD);
        assert_eq!(
            problems(&[("get_invoice", &in_the_body)]).len(),
            1,
            "{in_the_body}"
        );
    }

    #[test]
    fn a_function_without_the_callers_actor_is_not_checked() {
        let functions = "\
pub async fn execute(&self, token: &str) -> Result<(), AppError> {
    self.tokens.find(token).await.map(|_| ())
}

async fn private(actor: &Actor) -> Result<(), AppError> {
    Ok(())
}

pub fn not_async(actor: &Actor) -> bool {
    actor.is_anonymous()
}
";
        assert_eq!(problems(&[("sign_out", functions)]), Vec::<String>::new());
    }

    #[test]
    fn tests_are_not_checked() {
        let fixture = crate::Fixture::new();
        let never = use_case(LOAD, LOAD);
        fixture.write(
            &format!("{SRC}/lib.rs"),
            &format!(
                "#[cfg(test)]\nmod testing;\n\nmod fakes;\n\n#[cfg(all(test, feature = \"x\"))]\n\
                 mod tests {{\n{never}\n}}\n"
            ),
        );
        fixture.write(&format!("{SRC}/testing.rs"), &never);
        // A file that its own `cfg` gives to tests.
        fixture.write(
            &format!("{SRC}/fakes.rs"),
            &format!("#![cfg(test)]\n\n{never}"),
        );
        assert_eq!(check(&fixture.0), Ok(Vec::new()));
    }

    #[test]
    fn what_a_build_without_tests_can_compile_is_checked() {
        let fixture = crate::Fixture::new();
        let never = use_case(LOAD, LOAD);
        fixture.write(
            &format!("{SRC}/lib.rs"),
            &format!(
                "#[cfg(feature = \"billing\")]\nmod billing;\n\n#[cfg(not(test))]\nmod live;\n\n\
                 #[cfg(any(test, unix))]\nmod unix {{\n{never}\n}}\n"
            ),
        );
        fixture.write(&format!("{SRC}/billing.rs"), &never);
        fixture.write(&format!("{SRC}/live.rs"), &never);
        let found = check(&fixture.0).expect("the fixture can be read");
        assert_eq!(found.len(), 3, "{found:#?}");
        for file in ["billing.rs", "lib.rs", "live.rs"] {
            assert!(
                found
                    .iter()
                    .any(|problem| problem.starts_with(&format!("{SRC}/{file}:"))),
                "{file}: {found:#?}"
            );
        }
    }

    /// The problems of `GetInvoice` whose `execute` does `body`, with
    /// lookup.rs's asking `readable` brought in by `imports`.
    fn with_lookup(imports: &str, body: &str) -> Vec<String> {
        let text = format!("{imports}\n{}", use_case(body, LOAD));
        problems(&[("get_invoice", &text), ("lookup", READABLE)])
    }

    #[test]
    fn an_ask_that_some_build_without_tests_leaves_out_does_not_count() {
        // The issue's first case and reproduction: a `#[cfg(test)]` block.
        for body in [
            format!("#[cfg(test)]\n        {{\n            {ASK}?;\n        }}\n        {LOAD}"),
            format!("#[cfg(test)]\n        {ASK}?;\n        {LOAD}"),
            format!(
                "{{\n            #![cfg(test)]\n            {ASK}?;\n        }}\n        {LOAD}"
            ),
            // On a feature or the target, which some builds leave out.
            format!("#[cfg(feature = \"checked\")]\n        {ASK}?;\n        {LOAD}"),
            format!("#[cfg(unix)]\n        let _allowed = {ASK}?;\n        {LOAD}"),
            format!("#[cfg_attr(unix, cfg(test))]\n        {ASK}?;\n        {LOAD}"),
            format!("#[cfg(any(test, windows))]\n        {ASK}?;\n        {LOAD}"),
            format!("futures::try_join!(#[cfg(unix)] {ASK}, {LOAD})?;\n        Ok(())"),
            format!(
                "match id {{\n            #[cfg(test)]\n            0 => {ASK},\n            _ => \
                 {LOAD},\n        }}"
            ),
            format!("let _ = Check {{ #[cfg(unix)] allowed: {ASK}?, }};\n        {LOAD}"),
        ] {
            let text = use_case(&body, LOAD);
            let found = problems(&[("get_invoice", &text)]);
            assert_eq!(found.len(), 1, "{text}");
            assert!(
                found[0].contains("`GetInvoice::execute` takes")
                    && found[0].contains("one under a `cfg` or `cfg_attr`"),
                "{}",
                found[0]
            );
        }
        // What every build without `test` compiles counts.
        for body in [
            format!("#[cfg(not(test))]\n        {ASK}?;\n        {LOAD}"),
            format!("#[cfg(any(unix, not(test)))]\n        {ASK}?;\n        {LOAD}"),
            format!(
                "#[cfg_attr(feature = \"checked\", allow(unused))]\n        {ASK}?;\n        {LOAD}"
            ),
            format!("#[cfg(test)]\n        {LOAD}?;\n        {ASK}"),
        ] {
            let text = use_case(&body, LOAD);
            assert_eq!(
                problems(&[("get_invoice", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }
    }

    #[test]
    fn an_ask_in_an_item_declared_in_the_body_is_the_items() {
        // The issue's second case and reproduction: a nested function that
        // nothing calls, and one that the body calls.
        let nested = format!(
            "async fn never_called(authorizer: &dyn Authorizer, actor: &Actor, id: u64) \
             -> Result<(), AppError> {{\n            \
             authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await\n        }}\n        \
             {LOAD}"
        );
        let called = nested.replace(
            LOAD,
            "never_called(self.authorizer.as_ref(), actor, id).await",
        );
        let in_an_impl = format!(
            "struct Check;\n        impl Check {{\n            async fn run(&self, authorizer: \
             &dyn Authorizer, actor: &Actor) -> Result<(), AppError> {{\n                \
             authorizer.authorize(actor, &GET_INVOICE.on(invoice(0))).await\n            \
             }}\n        }}\n        {LOAD}"
        );
        for body in [&nested, &called, &in_an_impl] {
            let text = use_case(body, LOAD);
            assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");
        }
        // A nested function takes the name of the module's that asks.
        let shadowed = "async fn readable(_: &dyn Authorizer, _: &Actor, _: u64) -> \
                        Result<(), AppError> {\n            Ok(())\n        }\n        \
                        readable(self.authorizer.as_ref(), actor, id).await";
        assert_eq!(
            with_lookup("use crate::lookup::readable;", shadowed).len(),
            1,
            "{shadowed}"
        );
        // So does a `use` in the body, of another crate's.
        let used = "use invoices_domain::readable;\n        \
                    readable(self.authorizer.as_ref(), actor, id).await";
        assert_eq!(
            with_lookup("use crate::lookup::readable;", used).len(),
            1,
            "{used}"
        );
        let module = "use invoices_domain as lookup;\n        \
                      lookup::readable(self.authorizer.as_ref(), actor, id).await";
        assert_eq!(with_lookup("", module).len(), 1, "{module}");
        // A tuple or unit struct of that name is a value, which the call
        // would be; a struct with named fields is only a type.
        let call = "readable(self.authorizer.as_ref(), actor, id).await";
        for (structure, refused) in [
            ("struct readable(bool);", true),
            ("struct readable;", true),
            (
                "struct readable {\n            value: bool,\n        }",
                false,
            ),
        ] {
            let body = format!("{structure}\n        {call}");
            let found = with_lookup("use crate::lookup::readable;", &body);
            assert_eq!(found.len(), usize::from(refused), "{body}{found:#?}");
        }
    }

    #[test]
    fn a_name_that_a_local_binding_takes_is_not_the_modules_function() {
        // The issue's third case: a closure named as the function that asks.
        let call = "readable(self.authorizer.as_ref(), actor, id).await";
        for body in [
            format!(
                "let readable = |_: &dyn Authorizer, _: &Actor, _: u64| async {{ Ok(()) }};\n        {call}"
            ),
            format!("let readable = skip;\n        {call}"),
            format!(
                "if let Some(readable) = self.skip {{\n            return {call};\n        }}\n        {LOAD}"
            ),
            format!(
                "match self.skip {{\n            Some(readable) => {call},\n            None => \
                 {LOAD},\n        }}"
            ),
            format!(
                "for readable in self.skips.iter() {{\n            {call}?;\n        }}\n        {LOAD}"
            ),
            format!(
                "let check = |readable: Skip| async move {{ {call} }};\n        check(skip).await"
            ),
            // A binding that some build makes.
            format!("#[cfg(unix)]\n        let readable = skip;\n        {call}"),
        ] {
            let found = with_lookup("use crate::lookup::readable;", &body);
            assert_eq!(found.len(), 1, "{body}");
        }
        // A parameter of that name.
        let text = format!(
            "use crate::lookup::readable;\n{}",
            use_case(call, LOAD).replace(
                "id: u64) -> Result<(), AppError> {\n        self.authorizer",
                "id: u64, readable: Skip) -> Result<(), AppError> {\n        self.authorizer"
            )
        );
        let text = text.replacen(
            "pub async fn execute(&self, actor: &Actor, id: u64)",
            "pub async fn execute(&self, actor: &Actor, id: u64, readable: Skip)",
            1,
        );
        assert_eq!(
            problems(&[("get_invoice", &text), ("lookup", READABLE)]).len(),
            1,
            "{text}"
        );

        // A binding is in scope from the next statement to the end of its
        // block, and not in its own value.
        for body in [
            format!("let readable = {call}?;\n        Ok(readable)"),
            format!("{{\n            let readable = skip;\n        }}\n        {call}"),
            format!(
                "if let Some(readable) = self.skip {{\n            drop(readable);\n        }}\n        {call}"
            ),
            format!("let check = |readable: Skip| drop(readable);\n        {call}"),
            format!("#[cfg(test)]\n        let readable = skip;\n        {call}"),
        ] {
            assert_eq!(
                with_lookup("use crate::lookup::readable;", &body),
                Vec::<String>::new(),
                "{body}"
            );
        }
    }

    #[test]
    fn an_exception_named_in_a_string_or_a_block_comment_does_not_count() {
        // The issue's fourth case: the comment's text in a raw string.
        let execute = "    pub async fn execute";
        let docs = "    /// The invoice.\n";
        for placed in [
            format!("    #[doc = r#\"\n// authorization: example\n\"#]\n{execute}"),
            format!("    #[doc = \"\n    // authorization: example\n    \"]\n{execute}"),
            format!("    /*\n    // authorization: example\n    */\n{execute}"),
            format!("    /* /* nested */\n    // authorization: example\n    */\n{execute}"),
            format!("    #[doc = r##\"\"#\n    // authorization: example\n    \"##]\n{execute}"),
        ] {
            let text = use_case(LOAD, LOAD).replace(&format!("{docs}{execute}"), &placed);
            assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");
        }
        // A real comment after a string, a character and a lifetime still
        // counts.
        let after = "const QUOTE: char = '\"';\nconst LABEL: &str = \"a // b\";\n\n";
        let placed = format!(
            "    // authorization: identity's flow that proves who the caller is\n{docs}{execute}"
        );
        let text = format!(
            "{after}{}",
            use_case(LOAD, LOAD).replace(&format!("{docs}{execute}"), &placed)
        )
        .replace("&self, actor: &Actor", "&'a self, actor: &Actor");
        assert_eq!(
            problems(&[("get_invoice", &text)]),
            Vec::<String>::new(),
            "{text}"
        );
    }

    #[test]
    fn comments_are_found_outside_strings_characters_and_block_comments() {
        let text = "\
// one
let a = \"// not\";
    // two
let b = r#\"
// not, in a raw string
\"#; // three, not first on its line
let c = '\"'; let d: &'static str = \"\";
/* // not
// not, in a block comment */
//three
let e = b\"\\\"// not\";
let f = br##\"\"#
// not
\"##;
/// four
";
        assert_eq!(
            comment_lines(text),
            BTreeSet::from([1, 3, 10, 15]),
            "{text}"
        );
    }

    #[test]
    fn a_cfg_attr_that_may_not_apply_leaves_its_module_checked() {
        // The issue's fifth case: `#[cfg_attr(unix, cfg(test))]` is not
        // test code, since a build that is not Unix compiles it.
        let fixture = crate::Fixture::new();
        let never = use_case(LOAD, LOAD);
        fixture.write(
            &format!("{SRC}/lib.rs"),
            "#[cfg_attr(unix, cfg(test))]\nmod live;\n\n#[cfg_attr(not(test), cfg(test))]\nmod \
             never_built;\n",
        );
        fixture.write(&format!("{SRC}/live.rs"), &never);
        fixture.write(&format!("{SRC}/never_built.rs"), &never);
        let found = check(&fixture.0).expect("the fixture can be read");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].starts_with(&format!("{SRC}/live.rs:")),
            "{}",
            found[0]
        );
    }

    #[test]
    fn a_call_asks_only_if_each_version_of_what_it_calls_asks() {
        // The rest of the fifth case: a version for each target, of which
        // only one asks.
        let versions = |unix: &str, other: &str| {
            use_case("self.check(actor, id).await", "unused").replace(
                "    async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError> {\n        \
                 unused\n    }\n",
                &format!(
                    "    #[cfg(unix)]\n    async fn check(&self, actor: &Actor, id: u64) -> \
                     Result<(), AppError> {{\n        {unix}\n    }}\n\n    #[cfg(not(unix))]\n    \
                     async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{\n        \
                     {other}\n    }}\n"
                ),
            )
        };
        assert_eq!(
            problems(&[("get_invoice", &versions(ASK, ASK))]),
            Vec::<String>::new()
        );
        for (unix, other) in [(ASK, LOAD), (LOAD, ASK)] {
            let text = versions(unix, other);
            assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");
        }

        // A function of the module, or the one a `use` brings in where the
        // module's is left out.
        let call = "readable(self.authorizer.as_ref(), actor, id).await";
        let own = |attribute: &str, body: &str| {
            format!(
                "{attribute}\nasync fn readable(authorizer: &dyn Authorizer, actor: &Actor, id: \
                 u64) -> Result<(), AppError> {{\n    {body}\n}}\n"
            )
        };
        let asks = "authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await";
        for (imports, refused) in [
            (
                format!(
                    "{}{}",
                    own("#[cfg(unix)]", asks),
                    own("#[cfg(not(unix))]", "Ok(())")
                ),
                true,
            ),
            (
                format!(
                    "{}{}",
                    own("#[cfg(unix)]", asks),
                    own("#[cfg(not(unix))]", asks)
                ),
                false,
            ),
            (
                format!(
                    "{}#[cfg(not(unix))]\nuse invoices_domain::readable;\n",
                    own("#[cfg(unix)]", asks)
                ),
                true,
            ),
            (
                format!("{}use invoices_domain::*;\n", own("#[cfg(unix)]", asks)),
                true,
            ),
            (format!("{}use invoices_domain::*;\n", own("", asks)), false),
            (
                "#[cfg(unix)]\nuse crate::lookup::*;\nuse invoices_domain::*;\n".to_owned(),
                true,
            ),
            (
                "use crate::lookup::*;\nuse invoices_domain::*;\n".to_owned(),
                false,
            ),
            (
                "#[cfg(unix)]\nuse crate::lookup;\n#[cfg(not(unix))]\nuse invoices_domain as \
                 lookup;\n"
                    .to_owned(),
                true,
            ),
        ] {
            let body = if imports.contains("use crate::lookup;") {
                call.replace("readable(", "lookup::readable(")
            } else {
                call.to_owned()
            };
            let found = with_lookup(&imports, &body);
            assert_eq!(found.len(), usize::from(refused), "{imports}{found:#?}");
        }

        // A glob of a module that re-exports what it brings in may bring
        // in another crate's where the module's own is left out; a private
        // `use` there re-exports nothing.
        let text = format!(
            "{}use crate::lookup::*;\n{}",
            own("#[cfg(unix)]", asks),
            use_case(call, LOAD)
        );
        for (lookup, refused) in [
            ("pub use invoices_domain::*;\n", true),
            ("pub(crate) use invoices_domain::readable;\n", true),
            ("use invoices_domain::*;\n", false),
        ] {
            let found = problems(&[("get_invoice", &text), ("lookup", lookup)]);
            assert_eq!(found.len(), usize::from(refused), "{lookup}{found:#?}");
        }
    }

    #[test]
    fn a_field_asks_only_if_each_type_a_build_gives_it_asks() {
        // The issue's sixth case: the field that a build without `test`
        // gives the use case asks, and the test's is not read.
        let worker = |fields: &str, stub: &str| {
            format!(
                "\
use crate::get_invoice::GetInvoice;

pub struct Reorder {{
{fields}
}}

impl Reorder {{
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        self.worker.execute(actor, id).await
    }}
}}

pub struct Stub;

impl Stub {{
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {stub}
    }}
}}
"
            )
        };
        let asks = use_case(ASK, LOAD);
        let checked =
            "    #[cfg(not(test))]\n    worker: GetInvoice,\n    #[cfg(test)]\n    worker: Stub,";
        let found = problems(&[("get_invoice", &asks), ("reorder", &worker(checked, ASK))]);
        assert_eq!(found, Vec::<String>::new());
        // A stub that does not ask is a test's, which is not checked; the
        // use case still asks.
        let found = problems(&[
            ("get_invoice", &asks),
            (
                "reorder",
                &worker(checked, "Ok(())")
                    .replace("pub struct Stub", "#[cfg(test)]\npub struct Stub")
                    .replace("impl Stub", "#[cfg(test)]\nimpl Stub"),
            ),
        ]);
        assert_eq!(found, Vec::<String>::new());
        // A field whose type the target chooses asks only if each does.
        let either =
            "    #[cfg(unix)]\n    worker: GetInvoice,\n    #[cfg(not(unix))]\n    worker: Stub,";
        let found = problems(&[("get_invoice", &asks), ("reorder", &worker(either, ASK))]);
        assert_eq!(found, Vec::<String>::new());
        let found = problems(&[
            ("get_invoice", &asks),
            ("reorder", &worker(either, "Ok(())")),
        ]);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found
                .iter()
                .any(|problem| problem.contains("`Reorder::execute` takes")),
            "{found:#?}"
        );
        let port = "    #[cfg(unix)]\n    worker: GetInvoice,\n    #[cfg(not(unix))]\n    worker: Arc<dyn Port>,";
        let found = problems(&[("get_invoice", &asks), ("reorder", &worker(port, ASK))]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].contains("`Reorder::execute` takes"),
            "{}",
            found[0]
        );
    }

    #[test]
    fn a_file_that_two_modules_bring_in_is_checked_as_each() {
        // The case of the issue's comment: get_invoice.rs is also
        // `inner::get_invoice`, where `super::lookup` is inner's, which does
        // not ask.
        let fixture = crate::Fixture::new();
        let text = use_case(
            "super::lookup::readable(self.authorizer.as_ref(), actor, id).await",
            LOAD,
        );
        fixture.write(
            &format!("{SRC}/lib.rs"),
            "mod get_invoice;\nmod inner;\nmod lookup;\n",
        );
        fixture.write(&format!("{SRC}/get_invoice.rs"), &text);
        fixture.write(&format!("{SRC}/lookup.rs"), READABLE);
        fixture.write(
            &format!("{SRC}/inner.rs"),
            "#[path = \"get_invoice.rs\"]\nmod get_invoice;\nmod lookup;\n",
        );
        fixture.write(
            &format!("{SRC}/inner/lookup.rs"),
            "pub(crate) async fn readable(_: &dyn Authorizer, _: &Actor, _: u64) -> Result<(), \
             AppError> {\n    Ok(())\n}\n",
        );
        let found = check(&fixture.0).expect("the fixture can be read");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].starts_with(&format!(
                "{SRC}/get_invoice.rs:{}: `GetInvoice::execute` takes",
                line_of(&text, "pub async fn execute")
            )),
            "{}",
            found[0]
        );
        // Where both ask, it passes, and a file that fails as both is
        // named once.
        fixture.write(&format!("{SRC}/inner/lookup.rs"), READABLE);
        assert_eq!(check(&fixture.0), Ok(Vec::new()));
        fixture.write(&format!("{SRC}/get_invoice.rs"), &use_case(LOAD, LOAD));
        let found = check(&fixture.0).expect("the fixture can be read");
        assert_eq!(found.len(), 1, "{found:#?}");
    }

    #[test]
    fn a_file_that_does_not_parse_is_reported() {
        let found = problems(&[("broken", "pub async fn execute(&self, actor: &Actor {")]);
        assert_eq!(
            found,
            [format!(
                "{SRC}/broken.rs does not parse as Rust, so the check that use cases ask their \
                 Authorizer cannot read it. Fix its syntax: `cargo build` shows where."
            )]
        );
    }

    #[test]
    fn types_are_named_without_their_references_and_pointers() {
        for (written, named) in [
            ("GetOrder", Some("GetOrder")),
            ("&kernel::Actor", Some("Actor")),
            ("Arc<GetOrder>", Some("GetOrder")),
            ("Box<dyn Authorizer>", None),
            ("Arc<dyn Authorizer>", None),
            ("(u64, u64)", None),
        ] {
            let ty: syn::Type = syn::parse_str(written).expect("a type");
            assert_eq!(type_name(&ty).as_deref(), named, "{written}");
        }
    }
}
