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
//! its last name. A call it cannot follow, such as one through a local
//! variable or into another crate, does not ask. It sees that a use case
//! asks, not what it asks nor what it does with the answer: its tests show
//! that.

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
        let source = Source {
            file,
            lines: &lines,
            module: declared.modules.get(file).cloned().unwrap_or_default(),
        };
        code.read(&source, &syntax.items, build);
    }
    problems.extend(code.unauthorized().iter().map(|function| {
        format!(
            "{file}:{line}: `{name}` takes the caller's `Actor` but never asks its `Authorizer`. \
             A use case that reads or changes data asks before it returns or changes anything \
             (AGENTS.md rule 13): call `self.authorizer.authorize(actor, \
             &ACTION.on(resource)).await?`, or `authorize_or_hide`, \
             `authorize_or_hide_unless_readable` or `authorize_each`, in it or in a function of \
             its crate that it calls, such as a method of its own or another use case that it \
             holds. If it is one of the exceptions of ADR 0033, an identity flow that proves who \
             the caller is or a use case that only the system or a bridge calls, say which in a \
             comment on a line of its own above it: `{EXCEPTION} <reason>`.",
            file = function.file.display(),
            line = function.line,
            name = function.name(),
        )
    }));
    problems
}

/// Where items are read from: their file, its lines, and the module that
/// holds them, by the names of the modules from the crate's root.
struct Source<'a> {
    file: &'a Path,
    lines: &'a [&'a str],
    module: Vec<String>,
}

/// The functions of a crate, the fields of its structs and the names that
/// its modules bring in, as far as the check needs them.
#[derive(Debug, Default)]
struct Code {
    functions: Vec<Function>,
    /// The type that each field of a struct names, by the struct's name and
    /// the field's: `GetOrder` for `get_order: GetOrder`, or for
    /// `Arc<GetOrder>`.
    fields: BTreeMap<(String, String), String>,
    /// Each module of the crate, by the names of the modules from its root:
    /// `[]` for `lib.rs`, `["get_file"]` for `get_file.rs`.
    modules: BTreeSet<Vec<String>>,
    /// What the `use`s of each module bring in, by the module's names.
    uses: BTreeMap<Vec<String>, Vec<Use>>,
}

/// A name that a `use` brings into its module, and the path it stands for,
/// as the `use` writes it: `readable_file` for
/// `crate::get_file::readable_file`. A glob, `use crate::lookup::*;`, brings
/// in `*`, for the module it names.
#[derive(Debug)]
struct Use {
    name: String,
    path: Vec<String>,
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
    /// is, if it is either.
    owner: Option<String>,
    name: String,
    /// Whether it is an entry point of a use case: an `async fn` that takes
    /// the caller's `Actor`, `pub`, a method of a trait, or a default method
    /// of a `pub` trait.
    entry: bool,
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
        match &self.owner {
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
        for item in items {
            match item {
                syn::Item::Fn(function) if integrations::compiled(&function.attrs, build) => {
                    let public = matches!(function.vis, syn::Visibility::Public(_));
                    let head = Head {
                        attrs: &function.attrs,
                        vis: &function.vis,
                        sig: &function.sig,
                    };
                    self.add(source, None, public, &head, &function.block);
                }
                syn::Item::Impl(block) if integrations::compiled(&block.attrs, build) => {
                    let Some(owner) = type_name(&block.self_ty) else {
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
                        };
                        self.add(source, Some(owner.clone()), public, &head, &method.block);
                    }
                }
                syn::Item::Trait(definition)
                    if integrations::compiled(&definition.attrs, build) =>
                {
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
                        };
                        let owner = Some(definition.ident.to_string());
                        self.add(source, owner, public, &head, block);
                    }
                }
                syn::Item::Struct(structure) if integrations::compiled(&structure.attrs, build) => {
                    for field in &structure.fields {
                        if let Some(name) = &field.ident
                            && let Some(named) = type_name(&field.ty)
                        {
                            self.fields
                                .insert((structure.ident.to_string(), name.to_string()), named);
                        }
                    }
                }
                syn::Item::Use(used) if integrations::compiled(&used.attrs, build) => {
                    // `use ::other::f;` names another crate, which no module
                    // of this one is.
                    let mut prefix: Vec<String> =
                        used.leading_colon.iter().map(|_| "::".to_owned()).collect();
                    let uses = self.uses.entry(source.module.clone()).or_default();
                    brought_in(&used.tree, &mut prefix, uses);
                }
                syn::Item::Mod(module) if integrations::compiled(&module.attrs, build) => {
                    if let Some((_, items)) = &module.content {
                        let mut inner = source.module.clone();
                        inner.push(module.ident.to_string());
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

    /// Adds the function whose head is `head` and whose body is `block`, a
    /// method of `owner` if it has one.
    fn add(
        &mut self,
        source: &Source<'_>,
        owner: Option<String>,
        public: bool,
        head: &Head<'_>,
        block: &syn::Block,
    ) {
        let takes_actor = head.sig.inputs.iter().any(|input| {
            matches!(input, syn::FnArg::Typed(typed) if type_name(&typed.ty).as_deref() == Some("Actor"))
        });
        let mut calls = Calls::default();
        calls.visit_block(block);
        self.functions.push(Function {
            file: source.file.to_path_buf(),
            module: source.module.clone(),
            line: line(head.sig.fn_token.span),
            owner,
            name: head.sig.ident.to_string(),
            entry: public && head.sig.asyncness.is_some() && takes_actor,
            excepted: excepted(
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
        self.functions
            .iter()
            .enumerate()
            .filter(|(index, function)| {
                function.entry && !function.excepted && !self.asks(*index, &mut BTreeSet::new())
            })
            .map(|(_, function)| function)
            .collect()
    }

    /// Whether the function at `index` asks, or calls one of the crate's
    /// that does, without going through those in `seen` again.
    fn asks(&self, index: usize, seen: &mut BTreeSet<usize>) -> bool {
        if !seen.insert(index) {
            return false;
        }
        let Some(function) = self.functions.get(index) else {
            return false;
        };
        function.asks
            || function.calls.iter().any(|call| {
                self.callees(function, call)
                    .into_iter()
                    .any(|callee| self.asks(callee, seen))
            })
    }

    /// The functions of the crate that `call`, in `caller`, may be.
    fn callees(&self, caller: &Function, call: &Call) -> Vec<usize> {
        let own = caller.owner.as_deref();
        match call {
            Call::OnSelf(name) => own
                .map(|owner| self.methods(owner, name))
                .unwrap_or_default(),
            Call::OnField { field, name } => own
                .and_then(|owner| self.fields.get(&(owner.to_owned(), field.clone())))
                .map(|named| self.methods(named, name))
                .unwrap_or_default(),
            Call::Path(path) => self.along(caller, path),
        }
    }

    /// The functions of the crate that a call of `path`, in `caller`, may
    /// be.
    fn along(&self, caller: &Function, path: &[String]) -> Vec<usize> {
        let module = caller.module.as_slice();
        let Some((name, qualifier)) = path.split_last() else {
            return Vec::new();
        };
        match qualifier {
            // The module's own function of that name, or the one that a `use`
            // of the module brings in, by its name or a glob.
            [] => {
                let own = self.function(module, name);
                if !own.is_empty() {
                    return own;
                }
                let uses = self.uses.get(module).map(Vec::as_slice).unwrap_or_default();
                if let Some(used) = uses.iter().find(|used| used.name == *name) {
                    return self
                        .absolute(module, &used.path, 0)
                        .and_then(|target| {
                            target
                                .split_last()
                                .map(|(name, module)| self.function(module, name))
                        })
                        .unwrap_or_default();
                }
                uses.iter()
                    .filter(|used| used.name == "*")
                    .filter_map(|glob| self.absolute(module, &glob.path, 0))
                    .flat_map(|glob| self.function(&glob, name))
                    .collect()
            }
            [only] if only == "Self" => caller
                .owner
                .as_deref()
                .map(|owner| self.methods(owner, name))
                .unwrap_or_default(),
            _ => match self.absolute(module, qualifier, 0) {
                Some(target) if self.modules.contains(&target) => self.function(&target, name),
                // A type of the crate, by its last name.
                Some(target) => target
                    .last()
                    .map(|owner| self.methods(owner, name))
                    .unwrap_or_default(),
                // A type of the caller's module, unless a `use` brings in
                // one of another crate by that name.
                None => match qualifier {
                    [owner] if !self.brings_in(module, owner) => self.methods(owner, name),
                    _ => Vec::new(),
                },
            },
        }
    }

    /// The names, from the crate's root, of `path` as module `module` writes
    /// it: from the root after `crate`, from `module` after `self`, from the
    /// module around it after each `super`, and otherwise from a module that
    /// `module` holds, or from what a `use` of it brings in by that name.
    /// `None` when the path leaves the crate, as one into another crate does,
    /// or after `depth` `use`s too many.
    fn absolute(&self, module: &[String], path: &[String], depth: usize) -> Option<Vec<String>> {
        let (first, rest) = path.split_first()?;
        let mut absolute = match first.as_str() {
            "crate" => Vec::new(),
            "self" => module.to_vec(),
            "super" => module.split_last()?.1.to_vec(),
            _ => {
                let held: Vec<String> = module.iter().chain([first]).cloned().collect();
                if self.modules.contains(&held) {
                    held
                } else if depth < USES {
                    let used = self
                        .uses
                        .get(module)?
                        .iter()
                        .find(|used| used.name == *first)?;
                    self.absolute(module, &used.path, depth + 1)?
                } else {
                    return None;
                }
            }
        };
        for name in rest {
            if name == "super" {
                absolute.pop()?;
            } else {
                absolute.push(name.clone());
            }
        }
        Some(absolute)
    }

    /// Whether a `use` of `module` brings in `name`.
    fn brings_in(&self, module: &[String], name: &str) -> bool {
        self.uses
            .get(module)
            .is_some_and(|uses| uses.iter().any(|used| used.name == name))
    }

    /// The methods named `name` of the type, or the trait, named `owner`.
    fn methods(&self, owner: &str, name: &str) -> Vec<usize> {
        self.matching(|function| function.owner.as_deref() == Some(owner) && function.name == name)
    }

    /// The function named `name` of `module` that is no method.
    fn function(&self, module: &[String], name: &str) -> Vec<usize> {
        self.matching(|function| {
            function.owner.is_none() && function.module == module && function.name == name
        })
    }

    fn matching(&self, holds: impl Fn(&Function) -> bool) -> Vec<usize> {
        self.functions
            .iter()
            .enumerate()
            .filter(|(_, function)| holds(function))
            .map(|(index, _)| index)
            .collect()
    }
}

/// Adds to `uses` what `tree`, a `use` after the names of `prefix`, brings
/// in.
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
    Use { name, path }
}

/// What comes before a function's body.
struct Head<'a> {
    attrs: &'a [syn::Attribute],
    vis: &'a syn::Visibility,
    sig: &'a syn::Signature,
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
fn excepted(lines: &[&str], first: usize, fn_line: usize) -> bool {
    // Lines are counted from 1; `lines` from 0.
    let mut top = first;
    while top > 1
        && lines
            .get(top - 2)
            .is_some_and(|above| above.trim_start().starts_with("//"))
    {
        top -= 1;
    }
    (top..fn_line).any(|number| {
        lines.get(number - 1).is_some_and(|text| {
            text.trim_start()
                .strip_prefix(EXCEPTION)
                .is_some_and(|reason| !reason.trim().is_empty())
        })
    })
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

/// What a function's body calls, as its syntax shows it.
#[derive(Debug, Default)]
struct Calls {
    /// Whether it asks the `Authorizer`.
    asks: bool,
    calls: Vec<Call>,
}

impl<'ast> Visit<'ast> for Calls {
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
            if let Some((name, qualifier)) = names.split_last() {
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
