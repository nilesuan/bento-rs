//! Use cases authorize ([AGENTS.md rule 13](../../AGENTS.md#rules),
//! [ADR 0080](../../docs/adr/0080-check-that-use-cases-authorize.md)).
//!
//! An entry point of a use case is an `async fn` of a module's application
//! crate that takes the caller's `Actor` and that other crates can call: one
//! that is `pub`, or a method of a trait that the crate implements. Each
//! must ask its `Authorizer` with one of [`ASKS`], itself or through a
//! function of its crate that it calls, such as a method of its own type or
//! another use case that it holds in a field. Otherwise it is one of the
//! exceptions of [ADR 0033](../../docs/adr/0033-who-authorizes.md), and says
//! which in a comment on a line of its own above it: `// authorization:
//! <reason>`.
//!
//! The check reads syntax, as rustc reads the crate outside its tests: it
//! sees what a function calls, not what a value is. A call asks when its
//! method is named as one of [`ASKS`], whatever its receiver; no other type
//! has methods of those names. A call to a function of the crate is
//! followed by its name: `self.check(…)` and `Self::check(…)` to the method
//! of the caller's type, `self.get_order.execute(…)` to the method of the
//! type of that field, and `readable_file(…)` or `get_file::readable_file(…)`
//! to the function of that name. A call it cannot follow, such as one
//! through a local variable or another crate, does not ask. It sees that a
//! use case asks, not what it asks nor what it does with the answer: its
//! tests show that.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use syn::visit::Visit;

use crate::{
    architecture::{entries, file_name},
    integrations::{self, Build, Configuration},
};

/// The methods of `kernel::Authorizer` that refuse a caller whom no policy
/// allows. `decide` only answers, and so does not count.
pub const ASKS: [&str; 4] = [
    "authorize",
    "authorize_each",
    "authorize_or_hide",
    "authorize_or_hide_unless_readable",
];

/// What starts the comment that names an exception, before its reason.
pub const EXCEPTION: &str = "// authorization:";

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
/// `root`, read as `cargo build` compiles it: without its tests.
fn check_crate(root: &Path, lib: &Path) -> Vec<String> {
    let configuration = Configuration::default();
    let build = Build::Of(&configuration);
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
        let lines: Vec<&str> = text.lines().collect();
        code.read(file, &lines, &syntax.items, build);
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

/// The functions of a crate, and the fields of its structs, as far as the
/// check needs them.
#[derive(Debug, Default)]
struct Code {
    functions: Vec<Function>,
    /// The type that each field of a struct names, by the struct's name and
    /// the field's: `GetOrder` for `get_order: GetOrder`, or for
    /// `Arc<GetOrder>`.
    fields: BTreeMap<(String, String), String>,
}

/// A function or a method, and what it calls.
#[derive(Debug)]
struct Function {
    /// Its file, relative to the workspace root.
    file: PathBuf,
    /// The line of its `fn`, counted from 1.
    line: usize,
    /// The type whose method it is, if it is one.
    owner: Option<String>,
    name: String,
    /// Whether it is an entry point of a use case: an `async fn` that takes
    /// the caller's `Actor`, `pub` or a method of a trait.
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
    /// `name(…)`, or `Qualifier::name(…)`, where the qualifier is a type,
    /// `Self` or a module.
    Path {
        qualifier: Option<String>,
        name: String,
    },
}

impl Code {
    /// Adds what `items` hold, from `file`, whose `lines` they are, as
    /// `build` compiles them.
    fn read(&mut self, file: &Path, lines: &[&str], items: &[syn::Item], build: Build<'_>) {
        for item in items {
            match item {
                syn::Item::Fn(function) if integrations::compiled(&function.attrs, build) => {
                    let public = matches!(function.vis, syn::Visibility::Public(_));
                    let head = Head {
                        attrs: &function.attrs,
                        vis: &function.vis,
                        sig: &function.sig,
                    };
                    self.add(file, lines, None, public, &head, &function.block);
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
                        self.add(
                            file,
                            lines,
                            Some(owner.clone()),
                            public,
                            &head,
                            &method.block,
                        );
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
                syn::Item::Mod(module) if integrations::compiled(&module.attrs, build) => {
                    if let Some((_, items)) = &module.content {
                        self.read(file, lines, items, build);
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
        file: &Path,
        lines: &[&str],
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
            file: file.to_path_buf(),
            line: line(head.sig.fn_token.span),
            owner,
            name: head.sig.ident.to_string(),
            entry: public && head.sig.asyncness.is_some() && takes_actor,
            excepted: excepted(lines, head.first_line(), line(head.sig.fn_token.span)),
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
            Call::OnSelf(name) if own.is_some() => self.find(own, name),
            Call::OnSelf(_) => Vec::new(),
            Call::OnField { field, name } => {
                let named = own.and_then(|owner| {
                    self.fields
                        .get(&(owner.to_owned(), field.clone()))
                        .map(String::as_str)
                });
                match named {
                    Some(named) => self.find(Some(named), name),
                    None => Vec::new(),
                }
            }
            Call::Path {
                qualifier: Some(qualifier),
                name,
            } if qualifier == "Self" => self.find(own, name),
            Call::Path {
                qualifier: Some(qualifier),
                name,
            } => {
                // A type's function, or a module's.
                let methods = self.find(Some(qualifier), name);
                if methods.is_empty() {
                    self.find(None, name)
                } else {
                    methods
                }
            }
            Call::Path {
                qualifier: None,
                name,
            } => self.find(None, name),
        }
    }

    /// The functions named `name`, methods of `owner`, or free functions
    /// for `None`.
    fn find(&self, owner: Option<&str>, name: &str) -> Vec<usize> {
        self.functions
            .iter()
            .enumerate()
            .filter(|(_, function)| function.owner.as_deref() == owner && function.name == name)
            .map(|(index, _)| index)
            .collect()
    }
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
            let segments: Vec<String> = path
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect();
            if let Some((name, before)) = segments.split_last() {
                let qualifier = before.last().cloned();
                // `Authorizer::authorize(…)`, as a function of the trait.
                if qualifier.is_some() && ASKS.contains(&name.as_str()) {
                    self.asks = true;
                } else {
                    self.calls.push(Call::Path {
                        qualifier,
                        name: name.clone(),
                    });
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

    #[test]
    fn a_use_case_may_ask_through_a_function_of_its_crate_or_another_use_case() {
        let readable = "\
pub(crate) async fn readable(authorizer: &dyn Authorizer, actor: &Actor, id: u64) -> Result<(), AppError> {
    authorizer.authorize_or_hide(actor, &GET_INVOICE.on(invoice(id)), NotFound.into()).await
}
";
        for body in [
            "readable(self.authorizer.as_ref(), actor, id).await",
            "lookup::readable(self.authorizer.as_ref(), actor, id).await",
        ] {
            let text = use_case(body, LOAD);
            let found = problems(&[("get_invoice", &text), ("lookup", readable)]);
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
            &format!("#[cfg(test)]\nmod testing;\n\n#[cfg(test)]\nmod tests {{\n{never}\n}}\n"),
        );
        fixture.write(&format!("{SRC}/testing.rs"), &never);
        assert_eq!(check(&fixture.0), Ok(Vec::new()));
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
