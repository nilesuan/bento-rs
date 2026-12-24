//! The names by which an application crate may name the caller's `Actor`,
//! the kernel's `Authorizer`, and what does its work later, a future or a
//! stream: their own, and those that a `use … as` or a type alias gives
//! them.
//!
//! They are the crate's, not a module's: a name that leads to an `Actor`
//! somewhere is taken for one everywhere, and one that something else has
//! somewhere, too, is taken for the authorizer's nowhere. Each errs on the
//! side of refusing.

use std::collections::{BTreeMap, BTreeSet};

use syn::visit::Visit;

use super::{AUTHORIZER, POINTERS, brought_in, item_attributes, plain};
use crate::integrations::{self, Build, name_of};

/// The caller, as the kernel names it.
const ACTOR: &str = "Actor";

/// The crate that declares both.
const KERNEL: &str = "kernel";

/// See [the module](self).
#[derive(Debug, Default)]
pub(super) struct Names {
    /// Those that may lead to the caller's `Actor`, or to a type that names
    /// it, in a field too, as `struct Command { actor: Actor }` does.
    actor: BTreeSet<String>,
    /// Those that may lead to a future or a stream so, besides each that
    /// ends as `Future` or `Stream` does.
    later: BTreeSet<String>,
    /// Those that lead to the kernel's `Authorizer`, or to a reference or a
    /// pointer to it, and to nothing else.
    authorizer: BTreeSet<String>,
    /// Those of std's `Arc`, `Box` and `Rc`, and those that a `use` gives
    /// them, that nothing else has.
    pointers: BTreeSet<String>,
    /// Those of the crate's own modules.
    modules: BTreeSet<String>,
}

/// The type parameters that are in scope of a type.
#[derive(Debug, Default)]
pub(super) struct Parameters {
    pub(super) all: BTreeSet<String>,
    /// Those that the kernel's `Authorizer` bounds, and the last name of each
    /// type that it bounds in a `where` clause.
    authorizers: BTreeSet<String>,
}

/// Bounds, as a trait's supertraits and a generic parameter's are.
type Bounds = syn::punctuated::Punctuated<syn::TypeParamBound, syn::Token![+]>;

/// What a name stands for, as a `use` or an item says.
enum Meaning<'a> {
    /// What this path leads to, by a `use`.
    Use(Vec<String>),
    /// This type, by an alias.
    Alias(&'a syn::Type),
    /// A trait with these supertraits, or a trait's type with these bounds.
    Bounded(&'a Bounds),
    /// A struct, an enum or a union with fields of these types.
    Type(Vec<&'a syn::Type>),
}

impl Meaning<'_> {
    /// The names that it mentions, by which it may lead to what they do.
    fn mentions(&self) -> BTreeSet<String> {
        match self {
            Self::Use(path) => path.last().cloned().into_iter().collect(),
            Self::Alias(ty) => mentions(|visitor| visitor.visit_type(ty)),
            Self::Bounded(bounds) => mentions(|visitor| visitor.visit_bounds(bounds)),
            Self::Type(types) => mentions(|visitor| {
                for ty in types {
                    visitor.visit_type(ty);
                }
            }),
        }
    }
}

/// The names that the items of a crate give, wherever they are, but in what
/// only a build with `test` compiles.
struct Items<'a> {
    names: Vec<(String, Meaning<'a>)>,
    modules: BTreeSet<String>,
    taken: &'a integrations::Taken,
}

impl<'a> Visit<'a> for Items<'a> {
    fn visit_item(&mut self, item: &'a syn::Item) {
        if !integrations::compiled(item_attributes(item), Build::OutsideTests, self.taken) {
            return;
        }
        match item {
            syn::Item::Use(used) => {
                let mut prefix: Vec<String> =
                    used.leading_colon.iter().map(|_| "::".to_owned()).collect();
                let mut uses = Vec::new();
                brought_in(&used.tree, &mut prefix, &mut uses);
                for used in uses {
                    if used.name != "*" {
                        self.names.push((used.name, Meaning::Use(used.path)));
                    }
                }
            }
            syn::Item::Type(alias) => self.add(&alias.ident, Meaning::Alias(&alias.ty)),
            syn::Item::Trait(definition) => {
                self.add(&definition.ident, Meaning::Bounded(&definition.supertraits))
            }
            syn::Item::Struct(item) => self.hold(&item.ident, &item.fields),
            syn::Item::Enum(item) => self.hold(
                &item.ident,
                item.variants.iter().flat_map(|variant| &variant.fields),
            ),
            syn::Item::Union(item) => self.hold(&item.ident, &item.fields.named),
            syn::Item::Mod(module) => {
                self.modules.insert(name_of(&module.ident));
            }
            _ => {}
        }
        syn::visit::visit_item(self, item);
    }

    fn visit_impl_item_type(&mut self, alias: &'a syn::ImplItemType) {
        self.add(&alias.ident, Meaning::Alias(&alias.ty));
        syn::visit::visit_impl_item_type(self, alias);
    }

    fn visit_trait_item_type(&mut self, associated: &'a syn::TraitItemType) {
        self.add(&associated.ident, Meaning::Bounded(&associated.bounds));
        syn::visit::visit_trait_item_type(self, associated);
    }
}

impl<'a> Items<'a> {
    fn add(&mut self, name: &syn::Ident, meaning: Meaning<'a>) {
        self.names.push((name_of(name), meaning));
    }

    /// Adds `name`, a type's with these fields.
    fn hold(&mut self, name: &syn::Ident, fields: impl IntoIterator<Item = &'a syn::Field>) {
        let types = fields
            .into_iter()
            .filter(|field| integrations::compiled(&field.attrs, Build::OutsideTests, self.taken))
            .map(|field| &field.ty)
            .collect();
        self.add(name, Meaning::Type(types));
    }
}

impl Names {
    /// Those of the crate whose files' syntax is `own`, which may use the
    /// crates whose files' syntax is `elsewhere`.
    pub(super) fn of<'a>(
        own: impl IntoIterator<Item = &'a syn::File>,
        elsewhere: impl IntoIterator<Item = &'a syn::File>,
        taken: &'a integrations::Taken,
    ) -> Self {
        let mut items = Items {
            names: Vec::new(),
            modules: BTreeSet::new(),
            taken,
        };
        // A file that its own `#![cfg]` leaves out holds nothing there.
        let compiled =
            |file: &&syn::File| integrations::compiled(&file.attrs, Build::OutsideTests, taken);
        for file in own.into_iter().filter(compiled) {
            items.visit_file(file);
        }
        let (own, modules) = (std::mem::take(&mut items.names), items.modules.clone());
        for file in elsewhere.into_iter().filter(compiled) {
            items.visit_file(file);
        }
        // The names that each mentions, in turn.
        let mentioned: Vec<(&str, BTreeSet<String>)> = own
            .iter()
            .chain(&items.names)
            .map(|(name, meaning)| (name.as_str(), meaning.mentions()))
            .collect();
        let leading = |starts: &dyn Fn(&str) -> bool| {
            let mut found: BTreeSet<String> = BTreeSet::new();
            loop {
                let before = found.len();
                for (name, mentioned) in &mentioned {
                    if mentioned
                        .iter()
                        .any(|name| starts(name) || holds(&found, name))
                    {
                        found.insert((*name).to_owned());
                    }
                }
                if found.len() == before {
                    return found;
                }
            }
        };
        let mut names = Self {
            actor: leading(&|name| name == ACTOR),
            later: leading(&later),
            authorizer: BTreeSet::new(),
            pointers: BTreeSet::new(),
            modules,
        };
        let mut meanings: BTreeMap<&str, Vec<&Meaning<'_>>> = BTreeMap::new();
        for (name, meaning) in &own {
            meanings.entry(name).or_default().push(meaning);
        }
        names.pointers = POINTERS
            .iter()
            .map(|(_, name)| *name)
            .chain(meanings.keys().copied())
            .filter(|name| {
                let all = meanings.get(name).map(Vec::as_slice).unwrap_or_default();
                all.iter()
                    .all(|meaning| matches!(meaning, Meaning::Use(path) if std(path)))
            })
            .map(str::to_owned)
            .collect();
        names.authorizer = names.authorizers(&meanings);
        names
    }

    /// The names that lead to the kernel's `Authorizer`, of those that stand
    /// for `meanings` in the crate: its own, and each that means it, but
    /// those that mean anything else somewhere.
    fn authorizers(&self, meanings: &BTreeMap<&str, Vec<&Meaning<'_>>>) -> BTreeSet<String> {
        let mut others: BTreeSet<&str> = BTreeSet::new();
        loop {
            let mut names = Self {
                pointers: self.pointers.clone(),
                modules: self.modules.clone(),
                ..Self::default()
            };
            if !others.contains(AUTHORIZER) {
                names.authorizer.insert(AUTHORIZER.to_owned());
            }
            loop {
                let more: Vec<String> = meanings
                    .iter()
                    .filter(|(name, meanings)| {
                        name.is_ascii()
                            && !others.contains(*name)
                            && !names.authorizer.contains(**name)
                            && meanings.iter().any(|meaning| names.means_it(meaning))
                    })
                    .map(|(name, _)| (*name).to_owned())
                    .collect();
                if more.is_empty() {
                    break;
                }
                names.authorizer.extend(more);
            }
            let before = others.len();
            others.extend(
                meanings
                    .iter()
                    .filter(|(name, meanings)| {
                        names.authorizer.contains(**name)
                            && !meanings.iter().all(|meaning| names.means_it(meaning))
                    })
                    .map(|(name, _)| *name),
            );
            if others.len() == before {
                return names.authorizer;
            }
        }
    }

    /// Whether `meaning` is the kernel's `Authorizer`, or a reference or a
    /// pointer to it.
    fn means_it(&self, meaning: &Meaning<'_>) -> bool {
        match meaning {
            Meaning::Use(path) => self.leads_to_the_authorizer(path),
            Meaning::Alias(ty) => self.is_the_authorizer(ty, &Parameters::default()),
            Meaning::Bounded(bounds) => bounds.iter().any(|bound| self.bounds_by_it(bound)),
            Meaning::Type(_) => false,
        }
    }

    /// Whether `path`, by its names, `::` first where it starts from the
    /// root, leads to the kernel's `Authorizer`: by a name of it, taken from
    /// the kernel, or from a module of the crate, not from another crate.
    pub(super) fn leads_to_the_authorizer(&self, path: &[String]) -> bool {
        let Some((last, qualifier)) = path.split_last() else {
            return false;
        };
        match qualifier {
            [] => self.authorizer.contains(last),
            [first, ..] if first == KERNEL => last == AUTHORIZER,
            [root, krate, ..] if root == "::" => krate == KERNEL && last == AUTHORIZER,
            [first, ..] => {
                self.authorizer.contains(last)
                    && (["crate", "self", "super"].contains(&first.as_str())
                        || self.modules.contains(first))
            }
        }
    }

    /// Whether `path` names the kernel's `Authorizer`, as `Authorizer` or
    /// `kernel::Authorizer` do.
    fn authorizes(&self, path: &syn::Path) -> bool {
        let names: Vec<String> = path
            .leading_colon
            .iter()
            .map(|_| "::".to_owned())
            .chain(path.segments.iter().map(|segment| name_of(&segment.ident)))
            .collect();
        self.leads_to_the_authorizer(&names)
    }

    fn bounds_by_it(&self, bound: &syn::TypeParamBound) -> bool {
        matches!(bound, syn::TypeParamBound::Trait(bound) if self.authorizes(&bound.path))
    }

    /// Whether `ty`, where `parameters` are in scope, is the kernel's
    /// `Authorizer`, `dyn Authorizer`, `impl Authorizer` or a parameter that
    /// it bounds, behind references and std's pointers, or an alias of one.
    pub(super) fn is_the_authorizer(&self, ty: &syn::Type, parameters: &Parameters) -> bool {
        // An alias has no type arguments that the check follows.
        let alias = plain(ty);
        match ty {
            syn::Type::Reference(ty) => self.is_the_authorizer(&ty.elem, parameters),
            syn::Type::Paren(ty) => self.is_the_authorizer(&ty.elem, parameters),
            syn::Type::TraitObject(ty) => ty.bounds.iter().any(|bound| self.bounds_by_it(bound)),
            syn::Type::ImplTrait(ty) => ty.bounds.iter().any(|bound| self.bounds_by_it(bound)),
            syn::Type::Path(ty) if ty.qself.is_none() => {
                let Some(last) = ty.path.segments.last() else {
                    return false;
                };
                let name = name_of(&last.ident);
                if let syn::PathArguments::AngleBracketed(arguments) = &last.arguments
                    && let Some(syn::GenericArgument::Type(inner)) = arguments
                        .args
                        .iter()
                        .find(|argument| !matches!(argument, syn::GenericArgument::Lifetime(_)))
                    && self.pointers.contains(&name)
                {
                    return self.is_the_authorizer(inner, parameters);
                }
                // A parameter hides any other type of its name.
                if ty.path.get_ident().is_some() && parameters.all.contains(&name) {
                    return parameters.authorizers.contains(&name);
                }
                alias && self.authorizes(&ty.path)
            }
            _ => false,
        }
    }

    /// The type parameters of `generics`, and which of them the kernel's
    /// `Authorizer` bounds, there or in a `where` clause.
    pub(super) fn parameters<'a>(
        &self,
        generics: impl IntoIterator<Item = &'a syn::Generics> + Clone,
    ) -> Parameters {
        Parameters {
            all: generics
                .clone()
                .into_iter()
                .flat_map(syn::Generics::type_params)
                .map(|parameter| name_of(&parameter.ident))
                .collect(),
            authorizers: bounded(generics, |bounds| {
                bounds.iter().any(|bound| self.bounds_by_it(bound))
            }),
        }
    }

    /// Whether the function whose signature is `sig` takes the caller's
    /// `Actor`: a type of its parameters names it, anywhere in it, or a
    /// generic parameter whose bounds do, as `&Actor`, `Option<&Actor>`,
    /// `impl AsRef<Actor>` and `A` where `A: AsRef<Actor>` do. In an `impl`
    /// or a trait, `around` gives its generics and the name of its type, of
    /// which `self` is a value.
    pub(super) fn takes_the_actor(
        &self,
        sig: &syn::Signature,
        around: Option<(&syn::Generics, &str)>,
    ) -> bool {
        let actor = |name: &str| name == ACTOR || holds(&self.actor, name);
        let generics = around.iter().map(|(generics, _)| *generics);
        let bounded = bounded(generics.chain([&sig.generics]), |bounds| {
            mentions(|visitor| visitor.visit_bounds(bounds))
                .iter()
                .any(|name| actor(name))
        });
        sig.inputs.iter().any(|input| match input {
            syn::FnArg::Receiver(_) => around.is_some_and(|(_, owner)| actor(owner)),
            syn::FnArg::Typed(typed) => mentions(|visitor| visitor.visit_type(&typed.ty))
                .iter()
                .any(|name| actor(name) || bounded.contains(name)),
        })
    }

    /// Whether the function whose signature is `sig` does its work later, as
    /// the ports that a use case reads or changes data through need it to:
    /// it is `async`, or returns a type that names a future or a stream.
    pub(super) fn answers_later(&self, sig: &syn::Signature) -> bool {
        sig.asyncness.is_some()
            || matches!(&sig.output, syn::ReturnType::Type(_, ty)
                if mentions(|visitor| visitor.visit_type(ty))
                    .iter()
                    .any(|name| later(name) || holds(&self.later, name)))
    }
}

/// Whether `name` is a future's or a stream's, as `Future`, `BoxFuture`
/// and `BoxStream` are.
fn later(name: &str) -> bool {
    name.ends_with("Future") || name.ends_with("Stream")
}

/// Whether `names` holds `name`, or may: rustc compares names after
/// Unicode's normalization, NFC, which the check does not do.
fn holds(names: &BTreeSet<String>, name: &str) -> bool {
    names.contains(name) || !name.is_ascii() && names.iter().any(|name| !name.is_ascii())
}

/// Whether `path`, a `use`'s, is that of one of std's pointers.
fn std(path: &[String]) -> bool {
    let path = path.strip_prefix(&["::".to_owned()]).unwrap_or(path);
    matches!(path, [krate, module, name]
        if ["std", "alloc"].contains(&krate.as_str())
            && POINTERS.contains(&(module.as_str(), name.as_str())))
}

/// The type parameters of `generics` whose bounds, or one of a `where`
/// clause on a type that names one, are as `holds` says, by the last name of
/// that type: `A` for `A: Trait`, `Caller` for `A::Caller: Trait`.
fn bounded<'a>(
    generics: impl IntoIterator<Item = &'a syn::Generics>,
    holds: impl Fn(&Bounds) -> bool,
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for generics in generics {
        for parameter in generics.type_params() {
            if holds(&parameter.bounds) {
                found.insert(name_of(&parameter.ident));
            }
        }
        for predicate in generics
            .where_clause
            .iter()
            .flat_map(|clause| &clause.predicates)
        {
            if let syn::WherePredicate::Type(predicate) = predicate
                && let syn::Type::Path(ty) = &predicate.bounded_ty
                && let Some(last) = ty.path.segments.last()
                && holds(&predicate.bounds)
            {
                found.insert(name_of(&last.ident));
            }
        }
    }
    found
}

/// The last name of each path in what `visit` visits, but in what a function
/// that it names takes, as `Fn(&Actor) -> bool` and `fn(&Actor)` do. A type
/// that a macro writes may be any.
fn mentions(visit: impl FnOnce(&mut Mentions)) -> BTreeSet<String> {
    let mut mentions = Mentions(BTreeSet::new());
    visit(&mut mentions);
    mentions.0
}

struct Mentions(BTreeSet<String>);

impl Mentions {
    fn visit_bounds(&mut self, bounds: &Bounds) {
        for bound in bounds {
            self.visit_type_param_bound(bound);
        }
    }
}

impl<'ast> Visit<'ast> for Mentions {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if let Some(last) = path.segments.last() {
            self.0.insert(name_of(&last.ident));
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_parenthesized_generic_arguments(
        &mut self,
        _: &'ast syn::ParenthesizedGenericArguments,
    ) {
    }

    fn visit_type_bare_fn(&mut self, _: &'ast syn::TypeBareFn) {}

    fn visit_type_macro(&mut self, _: &'ast syn::TypeMacro) {
        self.0.extend([ACTOR.to_owned(), "Future".to_owned()]);
    }
}
