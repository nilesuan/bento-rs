//! What the check does not read, though a use case may be there or go
//! through it: the items that a block declares, those that a macro writes,
//! and the traits of the other crates that an application crate may use.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use syn::visit::Visit;

use super::{
    AUTHORIZER, Macros, Receiver, Source, excepted, expr_attributes, first_line, item_attributes,
    label, library, line,
    names::{self, Names},
    receiver, statement_attributes,
};
use crate::{
    architecture::file_name,
    integrations::{self, Build, name_of},
};

/// The macros of std that write no function, by their names: one that fails
/// the build that compiles it, one that declares statics, and those of a
/// statement that a constant is made with, as in `const _: () = {
/// assert!(…); };`.
const WRITES_NONE: [&str; 9] = [
    "assert",
    "assert_eq",
    "assert_ne",
    "compile_error",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "panic",
    "thread_local",
];

/// A place that may hold an entry point, which the check does not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Unread {
    /// Its file, relative to the workspace root.
    pub(super) file: PathBuf,
    /// Its line, counted from 1.
    pub(super) line: usize,
    pub(super) what: What,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum What {
    /// An entry point that a block declares, by its name:
    /// `GetInvoice::execute`.
    InABlock(String),
    /// What a call of this macro writes, in a module, an `impl` or a trait,
    /// or as a statement of what a constant or a static is made with.
    ByAMacro(String),
    /// What the file of this module holds, which a block declares.
    InAFile(String),
}

/// A method that a trait gives, to a type of the crate too as far as the
/// check can tell, by its name and how it takes `self`.
pub(super) type OfATrait = (String, Receiver);

/// Walks an item of a module for the places that may hold an entry point
/// that [`super::Code`] does not read, as builds without `test` compile
/// them.
pub(super) struct Unseen<'a> {
    pub(super) source: &'a Source<'a>,
    pub(super) names: &'a Names,
    pub(super) taken: &'a integrations::Taken,
    /// The names of the macros that the crate declares, or renames.
    pub(super) macros: &'a Macros,
    pub(super) traits: &'a Traits,
    /// Whether the walk is in the body of a function or of a closure.
    pub(super) in_a_body: bool,
    /// What it found.
    pub(super) found: Vec<Unread>,
    /// The methods of the traits that its blocks declare or implement, for
    /// types that the check does not tell.
    pub(super) given: BTreeSet<OfATrait>,
    /// Of those, the names of the ones that an `impl` for what may be a pointer
    /// to the kernel's `Authorizer` gives it.
    pub(super) first: BTreeSet<String>,
    /// The traits, by their names, that such an `impl` is of.
    pub(super) over: BTreeSet<String>,
    /// The names of the methods of each trait that its blocks declare, by the
    /// trait's name.
    pub(super) declared: BTreeMap<String, BTreeSet<String>>,
}

impl Unseen<'_> {
    fn compiled(&self, attrs: &[syn::Attribute]) -> bool {
        integrations::compiled(attrs, Build::OutsideTests, self.taken)
    }

    fn excepted(&self, first: usize, last: usize) -> bool {
        excepted(self.source.comments, self.source.lines, first, last)
    }

    fn add(&mut self, line: usize, what: What) {
        self.found.push(Unread {
            file: self.source.file.to_path_buf(),
            line,
            what,
        });
    }

    /// Takes note of a method with a body that an `impl` or a trait of a
    /// block gives, which other crates can call if `public`; `around` gives
    /// its generics and the names that its type mentions, and `owner` what a
    /// message calls that.
    fn method(
        &mut self,
        owner: &str,
        around: (&syn::Generics, &BTreeSet<String>),
        public: bool,
        (attrs, vis, sig): (&[syn::Attribute], &syn::Visibility, &syn::Signature),
    ) {
        let fn_line = line(sig.fn_token.span);
        if self.compiled(attrs)
            && public
            && self.names.answers_later(sig)
            && self.names.takes_the_actor(sig, Some(around))
            && !self.excepted(first_line(attrs, vis, sig), fn_line)
        {
            let name = name_of(&sig.ident);
            self.add(fn_line, What::InABlock(format!("{owner}::{name}")));
        }
    }

    /// Walks, with `walk`, the body of a function or of a closure if `body`,
    /// or what is in none.
    fn within(&mut self, body: bool, walk: impl FnOnce(&mut Self)) {
        let before = std::mem::replace(&mut self.in_a_body, body);
        walk(self);
        self.in_a_body = before;
    }

    /// Takes note of a call of `mac`, which writes items.
    fn call(&mut self, attrs: &[syn::Attribute], mac: &syn::Macro) {
        let names: Vec<String> = mac
            .path
            .segments
            .iter()
            .map(|segment| name_of(&segment.ident))
            .collect();
        let at = mac
            .path
            .segments
            .first()
            .map_or(1, |segment| line(segment.ident.span()));
        let first = attrs.first().map_or(at, |attr| line(attr.pound_token.span));
        if self.compiled(attrs)
            && !names.last().is_some_and(|name| {
                WRITES_NONE.contains(&name.as_str()) && !self.macros.may_have(name)
            })
            && !self.excepted(first, at)
        {
            self.add(at, What::ByAMacro(names.join("::")));
        }
    }
}

impl<'ast> Visit<'ast> for Unseen<'_> {
    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        if !self.compiled(statement_attributes(stmt)) {
            return;
        }
        match stmt {
            syn::Stmt::Item(item) => self.declared(item),
            // In a function's body, where a macro's call is a statement as
            // any is, the check does not see what it writes.
            syn::Stmt::Macro(mac) if !self.in_a_body => self.call(&mac.attrs, &mac.mac),
            _ => {}
        }
        syn::visit::visit_stmt(self, stmt);
    }

    fn visit_item(&mut self, item: &'ast syn::Item) {
        let body = matches!(item, syn::Item::Fn(_));
        self.within(body, |unseen| syn::visit::visit_item(unseen, item));
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if self.compiled(expr_attributes(expr).unwrap_or_default()) {
            let body = self.in_a_body || matches!(expr, syn::Expr::Closure(_));
            self.within(body, |unseen| syn::visit::visit_expr(unseen, expr));
        }
    }

    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        // One that a block declares: `Code` reads the others.
        let at = line(module.mod_token.span);
        let first = module
            .attrs
            .first()
            .map_or(at, |attr| line(attr.pound_token.span));
        if module.content.is_none() && !self.excepted(first, at) {
            self.add(at, What::InAFile(name_of(&module.ident)));
        }
        for item in module.content.iter().flat_map(|(_, items)| items) {
            if self.compiled(item_attributes(item)) {
                self.declared(item);
                self.visit_item(item);
            }
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        let attrs = match item {
            syn::ImplItem::Const(item) => item.attrs.as_slice(),
            syn::ImplItem::Fn(item) => &item.attrs,
            syn::ImplItem::Macro(item) => {
                self.call(&item.attrs, &item.mac);
                return;
            }
            _ => &[],
        };
        if self.compiled(attrs) {
            let body = matches!(item, syn::ImplItem::Fn(_));
            self.within(body, |unseen| syn::visit::visit_impl_item(unseen, item));
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        let attrs = match item {
            syn::TraitItem::Const(item) => item.attrs.as_slice(),
            syn::TraitItem::Fn(item) => &item.attrs,
            syn::TraitItem::Macro(item) => {
                self.call(&item.attrs, &item.mac);
                return;
            }
            _ => &[],
        };
        if self.compiled(attrs) {
            let body = matches!(item, syn::TraitItem::Fn(_));
            self.within(body, |unseen| syn::visit::visit_trait_item(unseen, item));
        }
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        // `macro_rules! name { … }` declares a macro, and writes nothing.
        if item.ident.is_none() {
            self.call(&item.attrs, &item.mac);
        }
    }
}

impl Unseen<'_> {
    /// Takes note of the methods of `item`, which a block declares.
    fn declared(&mut self, item: &syn::Item) {
        match item {
            syn::Item::Impl(block) => {
                let owner = label(&block.self_ty);
                let named = names::of_type(&block.self_ty);
                let left = self.traits.left_by(block, self.taken);
                let methods: Vec<OfATrait> = of_an_impl(block, |_| true).chain(left).collect();
                if let Some(name) = over_the_authorizer(block, self.names) {
                    let names = methods.iter().map(|(name, _)| name.clone());
                    self.first.extend(names);
                    self.over.insert(name);
                }
                self.given.extend(methods);
                for item in &block.items {
                    if let syn::ImplItem::Fn(method) = item {
                        let public = block.trait_.is_some()
                            || matches!(method.vis, syn::Visibility::Public(_));
                        let head = (method.attrs.as_slice(), &method.vis, &method.sig);
                        self.method(&owner, (&block.generics, &named), public, head);
                    }
                }
            }
            syn::Item::Trait(definition) => {
                let owner = name_of(&definition.ident);
                let named = BTreeSet::from([owner.clone()]);
                let public = matches!(definition.vis, syn::Visibility::Public(_));
                let names = of_a_trait(definition).map(|(name, _)| name);
                self.declared
                    .entry(owner.clone())
                    .or_default()
                    .extend(names);
                self.given.extend(of_a_trait(definition));
                for item in &definition.items {
                    if let syn::TraitItem::Fn(method) = item
                        && method.default.is_some()
                    {
                        let vis = &syn::Visibility::Inherited;
                        let head = (method.attrs.as_slice(), vis, &method.sig);
                        self.method(&owner, (&definition.generics, &named), public, head);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The trait, by its last name, that `block` gives a type which may be a
/// pointer to the kernel's `Authorizer`, if it does: `T`, `Arc<T>` or
/// `Arc<dyn Authorizer>`. The kernel's own, which a pointer to one may be, is
/// the one that a use case asks.
pub(super) fn over_the_authorizer(block: &syn::ItemImpl, names: &Names) -> Option<String> {
    let (_, path, _) = block.trait_.as_ref()?;
    let name = name_of(&path.segments.last()?.ident);
    let over = names.may_be_the_authorizer(&block.self_ty, &block.generics);
    (over && name != AUTHORIZER).then_some(name)
}

/// The methods that `block` gives its type for a trait, if it is for one,
/// whose attributes are as `kept` says.
pub(super) fn of_an_impl(
    block: &syn::ItemImpl,
    kept: impl Fn(&[syn::Attribute]) -> bool,
) -> impl Iterator<Item = OfATrait> {
    let of_a_trait = block.trait_.is_some();
    block.items.iter().filter_map(move |item| match item {
        syn::ImplItem::Fn(method) if of_a_trait && kept(&method.attrs) => {
            Some((name_of(&method.sig.ident), receiver(&method.sig)))
        }
        _ => None,
    })
}

/// The methods that `definition` declares.
fn of_a_trait(definition: &syn::ItemTrait) -> impl Iterator<Item = OfATrait> {
    definition.items.iter().filter_map(|item| match item {
        syn::TraitItem::Fn(method) => Some((name_of(&method.sig.ident), receiver(&method.sig))),
        _ => None,
    })
}

/// Says where the package of this name is, when it is outside the workspace
/// and a crate of the workspace depends on it.
type Outside<'a> = &'a dyn Fn(&str) -> Result<Option<PathBuf>, String>;

/// The syntax of each file of the crates that the application crate of the
/// module at `module`, relative to `root`, may use (AGENTS.md rule 1) beside
/// the kernel: its own `domain` and `contracts`.
pub(super) fn beside(
    root: &Path,
    module: &Path,
    outside: Outside<'_>,
) -> Result<Vec<syn::File>, String> {
    let name = file_name(module);
    let mut files = Vec::new();
    for layer in ["domain", "contracts"] {
        let package = format!("bento-{name}-{layer}");
        files.extend(wherever(root, &module.join(layer), &package, outside)?);
    }
    Ok(files)
}

/// The syntax of each file of the kernel, which every crate of a module may
/// use.
pub(super) fn kernel(root: &Path, outside: Outside<'_>) -> Result<Vec<syn::File>, String> {
    wherever(root, Path::new("shared/kernel"), "bento-kernel", outside)
}

/// The syntax of each file of a crate: of the one in the folder `krate`,
/// relative to `root`, or, where the workspace has none there, of Bento's
/// `package`.
fn wherever(
    root: &Path,
    krate: &Path,
    package: &str,
    outside: Outside<'_>,
) -> Result<Vec<syn::File>, String> {
    if root.join(krate).join("Cargo.toml").is_file() {
        return Ok(sources(root, krate));
    }
    Ok(match outside(package)? {
        Some(folder) => sources(&folder, Path::new("")),
        // A test's workspace, of files alone, or one that uses no such crate.
        None => sources(root, krate),
    })
}

/// The syntax of each file of the crate in the folder `krate`, relative to
/// `root`, that a build without `test` reads. One that does not parse, or is
/// not there, fails its build, but for one that rustc can read and the check
/// cannot, as with syntax newer than `syn`'s: that one is left out.
fn sources(root: &Path, krate: &Path) -> Vec<syn::File> {
    let lib = library(root, krate);
    let declared = integrations::declared(&lib, Build::OutsideTests, integrations::Disk(root));
    declared
        .files
        .iter()
        .filter_map(|file| fs::read_to_string(root.join(file)).ok())
        .filter_map(|text| syn::parse_file(&text).ok())
        .collect()
}

/// What the traits of the other crates of the workspace may give the types
/// of an application crate.
#[derive(Debug, Default)]
pub(super) struct Traits {
    /// The methods that they give every type, or every one of a kind, as
    /// `impl<T> Check for T` and `impl<T> Check for Arc<T>` do, or a pointer
    /// to the kernel's `Authorizer`: those of the trait and those of the
    /// `impl`.
    pub(super) to_any: BTreeSet<OfATrait>,
    /// The methods of each trait, by its name, of which a type that
    /// implements it has those that its `impl` leaves out too, with the body
    /// that the trait gives them.
    declared: BTreeMap<String, BTreeSet<OfATrait>>,
}

impl Traits {
    /// The methods that `block` leaves, in some build without `test`, to the
    /// body that its trait gives them, if it is for one of these.
    pub(super) fn left_by(
        &self,
        block: &syn::ItemImpl,
        taken: &integrations::Taken,
    ) -> Vec<OfATrait> {
        let own: BTreeSet<OfATrait> =
            of_an_impl(block, |attrs| integrations::always_compiled(attrs, taken)).collect();
        block
            .trait_
            .as_ref()
            .and_then(|(_, path, _)| path.segments.last())
            .and_then(|last| self.declared.get(&name_of(&last.ident)))
            .into_iter()
            .flatten()
            .filter(|method| !own.contains(method))
            .cloned()
            .collect()
    }
}

/// What the traits of the crates whose files' syntax is `files` give.
pub(super) fn traits<'a>(
    files: impl IntoIterator<Item = &'a syn::File>,
    names: &Names,
    taken: &integrations::Taken,
) -> Traits {
    struct Walk<'a> {
        /// The names of the traits that an `impl` with a type parameter in
        /// its type gives.
        blanket: BTreeSet<String>,
        traits: Traits,
        names: &'a Names,
        taken: &'a integrations::Taken,
    }
    impl<'ast> Visit<'ast> for Walk<'_> {
        fn visit_item(&mut self, item: &'ast syn::Item) {
            if !integrations::compiled(item_attributes(item), Build::OutsideTests, self.taken) {
                return;
            }
            match item {
                syn::Item::Trait(definition) => {
                    let of_its_name = self.traits.declared.entry(name_of(&definition.ident));
                    of_its_name.or_default().extend(of_a_trait(definition));
                }
                syn::Item::Impl(block) => {
                    if let Some(name) = over_the_authorizer(block, self.names) {
                        self.blanket.insert(name);
                        self.traits.to_any.extend(of_an_impl(block, |_| true));
                    }
                }
                _ => {}
            }
            syn::visit::visit_item(self, item);
        }
    }
    let mut walk = Walk {
        blanket: BTreeSet::new(),
        traits: Traits::default(),
        names,
        taken,
    };
    for file in files {
        if integrations::compiled(&file.attrs, Build::OutsideTests, taken) {
            walk.visit_file(file);
        }
    }
    for name in &walk.blanket {
        if let Some(methods) = walk.traits.declared.get(name) {
            walk.traits.to_any.extend(methods.iter().cloned());
        }
    }
    walk.traits
}
