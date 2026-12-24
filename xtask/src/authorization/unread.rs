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
    Receiver, Source, excepted, expr_attributes, first_line, item_attributes, label, line,
    names::Names, receiver,
};
use crate::{
    architecture::entries,
    integrations::{self, Build, name_of},
};

/// The macros of std that write no function, by their names: the first fails
/// the build that compiles it, and the other declares statics.
const WRITES_NONE: [&str; 2] = ["compile_error", "thread_local"];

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
    /// What a call of this macro writes, in a module, an `impl` or a trait.
    ByAMacro(String),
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
    /// What it found.
    pub(super) found: Vec<Unread>,
    /// The methods of the traits that its blocks declare or implement, for
    /// types that the check does not tell.
    pub(super) given: BTreeSet<OfATrait>,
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
    /// its generics and the name of its type.
    fn method(
        &mut self,
        around: (&syn::Generics, &str),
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
            let (owner, name) = (around.1, name_of(&sig.ident));
            self.add(fn_line, What::InABlock(format!("{owner}::{name}")));
        }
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
            && !names
                .last()
                .is_some_and(|name| WRITES_NONE.contains(&name.as_str()))
            && !self.excepted(first, at)
        {
            self.add(at, What::ByAMacro(names.join("::")));
        }
    }
}

impl<'ast> Visit<'ast> for Unseen<'_> {
    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        let attrs = match stmt {
            syn::Stmt::Local(local) => local.attrs.as_slice(),
            syn::Stmt::Item(item) => item_attributes(item),
            syn::Stmt::Expr(expr, _) => expr_attributes(expr).unwrap_or_default(),
            syn::Stmt::Macro(mac) => &mac.attrs,
        };
        if !self.compiled(attrs) {
            return;
        }
        if let syn::Stmt::Item(item) = stmt {
            self.declared(item);
        }
        syn::visit::visit_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if self.compiled(expr_attributes(expr).unwrap_or_default()) {
            syn::visit::visit_expr(self, expr);
        }
    }

    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        // One that a block declares: `Code` reads the others.
        for item in module.content.iter().flat_map(|(_, items)| items) {
            if self.compiled(item_attributes(item)) {
                self.declared(item);
                syn::visit::visit_item(self, item);
            }
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        let attrs = match item {
            syn::ImplItem::Const(item) => item.attrs.as_slice(),
            syn::ImplItem::Fn(item) => &item.attrs,
            syn::ImplItem::Type(item) => &item.attrs,
            syn::ImplItem::Macro(item) => {
                self.call(&item.attrs, &item.mac);
                return;
            }
            _ => &[],
        };
        if self.compiled(attrs) {
            syn::visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        let attrs = match item {
            syn::TraitItem::Const(item) => item.attrs.as_slice(),
            syn::TraitItem::Fn(item) => &item.attrs,
            syn::TraitItem::Type(item) => &item.attrs,
            syn::TraitItem::Macro(item) => {
                self.call(&item.attrs, &item.mac);
                return;
            }
            _ => &[],
        };
        if self.compiled(attrs) {
            syn::visit::visit_trait_item(self, item);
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
                self.given.extend(of_an_impl(block));
                for item in &block.items {
                    if let syn::ImplItem::Fn(method) = item {
                        let public = block.trait_.is_some()
                            || matches!(method.vis, syn::Visibility::Public(_));
                        let head = (method.attrs.as_slice(), &method.vis, &method.sig);
                        self.method((&block.generics, &owner), public, head);
                    }
                }
            }
            syn::Item::Trait(definition) => {
                let owner = name_of(&definition.ident);
                let public = matches!(definition.vis, syn::Visibility::Public(_));
                self.given.extend(of_a_trait(definition));
                for item in &definition.items {
                    if let syn::TraitItem::Fn(method) = item
                        && method.default.is_some()
                    {
                        let vis = &syn::Visibility::Inherited;
                        let head = (method.attrs.as_slice(), vis, &method.sig);
                        self.method((&definition.generics, &owner), public, head);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The methods that `block` gives its type for a trait, if it is for one.
fn of_an_impl(block: &syn::ItemImpl) -> impl Iterator<Item = OfATrait> {
    let of_a_trait = block.trait_.is_some();
    block.items.iter().filter_map(move |item| match item {
        syn::ImplItem::Fn(method) if of_a_trait => {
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

/// The syntax of each Rust file of the crates of the workspace that the
/// application crate of the module at `module`, relative to `root`, may use
/// (AGENTS.md rule 1): its own `domain` and `contracts`. A file that does
/// not parse fails their build.
pub(super) fn domain(root: &Path, module: &Path) -> Vec<syn::File> {
    ["domain", "contracts"]
        .iter()
        .flat_map(|layer| sources(&root.join(module).join(layer).join("src")))
        .collect()
}

/// The syntax of each Rust file of the kernel, which every crate of a module
/// may use.
pub(super) fn kernel(root: &Path) -> Vec<syn::File> {
    sources(&root.join("shared/kernel/src"))
}

fn sources(folder: &Path) -> Vec<syn::File> {
    let mut found = Vec::new();
    for path in entries(folder).unwrap_or_default() {
        if path.is_dir() {
            found.extend(sources(&path));
        } else if path.extension().is_some_and(|extension| extension == "rs")
            && let Ok(text) = fs::read_to_string(&path)
            && let Ok(syntax) = syn::parse_file(&text)
        {
            found.push(syntax);
        }
    }
    found
}

/// The methods that the traits of the crates whose files' syntax is `files`
/// give every type, or every one of a kind, as `impl<T> Check for T` and
/// `impl<T> Check for Arc<T>` do: those of the trait, where one of `files`
/// declares it, and those of the `impl`.
pub(super) fn given_to_any<'a>(
    files: impl IntoIterator<Item = &'a syn::File>,
    taken: &integrations::Taken,
) -> BTreeSet<OfATrait> {
    struct Traits<'a> {
        /// The methods of each trait, by the trait's name.
        declared: BTreeMap<String, BTreeSet<OfATrait>>,
        /// The names of those that an `impl` with a type parameter in its
        /// type gives.
        blanket: BTreeSet<String>,
        given: BTreeSet<OfATrait>,
        taken: &'a integrations::Taken,
    }
    impl<'ast> Visit<'ast> for Traits<'_> {
        fn visit_item(&mut self, item: &'ast syn::Item) {
            if !integrations::compiled(item_attributes(item), Build::OutsideTests, self.taken) {
                return;
            }
            match item {
                syn::Item::Trait(definition) => self
                    .declared
                    .entry(name_of(&definition.ident))
                    .or_default()
                    .extend(of_a_trait(definition)),
                syn::Item::Impl(block) => {
                    if let Some((_, path, _)) = &block.trait_
                        && let Some(last) = path.segments.last()
                        && names_a_parameter(&block.self_ty, &block.generics)
                    {
                        self.blanket.insert(name_of(&last.ident));
                        self.given.extend(of_an_impl(block));
                    }
                }
                _ => {}
            }
            syn::visit::visit_item(self, item);
        }
    }
    let mut traits = Traits {
        declared: BTreeMap::new(),
        blanket: BTreeSet::new(),
        given: BTreeSet::new(),
        taken,
    };
    for file in files {
        if integrations::compiled(&file.attrs, Build::OutsideTests, taken) {
            traits.visit_file(file);
        }
    }
    for name in &traits.blanket {
        if let Some(methods) = traits.declared.get(name) {
            traits.given.extend(methods.iter().cloned());
        }
    }
    traits.given
}

/// Whether `ty`, the type of an `impl` whose generics are `generics`, names
/// one of its type parameters, as `T`, `&T` and `Arc<T>` do.
fn names_a_parameter(ty: &syn::Type, generics: &syn::Generics) -> bool {
    struct Paths(BTreeSet<String>);
    impl<'ast> Visit<'ast> for Paths {
        fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
            if let Some(ident) = ty.path.get_ident() {
                self.0.insert(name_of(ident));
            }
            syn::visit::visit_type_path(self, ty);
        }
    }
    let mut paths = Paths(BTreeSet::new());
    paths.visit_type(ty);
    generics
        .type_params()
        .any(|parameter| paths.0.contains(&name_of(&parameter.ident)))
}
