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

use super::{AUTHORIZER, POINTERS, brought_in, item_attributes};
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
    /// Those that may lead to a trait or a function that gives it, as `trait
    /// Caller { fn actor(&self) -> &Actor; }` and `type Caller = dyn Fn() ->
    /// Actor;` do, or to a type that a method of its own gives it from, as
    /// `impl Session { fn actor(&self) -> Actor { … } }` does. A field of
    /// such a type does not make its struct one: a port that a use case holds
    /// may give an `Actor`.
    gives_it: BTreeSet<String>,
    /// Those that may lead to a future or a stream so, besides each that
    /// ends as `Future` or `Stream` does.
    later: BTreeSet<String>,
    /// Those that lead to the kernel's `Authorizer`, or to a reference or a
    /// pointer to it, and to nothing else.
    authorizer: BTreeSet<String>,
    /// Those that may lead to a trait of that name, in the crates that the
    /// crate may use too.
    may_be_it: BTreeSet<String>,
    /// Those of std's `Arc`, `Box` and `Rc`, and those that a `use` gives
    /// them, that nothing else has.
    pointers: BTreeSet<String>,
    /// Those that a `use` gives a module of another crate, and nothing else
    /// has, with the path of that: `sync` after `use std::sync;`.
    others: BTreeMap<String, Vec<String>>,
    /// Those of the crate's own modules, that no `use` gives to what another
    /// crate has.
    modules: BTreeSet<String>,
    /// Those that only structs, enums and unions of the workspace have.
    types: BTreeSet<String>,
    /// Those of `kernel`, `std` and `alloc` that the crate takes for its own,
    /// so that a path through one may lead elsewhere.
    own: BTreeSet<&'static str>,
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
    /// This type, by an alias with these generics.
    Alias(&'a syn::Type, &'a syn::Generics),
    /// A trait with these supertraits, or a trait's type with these bounds,
    /// and what the methods of the trait answer.
    Bounded(&'a Bounds, Vec<&'a syn::Type>),
    /// A struct, an enum or a union with fields of these types, among them
    /// the defaults of its parameters.
    Type(Vec<&'a syn::Type>),
    /// A type whose methods that take nothing but `self` answer these.
    Answers(Vec<&'a syn::Type>),
}

impl Meaning<'_> {
    /// The names that it mentions, by which it may lead to what they do.
    fn mentions(&self) -> BTreeSet<String> {
        match self {
            Self::Use(path) => path.last().cloned().into_iter().collect(),
            Self::Alias(ty, generics) => {
                let mut types = defaults(generics);
                types.push(ty);
                mentioned(&types)
            }
            Self::Bounded(bounds, _) => mentions(|visitor| visitor.visit_bounds(bounds)),
            Self::Type(types) => mentioned(types),
            Self::Answers(_) => BTreeSet::new(),
        }
    }

    /// Those that it mentions, and those that what it answers does: what the
    /// methods of a trait give, or a function that an alias or a bound names.
    fn answers(&self) -> BTreeSet<String> {
        match self {
            Self::Alias(ty, _) => answered(|visitor| visitor.visit_type(ty)),
            Self::Bounded(bounds, answers) => answered(|visitor| {
                visitor.visit_bounds(bounds);
                visitor.visit_types(answers);
            }),
            Self::Answers(answers) => answered(|visitor| visitor.visit_types(answers)),
            Self::Use(_) | Self::Type(_) => BTreeSet::new(),
        }
    }
}

/// The names that the items of a crate give, wherever they are, but in what
/// only a build with `test` compiles.
struct Items<'a> {
    names: Vec<(String, Meaning<'a>)>,
    /// What each type gives with the methods of an `impl` of it:
    /// [`Meaning::Answers`].
    impls: Vec<(&'a syn::Type, Meaning<'a>)>,
    /// What each glob `use` brings in the names of, by its path.
    globs: Vec<Vec<String>>,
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
                    if used.name == "*" {
                        self.globs.push(used.path);
                    } else {
                        self.names.push((used.name, Meaning::Use(used.path)));
                    }
                }
            }
            syn::Item::Type(alias) => {
                self.add(&alias.ident, Meaning::Alias(&alias.ty, &alias.generics));
            }
            syn::Item::Trait(definition) => {
                let answers = definition
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        syn::TraitItem::Fn(method) if self.compiles(&method.attrs) => {
                            answer(&method.sig)
                        }
                        _ => None,
                    })
                    .collect();
                let meaning = Meaning::Bounded(&definition.supertraits, answers);
                self.add(&definition.ident, meaning);
            }
            syn::Item::Struct(item) => self.hold(&item.ident, &item.generics, &item.fields),
            syn::Item::Enum(item) => {
                let variants = item.variants.iter();
                let fields = variants
                    .filter(|variant| self.compiles(&variant.attrs))
                    .flat_map(|variant| &variant.fields)
                    .collect::<Vec<_>>();
                self.hold(&item.ident, &item.generics, fields);
            }
            syn::Item::Union(item) => self.hold(&item.ident, &item.generics, &item.fields.named),
            syn::Item::Impl(block) => {
                let answers = block.items.iter().filter_map(|item| match item {
                    syn::ImplItem::Fn(method)
                        if self.compiles(&method.attrs)
                            && method.sig.inputs.len() == 1
                            && method.sig.receiver().is_some() =>
                    {
                        answer(&method.sig)
                    }
                    _ => None,
                });
                let answers = Meaning::Answers(answers.collect());
                self.impls.push((&block.self_ty, answers));
            }
            syn::Item::Mod(module) => {
                self.modules.insert(name_of(&module.ident));
            }
            syn::Item::ExternCrate(krate) => {
                let name = krate.rename.as_ref().map_or(&krate.ident, |(_, name)| name);
                let path = vec!["::".to_owned(), name_of(&krate.ident)];
                self.add(name, Meaning::Use(path));
            }
            _ => {}
        }
        syn::visit::visit_item(self, item);
    }

    fn visit_impl_item_type(&mut self, alias: &'a syn::ImplItemType) {
        self.add(&alias.ident, Meaning::Alias(&alias.ty, &alias.generics));
    }

    fn visit_trait_item_type(&mut self, associated: &'a syn::TraitItemType) {
        let meaning = Meaning::Bounded(&associated.bounds, Vec::new());
        self.add(&associated.ident, meaning);
    }
}

impl<'a> Items<'a> {
    fn compiles(&self, attrs: &[syn::Attribute]) -> bool {
        integrations::compiled(attrs, Build::OutsideTests, self.taken)
    }

    fn add(&mut self, name: &syn::Ident, meaning: Meaning<'a>) {
        self.names.push((name_of(name), meaning));
    }

    /// Adds `name`, a type's with these generics and fields.
    fn hold(
        &mut self,
        name: &syn::Ident,
        generics: &'a syn::Generics,
        fields: impl IntoIterator<Item = &'a syn::Field>,
    ) {
        let mut types = defaults(generics);
        types.extend(
            fields
                .into_iter()
                .filter(|field| self.compiles(&field.attrs))
                .map(|field| &field.ty),
        );
        self.add(name, Meaning::Type(types));
    }

    /// Adds what the items of `files` give, but for a file that its own
    /// `#![cfg]` leaves out.
    fn read(&mut self, files: impl IntoIterator<Item = &'a syn::File>) {
        for file in files {
            if self.compiles(&file.attrs) {
                self.visit_file(file);
            }
        }
    }
}

/// The type of what the function whose signature is `sig` answers.
fn answer(sig: &syn::Signature) -> Option<&syn::Type> {
    match &sig.output {
        syn::ReturnType::Type(_, ty) => Some(ty),
        syn::ReturnType::Default => None,
    }
}

/// The names of the type parameters of `generics`.
fn type_parameters<'a>(generics: impl IntoIterator<Item = &'a syn::Generics>) -> BTreeSet<String> {
    generics
        .into_iter()
        .flat_map(syn::Generics::type_params)
        .map(|parameter| name_of(&parameter.ident))
        .collect()
}

/// The types that the type parameters of `generics` default to.
fn defaults(generics: &syn::Generics) -> Vec<&syn::Type> {
    generics
        .type_params()
        .filter_map(|parameter| parameter.default.as_ref())
        .collect()
}

impl Names {
    /// Those of the crate whose files' syntax is `files`, which may use the
    /// crates of its module whose files' syntax is `beside`, and the kernel,
    /// whose files' syntax is `kernel`, and which takes `own` of the names of
    /// other crates for its own.
    pub(super) fn of<'a>(
        files: impl IntoIterator<Item = &'a syn::File>,
        beside: impl IntoIterator<Item = &'a syn::File>,
        kernel: impl IntoIterator<Item = &'a syn::File>,
        taken: &'a integrations::Taken,
        own: &BTreeSet<&'static str>,
    ) -> Self {
        let mut items = Items {
            names: Vec::new(),
            impls: Vec::new(),
            globs: Vec::new(),
            modules: BTreeSet::new(),
            taken,
        };
        items.read(files);
        let (modules, globs) = (items.modules.clone(), items.globs.clone());
        // A glob of another crate, such as the module's own domain, may bring
        // in any of its names, before which the module's own come, but the
        // check does not tell which.
        let from_elsewhere = globs.iter().any(|path| {
            path.iter()
                .find(|name| *name != "::")
                .is_some_and(|first| !inside(first) && !modules.contains(first) && first != KERNEL)
        });
        let mut named = items.names.len();
        items.read(beside);
        if from_elsewhere {
            named = items.names.len();
        }
        items.read(kernel);
        // Each name, with those that what it stands for mentions, and those
        // of them that are not a type with fields.
        let mentioned = |fields: bool| -> Vec<(&str, BTreeSet<String>)> {
            items
                .names
                .iter()
                .filter(|(_, meaning)| fields || !matches!(meaning, Meaning::Type(_)))
                .map(|(name, meaning)| (name.as_str(), meaning.mentions()))
                .collect()
        };
        let every = mentioned(true);
        let actor = leading(&every, |name| name == ACTOR);
        let answers_it = |meaning: &Meaning<'_>| {
            meaning
                .answers()
                .iter()
                .any(|name| name == ACTOR || holds(&actor, name))
        };
        // Those of the workspace's types, not `Option`, by what a `use` or an
        // alias calls them too.
        let declared: BTreeSet<&str> = items
            .names
            .iter()
            .filter(|(_, meaning)| match meaning {
                Meaning::Use(path) => !path
                    .iter()
                    .find(|name| *name != "::")
                    .is_some_and(|first| ["alloc", "core", "std"].contains(&first.as_str())),
                _ => true,
            })
            .map(|(name, _)| name.as_str())
            .collect();
        let mut gives_it: BTreeSet<String> = items
            .names
            .iter()
            .filter(|(_, meaning)| answers_it(meaning))
            .map(|(name, _)| name.clone())
            .collect();
        for (ty, _) in items
            .impls
            .iter()
            .filter(|(_, meaning)| answers_it(meaning))
        {
            let mut types = Outermost {
                declared: &declared,
                found: &mut gives_it,
            };
            types.visit_type(ty);
        }
        gives_it.extend(leading(&mentioned(false), |name| holds(&gives_it, name)));
        let mut names = Self {
            later: leading(&every, later),
            actor,
            gives_it,
            may_be_it: leading(&mentioned(false), |name| name == AUTHORIZER),
            authorizer: BTreeSet::new(),
            pointers: BTreeSet::new(),
            others: BTreeMap::new(),
            modules,
            types: BTreeSet::new(),
            own: own.clone(),
        };
        // A `use` that gives a name another meaning may give it an alias.
        let another: BTreeSet<&str> = items
            .names
            .iter()
            .filter(|(name, meaning)| match meaning {
                Meaning::Type(_) => false,
                Meaning::Use(path) => path.last() != Some(name),
                _ => true,
            })
            .map(|(name, _)| name.as_str())
            .collect();
        names.types = items
            .names
            .iter()
            .filter(|(name, meaning)| {
                matches!(meaning, Meaning::Type(_)) && !another.contains(name.as_str())
            })
            .map(|(name, _)| name.clone())
            .collect();
        let mut meanings: BTreeMap<&str, Vec<&Meaning<'_>>> = BTreeMap::new();
        for (name, meaning) in items.names.iter().take(named) {
            meanings.entry(name).or_default().push(meaning);
        }
        names.others = meanings
            .iter()
            .filter(|(name, _)| !names.modules.contains(**name))
            .filter_map(|(name, meanings)| {
                let mut paths = meanings.iter().map(|meaning| match meaning {
                    Meaning::Use(path) => Some(path),
                    _ => None,
                });
                let path = paths.next()??;
                paths
                    .all(|other| other == Some(path))
                    .then(|| ((*name).to_owned(), path.clone()))
            })
            .collect();
        // Each `use` may take a name from what another gives.
        loop {
            let elsewhere = |name: &String| {
                let all = meanings.get(name.as_str()).map(Vec::as_slice);
                all.unwrap_or_default().iter().any(|meaning| {
                    matches!(meaning, Meaning::Use(path) if path.first().is_some_and(|first| {
                        !inside(first) && !names.modules.contains(first)
                    }))
                })
            };
            let modules: BTreeSet<String> = names
                .modules
                .iter()
                .filter(|name| !elsewhere(name))
                .cloned()
                .collect();
            if modules.len() == names.modules.len() {
                break;
            }
            names.modules = modules;
        }
        let pointers = POINTERS.map(|(_, name)| name);
        names.find(
            &pointers,
            &meanings,
            |names| &mut names.pointers,
            |names, meaning| matches!(meaning, Meaning::Use(path) if names.points(path)),
        );
        names.find(
            &[AUTHORIZER],
            &meanings,
            |names| &mut names.authorizer,
            Self::means_it,
        );
        names
    }

    /// Whether `ty`, the type of an `impl` whose generics are `generics`, may
    /// be the kernel's `Authorizer`, or a pointer to it: by one of its type
    /// parameters, which may be any type, or by a name that may lead there,
    /// anywhere in it but in what a type of the workspace's own is given. That
    /// is no such pointer, whatever it holds, as `Retrying<T>`.
    pub(super) fn may_be_the_authorizer(&self, ty: &syn::Type, generics: &syn::Generics) -> bool {
        struct Leads<'a> {
            names: &'a Names,
            parameters: BTreeSet<String>,
            found: bool,
        }
        impl<'ast> Visit<'ast> for Leads<'_> {
            fn visit_path(&mut self, path: &'ast syn::Path) {
                let last = path.segments.last();
                let name = last.map_or(String::new(), |last| name_of(&last.ident));
                self.found |= self.parameters.contains(&name)
                    || name == AUTHORIZER
                    || holds(&self.names.may_be_it, &name);
                if !self.names.declares(&name) {
                    syn::visit::visit_path(self, path);
                }
            }
        }
        let mut leads = Leads {
            names: self,
            parameters: type_parameters([generics]),
            found: false,
        };
        leads.visit_type(ty);
        leads.found
    }

    /// Whether `name` is that of a struct, an enum or a union of the crate,
    /// or of a crate of the workspace that it may use, and of nothing else.
    pub(super) fn declares(&self, name: &str) -> bool {
        self.types.contains(name)
    }

    /// Keeps in `kept` the names that lead to what `own`, the names that it has
    /// elsewhere, do, of those that stand for `meanings` in the crate: its own,
    /// and each that means it, as `means` tells by those found before, but
    /// those that mean anything else somewhere.
    fn find(
        &mut self,
        own: &[&str],
        meanings: &BTreeMap<&str, Vec<&Meaning<'_>>>,
        kept: fn(&mut Self) -> &mut BTreeSet<String>,
        means: fn(&Self, &Meaning<'_>) -> bool,
    ) {
        let mut others: BTreeSet<&str> = BTreeSet::new();
        loop {
            let own = own.iter().filter(|name| !others.contains(**name));
            *kept(self) = own.map(|name| (*name).to_owned()).collect();
            loop {
                let more: Vec<String> = meanings
                    .iter()
                    .filter(|(name, meanings)| {
                        name.is_ascii()
                            && !others.contains(*name)
                            && meanings.iter().any(|meaning| means(self, meaning))
                    })
                    .map(|(name, _)| (*name).to_owned())
                    .collect();
                let before = kept(self).len();
                kept(self).extend(more);
                if kept(self).len() == before {
                    break;
                }
            }
            let before = others.len();
            others.extend(
                meanings
                    .iter()
                    .filter(|(_, meanings)| !meanings.iter().all(|meaning| means(self, meaning)))
                    .map(|(name, _)| *name),
            );
            if others.len() == before {
                return;
            }
        }
    }

    /// Whether `meaning` is the kernel's `Authorizer`, or a reference or a
    /// pointer to it.
    fn means_it(&self, meaning: &Meaning<'_>) -> bool {
        match meaning {
            Meaning::Use(path) => self.leads_to_the_authorizer(path),
            Meaning::Alias(ty, generics) => {
                // Whatever bounds them: rustc does not hold an alias to those.
                let parameters = Parameters {
                    all: type_parameters([*generics]),
                    authorizers: BTreeSet::new(),
                };
                self.is_the_authorizer(ty, &parameters)
            }
            Meaning::Bounded(bounds, _) => bounds.iter().any(|bound| self.bounds_by_it(bound)),
            Meaning::Type(_) | Meaning::Answers(_) => false,
        }
    }

    /// Whether `path`, by its names, `::` first where it starts from the
    /// root, leads to the kernel's `Authorizer`: by a name of it, taken from
    /// the kernel, or from a module of the crate, not from another crate.
    pub(super) fn leads_to_the_authorizer(&self, path: &[String]) -> bool {
        let path = self.in_full(path);
        match path.strip_prefix(&["::".to_owned()]).unwrap_or(&path) {
            [krate, .., name] if krate == KERNEL && !self.own.contains(KERNEL) => {
                name == AUTHORIZER
            }
            _ => self
                .in_the_crate(&path)
                .is_some_and(|name| self.authorizer.contains(name)),
        }
    }

    /// `path`, with the path of the other crate's module that a `use` gives its
    /// first name, if one does: `std::sync::Arc` for `sync::Arc`, after `use
    /// std::sync;`.
    fn in_full(&self, path: &[String]) -> Vec<String> {
        match path {
            [first, rest @ ..] if !rest.is_empty() => {
                let module = self.others.get(first).map(Vec::as_slice);
                [module.unwrap_or(std::slice::from_ref(first)), rest].concat()
            }
            path => path.to_vec(),
        }
    }

    /// The last name of `path`, where it is alone, or leads there from a module
    /// of the crate.
    fn in_the_crate<'a>(&self, path: &'a [String]) -> Option<&'a String> {
        match path {
            [name] => Some(name),
            [first, .., name] if inside(first) || self.modules.contains(first) => Some(name),
            _ => None,
        }
    }

    /// Whether `bound` is the kernel's `Authorizer`, as `Authorizer` or
    /// `kernel::Authorizer`.
    fn bounds_by_it(&self, bound: &syn::TypeParamBound) -> bool {
        matches!(bound, syn::TypeParamBound::Trait(bound)
            if self.leads_to_the_authorizer(&names_of(&bound.path)))
    }

    /// Whether `path` leads to one of std's pointers, taken from std, or from a
    /// module of the crate, as a prelude's.
    fn points(&self, path: &[String]) -> bool {
        let path = self.in_full(path);
        match path.strip_prefix(&["::".to_owned()]).unwrap_or(&path) {
            [krate, module, name]
                if ["std", "alloc"].contains(&krate.as_str())
                    && !self.own.contains(krate.as_str()) =>
            {
                POINTERS.contains(&(module.as_str(), name.as_str()))
            }
            _ => self
                .in_the_crate(&path)
                .is_some_and(|name| self.pointers.contains(name)),
        }
    }

    /// Whether `ty`, where `parameters` are in scope, is the kernel's
    /// `Authorizer`, `dyn Authorizer`, `impl Authorizer` or a parameter that
    /// it bounds, behind references and std's pointers, or an alias of one.
    pub(super) fn is_the_authorizer(&self, ty: &syn::Type, parameters: &Parameters) -> bool {
        match self.pointee(ty) {
            syn::Type::TraitObject(ty) => ty.bounds.iter().any(|bound| self.bounds_by_it(bound)),
            syn::Type::ImplTrait(ty) => ty.bounds.iter().any(|bound| self.bounds_by_it(bound)),
            syn::Type::Path(ty) if ty.qself.is_none() => {
                let names = names_of(&ty.path);
                // A parameter hides any other type of its name.
                if let [name] = names.as_slice()
                    && parameters.all.contains(name)
                {
                    return parameters.authorizers.contains(name);
                }
                self.leads_to_the_authorizer(&names)
            }
            _ => false,
        }
    }

    /// What `ty` is, behind the references and std's pointers around it.
    pub(super) fn pointee<'a>(&self, ty: &'a syn::Type) -> &'a syn::Type {
        let inner = match ty {
            syn::Type::Reference(ty) => Some(&*ty.elem),
            syn::Type::Paren(ty) => Some(&*ty.elem),
            syn::Type::Path(ty) if ty.qself.is_none() && self.points(&names_of(&ty.path)) => {
                ty.path.segments.last().and_then(|last| {
                    let syn::PathArguments::AngleBracketed(arguments) = &last.arguments else {
                        return None;
                    };
                    arguments.args.iter().find_map(|argument| match argument {
                        syn::GenericArgument::Type(inner) => Some(inner),
                        _ => None,
                    })
                })
            }
            _ => None,
        };
        inner.map_or(ty, |inner| self.pointee(inner))
    }

    /// The type parameters of `generics`, and which of them the kernel's
    /// `Authorizer` bounds, there or in a `where` clause.
    pub(super) fn parameters<'a>(
        &self,
        generics: impl IntoIterator<Item = &'a syn::Generics> + Clone,
    ) -> Parameters {
        Parameters {
            all: type_parameters(generics.clone()),
            // A parameter's alone, not that of a type that names it.
            authorizers: bounded(generics, name_alone, |bounds| {
                bounds.iter().any(|bound| self.bounds_by_it(bound))
            }),
        }
    }

    /// Whether the function whose signature is `sig` takes the caller's
    /// `Actor`: a type of its parameters names it, anywhere in it, a trait
    /// that gives it, or a generic parameter whose bounds do, as `&Actor`,
    /// `Option<&Actor>`, `impl AsRef<Actor>`, `&impl Caller` after `trait
    /// Caller { fn actor(&self) -> &Actor; }` and `A` where `A: AsRef<Actor>`
    /// do. In an `impl` or a trait, `around` gives its generics and the names
    /// that its type mentions, of which `self` is a value: those of
    /// `Request<Actor>`, or the trait's own.
    pub(super) fn takes_the_actor(
        &self,
        sig: &syn::Signature,
        around: Option<(&syn::Generics, &BTreeSet<String>)>,
    ) -> bool {
        let leads = |name: &String| {
            name == ACTOR || holds(&self.actor, name) || holds(&self.gives_it, name)
        };
        let generics = around.iter().map(|(generics, _)| *generics);
        let bounded = bounded(generics.chain([&sig.generics]), of_type, |bounds| {
            answered(|visitor| visitor.visit_bounds(bounds))
                .iter()
                .any(leads)
        });
        let takes = |names: &BTreeSet<String>| {
            names
                .iter()
                .any(|name| leads(name) || bounded.contains(name))
        };
        let own = around.is_some_and(|(_, names)| takes(names));
        sig.inputs.iter().any(|input| match input {
            syn::FnArg::Receiver(_) => own,
            syn::FnArg::Typed(typed) => {
                let names = answered(|visitor| visitor.visit_type(&typed.ty));
                takes(&names) || own && names.contains("Self")
            }
        })
    }

    /// Whether the function whose signature is `sig` does its work later, as
    /// the ports that a use case reads or changes data through need it to:
    /// it is `async`, or returns a type that names a future or a stream.
    pub(super) fn answers_later(&self, sig: &syn::Signature) -> bool {
        sig.asyncness.is_some()
            || matches!(&sig.output, syn::ReturnType::Type(_, ty)
                if answered(|visitor| visitor.visit_type(ty))
                    .iter()
                    .any(|name| later(name) || holds(&self.later, name)))
    }
}

/// Those of `mentioned`, names with those that what they stand for mentions,
/// that lead to one that `starts` holds for, one after another.
fn leading(
    mentioned: &[(&str, BTreeSet<String>)],
    starts: impl Fn(&str) -> bool,
) -> BTreeSet<String> {
    let mut found: BTreeSet<String> = BTreeSet::new();
    loop {
        let before = found.len();
        for (name, mentioned) in mentioned {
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
}

/// Whether `name` is a future's or a stream's, as `Future`, `BoxFuture`
/// and `BoxStream` are.
pub(super) fn later(name: &str) -> bool {
    name.ends_with("Future") || name.ends_with("Stream")
}

/// Whether `names` holds `name`, or may: rustc compares names after
/// Unicode's normalization, NFC, which the check does not do.
fn holds(names: &BTreeSet<String>, name: &str) -> bool {
    names.contains(name) || !name.is_ascii() && names.iter().any(|name| !name.is_ascii())
}

/// Whether a path that starts with `name` stays inside its crate.
fn inside(name: &str) -> bool {
    ["crate", "self", "super"].contains(&name)
}

/// The names of `path`, `::` first where it starts from the root.
fn names_of(path: &syn::Path) -> Vec<String> {
    let root = path.leading_colon.iter().map(|_| "::".to_owned());
    root.chain(path.segments.iter().map(|segment| name_of(&segment.ident)))
        .collect()
}

/// The type parameters of `generics` whose bounds are as `holds` says, and
/// the names, as `names` gives them, of each type whose bounds in a `where`
/// clause are: `A` for `A: Trait`, `Caller` for `A::Caller: Trait`.
fn bounded<'a>(
    generics: impl IntoIterator<Item = &'a syn::Generics>,
    names: impl Fn(&syn::Type) -> BTreeSet<String>,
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
                && holds(&predicate.bounds)
            {
                found.extend(names(&predicate.bounded_ty));
            }
        }
    }
    found
}

/// The name of `ty`, where it is one alone, as a type parameter is.
fn name_alone(ty: &syn::Type) -> BTreeSet<String> {
    match ty {
        syn::Type::Path(ty) => ty.path.get_ident().map(name_of),
        _ => None,
    }
    .into_iter()
    .collect()
}

/// The last name of each path in what `visit` visits, but in a function that
/// it names, as `Fn(&Actor) -> bool` and `fn(&Actor)` do. A type that a macro
/// writes may be any.
fn mentions(visit: impl FnOnce(&mut Mentions)) -> BTreeSet<String> {
    let mut mentions = Mentions {
        names: BTreeSet::new(),
        answers: false,
    };
    visit(&mut mentions);
    mentions.names
}

/// Those that [`mentions`] gives, and those in what such a function answers,
/// as `Fn() -> Actor` does.
fn answered(visit: impl FnOnce(&mut Mentions)) -> BTreeSet<String> {
    mentions(|visitor| {
        visitor.answers = true;
        visit(visitor);
    })
}

/// Those that [`mentions`] gives of `types`.
fn mentioned(types: &[&syn::Type]) -> BTreeSet<String> {
    mentions(|visitor| visitor.visit_types(types))
}

/// Those that [`mentions`] gives of `ty`, as [`Names::takes_the_actor`] takes
/// those of the type of an `impl`.
pub(super) fn of_type(ty: &syn::Type) -> BTreeSet<String> {
    mentioned(&[ty])
}

/// Finds the types of the workspace, those that `declared` holds, that a type
/// is or, where another crate has it, is of: `Session` for `Session` and for
/// `Option<Session>`, but not `Order` for `Request<Order>`.
struct Outermost<'a> {
    declared: &'a BTreeSet<&'a str>,
    found: &'a mut BTreeSet<String>,
}

impl<'ast> Visit<'ast> for Outermost<'_> {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        match path.segments.last().map(|last| name_of(&last.ident)) {
            Some(name) if self.declared.contains(name.as_str()) => {
                self.found.insert(name);
            }
            _ => syn::visit::visit_path(self, path),
        }
    }
}

struct Mentions {
    names: BTreeSet<String>,
    /// Whether it takes those in what a function answers.
    answers: bool,
}

impl Mentions {
    fn visit_bounds(&mut self, bounds: &Bounds) {
        for bound in bounds {
            self.visit_type_param_bound(bound);
        }
    }

    fn visit_types(&mut self, types: &[&syn::Type]) {
        for ty in types {
            self.visit_type(ty);
        }
    }
}

impl<'ast> Visit<'ast> for Mentions {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if let Some(last) = path.segments.last() {
            self.names.insert(name_of(&last.ident));
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_parenthesized_generic_arguments(
        &mut self,
        function: &'ast syn::ParenthesizedGenericArguments,
    ) {
        if self.answers {
            self.visit_return_type(&function.output);
        }
    }

    fn visit_type_bare_fn(&mut self, function: &'ast syn::TypeBareFn) {
        if self.answers {
            self.visit_return_type(&function.output);
        }
    }

    fn visit_type_macro(&mut self, _: &'ast syn::TypeMacro) {
        self.names.extend([ACTOR.to_owned(), "Future".to_owned()]);
    }
}
