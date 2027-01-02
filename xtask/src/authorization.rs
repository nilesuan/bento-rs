//! Use cases authorize ([AGENTS.md rule 13](../../AGENTS.md#rules),
//! [ADR 0080](../../docs/adr/0080-check-that-use-cases-authorize.md)).
//!
//! An entry point of a use case is a function of a module's application crate
//! that takes the caller's `Actor`, that does its work later, as an `async fn`
//! and one that returns a future or a stream do, and that other crates can
//! call: one that is `pub`, a method of a trait that the crate implements, or
//! a default method of a `pub` trait of the crate. It takes the `Actor` where
//! the type of a parameter, or of its `self`, names it, as `Option<&Actor>`,
//! `impl AsRef<Actor>`, a type alias, a name that `use … as` gives it, a
//! struct with a field of it, and a trait or a type whose method gives it do
//! ([`Names`]). Each must ask its `Authorizer` with one of [`ASKS`], itself or
//! through a function of its crate that it calls, such as a method of its own
//! type or another use case that it holds in a field. Otherwise it is one of
//! the exceptions of [ADR 0033](../../docs/adr/0033-who-authorizes.md), and
//! says which in a comment on a line of its own above it: `// authorization:
//! <reason>`.
//!
//! The check reads syntax, as any build without `test` compiles the crate,
//! whatever features and target it has: it sees what a function calls, and of
//! a value only the type that is written for it. A call of one of [`ASKS`]
//! asks where its receiver is plainly the kernel's `Authorizer`
//! ([ADR 0120](../../docs/adr/0120-count-an-ask-only-when-its-answer-is-heeded.md)): a
//! parameter, a `let`, what a method of the caller's own gives, or a field
//! that the crate's types lead to from `self`, as `self.ports.authorizer`,
//! typed `Arc<dyn Authorizer>` or by another name of it; or where it is a
//! function of the trait, `Authorizer::authorize(…)`; or where it is what
//! [`FIRST`] gave, as `permissions` is after `let permissions =
//! self.authorizer.authorize_first(…).await?;`
//! ([ADR 0234](../../docs/adr/0234-read-the-callers-policies-once-for-a-list.md)).
//! On any other value, such as a payment gateway, it is a call as any is: a
//! method of the crate's own that is named so asks if it does. A call to a
//! function of the crate is followed where its path leads: `self.check(…)` and
//! `Self::check(…)` to the method of the caller's type,
//! `self.get_order.execute(…)` to the method of the type of that field,
//! `GetOrder::execute(…)` to the method of that type,
//! and `readable_file(…)` or `get_file::readable_file(…)` to the function of
//! the module that the path names, through `crate`, `self`, `super` and the
//! names that the caller's module brings in with `use`. Names are compared as
//! Rust compares them, an attribute's and a `cfg` option's too: `r#check` is
//! `check`, `#[r#cfg(test)]` is `#[cfg(test)]`, and `#[cfg(not(r#test))]` is
//! `#[cfg(not(test))]`. rustc compares names after Unicode's normalization,
//! NFC, which the check does not do: it takes the Kelvin sign, `\u{212a}`, for
//! `K`, as NFC does, in every name, a `cfg` option's and a module's too, but
//! follows no call by a name that is not all ASCII, nor through one, as
//! `che\u{301}ck(…)`, written with a combining accent, which calls what `let
//! ch\u{e9}ck = …;` binds. A type is known by its module as well as its name,
//! wherever its `impl` is and however a path or a `use` names it. Where a
//! call leads through it, a field or an `impl` typed by std's `Arc`, `Box` or
//! `Rc` is taken
//! for the type that it points to only where its path names std's: from the
//! root, `::std::sync::Arc<GetOrder>`, or by a name that a `use` of its module
//! brings in from `std::sync::Arc`, `std::rc::Rc` or `std::boxed::Box`, or
//! `alloc`'s, in every build without `test` that compiles the module, and
//! where the crate declares, brings in or names by `extern crate … as` no
//! `std` or `alloc` of its own. Any other is taken for the type that its path
//! names, as any type is, which a type alias or a `use` of another type may
//! be: `Arc<GetOrder>` without such a `use`; `std::sync::Arc<GetOrder>`, which
//! a module's own `std` would take, even one that a macro writes; and the
//! prelude's `Box`, written bare, before which a glob's or a macro's `Box`
//! comes, as one that a derive writes, which the check does not read. It takes
//! `std`, `core` and `alloc` for Rust's own crates, as it reads the crate's
//! source and not its manifest, where a dependency may be given one of those
//! names. A call it cannot follow, such as one through a local variable or
//! into another crate, does not ask. Nor does one whose answer the caller
//! plainly drops, as `let _ = …;`, a statement, `drop(…)` and `.ok();` do, or
//! drops with that of the `async` block around it, as `spawn(async move { …
//! });` does, a call of a function that returns nothing with more after it
//! too, and as a branch does from which a refusal may go on after no more than
//! a log, just as an allowed call does ([`Ways`]): `if let Err(refused) = … {
//! warn!(%refused); }`, and `if ….is_err() && !order.public { return Err(…);
//! }`, though not `if !order.public { …?; }`, which asks where the answer
//! decides. A function that ends with the refusal, as `?` does, is heeded by a
//! `?` in turn; one that does something else with it may answer a refusal that
//! is no error, such as the `false` of a `Result<bool, AppError>`, or, as `if
//! ….is_err() { return Ok(()); }` does, whatever else it asks, an `Ok(())`, and
//! a call of one that drops that, as `self.may_read(id).await?;` does, does not
//! ask either ([`Asks`]). An answer of the `Authorizer` that a function plainly
//! drops is a problem of its own, even beside one that it heeds, and in a
//! closure, in a log or under a `cfg` too ([`Code::dropped`]), and so is what
//! `authorize_first` gives to ask about the rest with. The check does not see
//! what else a use case does with the answer, what it asks, nor whether each
//! caller comes to the ask: its tests show that.
//!
//! It counts only what every build without `test` asks, and an ask only
//! through a call whose target it can show is the same in each of them. In a
//! function's body, a statement, an expression, a match arm or a field whose
//! `cfg` or `cfg_attr` may leave it out of one of those builds, as one on a
//! feature or the target can, is read as absent, and so are the items declared
//! in the body, such as a nested `fn`: their calls are their own. An item that
//! the built-in `#[test]` marks, itself or through a `cfg_attr`, written
//! `#[test]`, `#[r#test]` or as a path through a prelude of `core` or `std`,
//! as `#[core::prelude::v1::test]`, is in no build without `test`, as one
//! under `#[cfg(test)]`: no call is followed to it, and it is not checked.
//! Under a name that a `use` gives it, as `#[only_in_tests]` after `use
//! std::prelude::rust_2024::test as only_in_tests;`, it is read as another
//! attribute named `test` is, below: the check takes each name that a `use`
//! of the crate brings in, anywhere, for a path whose last name is `test`, or
//! one of those names, renamed or not, through a `use` of the crate's own
//! modules or a glob of one, for the built-in `#[test]`, and an attribute by
//! that last name, `#[only_in_tests]` or `#[shim::only_in_tests]`, for one
//! that may be it. It reads neither another crate nor what a macro writes:
//! an attribute that another crate's `use` names so, as `use
//! other::only_in_tests;` may, or that `#[macro_use] extern crate` loads, or
//! one that a `use` written by a macro renames, is read as any other
//! attribute.
//! Where the crate, anywhere, brings in a `test` by a `use` or loads macros by
//! `#[macro_use] extern crate`, rustc may read `#[test]` as another attribute,
//! and where it declares, brings in or names by `extern crate … as` a `core`
//! or a `std`, such a path: the check then takes none of them for the built-in
//! one. An item that another attribute whose last name is `test` marks, as
//! `#[tokio::test]` or `#[my_macros::test]` do, may be in a build without
//! `test`, whatever the attribute writes: it is read and checked, as an entry
//! point too, but no call to it counts, since no such build is known to have
//! it, and what it calls must be in each such build that compiles its module,
//! as for an item without the attribute, since any of them may have it; so for
//! the methods of an `impl` that such an attribute marks. It reads the
//! arguments of a macro of std's or the futures crates' that runs them in
//! every build ([`RUNS`]), where they parse as expressions. An ask in those of
//! another does not count: one in `debug_assert!(…)`, which a release build
//! skips, or in a log ([`LOGS`]), is dropped, and those of any other, as one
//! of the crate's own, the check does not read. Nor does one count in what
//! a `cfg!(…)` chooses, unless it chooses alike in every build without `test`,
//! one whose answer only some builds heed, as in `….is_err() && cfg!(…)`,
//! nor one in a closure, which runs only where something calls it.
//! A name that a local binding or an item of the body takes there, as a closure
//! does, is not followed to the module's function of that name, and after a
//! macro in a pattern, as `let bind!(check) = …;` or a parameter `bind!(check):
//! Check`, which may bind any name, no name is, to the end of the pattern's
//! scope; but one that a macro's statement in the body declares, as
//! `bind!(check);` may, is not seen as taken, and the call is followed to the
//! module's function, though Rust runs what the macro declared. Where a call
//! may lead to more than one function, as to a helper with a version for each
//! target, or to a field whose type a `cfg` chooses, it asks only if each of
//! them asks, and only where every build that may compile the caller, as the
//! `cfg`s and `cfg_attr`s of the caller and of the `impl` around it say, has
//! one of them, as rustc needs what a function calls only where it compiles the
//! function: a caller under `#[cfg(feature = "export")]` may call a helper
//! under it, and a `use`, a field or a type that the call goes through need be
//! there only where the caller may be. In such a build with none, the prelude,
//! a glob, a macro's item or a trait's method may answer it. A function or a
//! type that several `use`s lead to is one, and the `use`s of a name in a
//! module are followed once for each number of `use`s that led there, not once
//! for each way: a chain of modules that each bring a name in by several
//! `use`s, of which `cfg`s choose one, is read at once, as rustc reads it. A
//! call that something else may answer in some build of the caller does not
//! ask: one through a glob, a
//! type alias, a `use` or a re-export of another crate's, or a module that a
//! build may leave out or read from another file, but for the module that the
//! path is written in and those around it, which each build that compiles the
//! path has; a field or a method that the caller's module cannot name, which
//! Rust passes over for one that `Deref` or a trait gives; and a method that
//! only a trait gives, or one of an `impl` that names its type with type
//! arguments, even a generic use case's own `impl<R: Repository> GetOrder<R>`,
//! though each value of `Self` has its methods: the check does not compare the
//! type arguments of `impl`s. Nor does an `impl` that names its type without
//! them, `impl GetOrder`, give methods that every value of it has, unless the
//! check has read the type's declaration, a struct, an enum or a union of the
//! crate, and it has no type or const parameters, lifetimes aside, and unless
//! the `impl` has no `where` clause and no bounds: with `struct GetOrder<R =
//! PgOrders>`, `impl GetOrder` is `impl GetOrder<PgOrders>`, whose methods a
//! `GetOrder<R>` lacks, and in `impl<R> GetOrder<R>` a trait's method in scope
//! answers `self.check(…)`; `impl<'a> GetOrder where Rc<&'a ()>: Send` is for
//! no value, and the check does not read what a `where` clause or a bound
//! holds for. A path, `Self::check(…)` or `GetOrder::check(…)`, takes the
//! type's own first, but where the enum `GetOrder` has a variant `check`, in
//! any build without `test`, the path builds that variant instead, and does
//! not count. A method call reaches a method of the type's own before a
//! trait's only where it takes `self` as the call passes it: `self.check(…)`
//! in a `&self` method, a `check(&self)`, and `self.get_order.execute(…)`, an
//! `execute(self)` or `execute(&self)` of `get_order: GetOrder`, whatever the
//! caller takes. There, as for a path and through a reference to the type,
//! Rust runs it, whatever trait's method of its name the type has, and none
//! of those is a version of the call: a trait's `execute` that calls the
//! type's own, `self.execute(…)`, asks as that one does. Through a field
//! typed `GetOrder` whose own method takes `&self`, a trait's method in scope
//! that takes the field by value comes first even so: each such method of the
//! type's, and of the crate's traits that any type may have, of those that
//! the check reads, must ask too. Through an `Arc`, a `Box` or an `Rc`, a
//! trait's method that the pointer has comes first, and each method of that
//! name of the type's, of a pointer to it or of any type must ask. Where one
//! that comes first so may be that of a trait which the crate declares or
//! implements in a block, or which the kernel or the module's own `domain` or
//! `contracts` gives any type, or gives a body that an `impl` of the crate
//! leaves to it, the call does not ask; the traits of a crate outside the
//! workspace the check does not read. The check compares only the
//! receivers `self`, `&self` and `&mut self`: in a method that takes `self:
//! Arc<Self>`, `self: Box<Self>` or another type, no method call on `self`
//! counts, even to a method of the type's own that takes `self` so too, which
//! Rust runs first; `Self::check(self, …)` does. In an `impl` for a reference
//! or a pointer to the type, as `impl Queries for Arc<GetOrder>`, `Self` is
//! the pointer, which has none of the type's methods, and a trait's method
//! that the pointer has, as `impl<T> Check for T` gives one, answers
//! `self.check(…)` before the type's own: no call through `self` or `Self`
//! there counts, though `self.field` is still the type's field, and
//! `GetOrder::check(self, …)` takes the type's own first. An `impl` whose type
//! no path of the crate names, as `<T as Trait>::Type` does, has entry points,
//! but no call through its type asks. An exception is named only by a line
//! comment, as rustc reads one: never by text in a string or a character, nor
//! by a line of a block comment, even one that starts with `//`.
//!
//! It reads each module that a build without `test` compiles from the file
//! that rustc reads it from, named as rustc names it, `mod \u{212a}elvin;`
//! from Kelvin.rs: the first `#[path]` that it is given, in the order they are
//! written after `cfg_attr`s gave theirs, or its usual place, `x.rs` or
//! `x/mod.rs`, and in any build without `test`, each file that some such build
//! may read it from, and no other: not the stub for tests at the usual place
//! of `#[cfg_attr(not(test), path = "real.rs")] mod m;`. As rustc 1.97.0 and
//! 1.100.1 do, it joins a `#[path]` to the directory of the file that declares
//! the `mod`, or of the inline module around it, and an inline module's own
//! `#[path]` too: in a/b.rs, which rustc reads for the `mod b;` of a.rs, the
//! `mod inner;` of `#[path = "x"] mod inline { … }` is in a/x/inner.rs, and
//! that of `mod inline { … }` in a/b/inline/inner.rs, as b/ comes in only
//! before the first inline module without a `#[path]`, or a `mod` outside
//! them. Where such a build reads a module from a file that is not there, the
//! check refuses its `mod`, as rustc fails that build (E0583), and so it does
//! where its name, or that of an inline module whose directory holds it, is
//! not all ASCII: rustc names the file, or the directory, after the name's
//! NFC, which the check does not do, and where a `..` of the path that rustc
//! reads it from goes up out of a symbolic link, as `#[path =
//! "link/../real.rs"]` does where link is one: the OS, and so rustc, goes up
//! from the directory that the link leads to, which the check does not follow.
//! Which builds read a module from a place it tells from the `cfg`s and
//! `cfg_attr`s of the `mod` and of the modules and files around it, as it
//! tells which versions of a function a build has, below, and past ten options
//! it takes the place as read. Each inline module around a `mod` multiplies
//! the places that it may be read from by the directories that the inline
//! module's `cfg_attr`s may give it, and each `mod` on its way from the
//! crate's root by the places that its own may give it: past 1024 places, as
//! many as ten `cfg_attr`s on their own options give, the check tries none,
//! and refuses the `mod`, as it cannot tell which file a build reads. A chain
//! of files that each choose the next with two `cfg_attr`s, and so three
//! places, the usual one too, is refused at its seventh `mod`, at once. It
//! reads a `cfg` as rustc 1.97.0 does, one predicate and a comma after it or
//! none, `cfg(not(test),)` as `cfg(not(test))`, and refuses a `mod` under one
//! that it cannot read, which rustc refuses, as `cfg()` or `cfg(a, b)`, on the
//! `mod`, on an inline module around it, or as its file's own `#![cfg]`: it
//! cannot tell whether a build compiles the module. It parses each file once,
//! and reads it once for each module that it may be and each way down to it:
//! where modules beside each other may be read from the same files, each of
//! which declares more, the ways multiply, and past 1024 files and `mod`s
//! read again, it reads no more, and refuses each `mod` that it has yet to
//! read, at once.
//!
//! It reads the items of each module that a build without `test` compiles,
//! at the module's top level and in the modules declared inline there:
//! functions, `impl`s, traits, structs, enums, unions, type aliases, `use`s
//! and `mod`s. Where another item may hold an entry point, the check refuses
//! it, unless a comment above it gives the reason as an exception's does
//! ([`unread`]): an `impl` or a trait declared in a block, such as a
//! function's body or the value of a `const`, as in `const _: () = { … };`,
//! with a method that would be one at the top level, and a call of a macro,
//! `m!(…)`, in a module, an `impl` or a trait, or as a statement of what a
//! `const` or a `static` is made with, which may write any item. It does not
//! see what a derive or an attribute writes, nor what a macro called in a
//! function's body or as an expression does.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use syn::visit::Visit;

use crate::{
    architecture::{file_name, modules_in},
    integrations::{self, Build, Condition, name_of, one_always, one_always_within},
};

mod names;
mod unread;

use names::Names;
use unread::{Unread, Unseen, What};

/// The methods of `kernel::Authorizer` that refuse a caller whom no policy
/// allows. `decide` only answers, and so does not count.
pub const ASKS: [&str; 5] = [
    "authorize",
    FIRST,
    "authorize_each",
    "authorize_or_hide",
    "authorize_or_hide_unless_readable",
];

/// The one of them that gives an allowed caller's use case what asks about the
/// requests that follow from the first, `kernel::Permissions`.
const FIRST: &str = "authorize_first";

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
/// `Authorizer` nor names its exception, for each ask whose answer a function
/// drops, for each file of the crate that does not parse, and for each module
/// that a build without `test` compiles from a file that is not there, or that
/// the check cannot name; each says how to fix it.
pub fn check(root: &Path) -> Result<Vec<String>, String> {
    check_with(root, &|_| Ok(None))
}

/// What [`check`] does, in a workspace that may lack some of the crates that
/// its application crates use: the kernel, in a project that takes Bento as
/// packages, and the crates of a module of Bento's of which it has taken over
/// a part (ADR 0200). `outside` says where a package from elsewhere is.
pub(crate) fn check_with(
    root: &Path,
    outside: &dyn Fn(&str) -> Result<Option<PathBuf>, String>,
) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let modules = modules_in(root)?;
    if modules.is_empty() {
        return Ok(problems);
    }
    let kernel = unread::kernel(root, outside)?;
    for module in modules {
        let module = Path::new("modules").join(file_name(&module));
        let application = module.join("application");
        let (lib, manifest) = (library(root, &application), application.join("Cargo.toml"));
        if root.join(&lib).is_file() {
            let beside = unread::beside(root, &module, outside)?;
            problems.extend(check_crate(root, &lib, &beside, &kernel));
        } else if root.join(&manifest).is_file() {
            problems.push(format!(
                "{manifest}: the crate's library, {lib}, is not there, so the check that use \
                 cases ask their Authorizer cannot read it (AGENTS.md rule 13). Add the file, or \
                 give `[lib]` the `path` of the one that is the library.",
                manifest = manifest.display(),
                lib = lib.display(),
            ));
        }
    }
    Ok(problems)
}

/// Where the library of the crate in the folder `krate`, relative to `root`,
/// is: where its Cargo.toml says, or its usual place.
fn library(root: &Path, krate: &Path) -> PathBuf {
    let manifest = fs::read_to_string(root.join(krate).join("Cargo.toml")).unwrap_or_default();
    krate.join(library_path(&manifest).unwrap_or("src/lib.rs"))
}

/// The `path` that the `[lib]` of `manifest`, a crate's Cargo.toml, gives
/// its library, if it gives one.
fn library_path(manifest: &str) -> Option<&str> {
    let mut lines = manifest
        .lines()
        .map(str::trim)
        .skip_while(|line| line.split('#').next().map(str::trim) != Some("[lib]"))
        .skip(1)
        .take_while(|line| !line.starts_with('['));
    lines.find_map(|line| {
        let (key, value) = line.split_once('=')?;
        let value = value.trim();
        let quote = value
            .chars()
            .next()
            .filter(|quote| "\"'".contains(*quote))?;
        (key.trim() == "path")
            .then(|| value.trim_start_matches(quote).split(quote).next())
            .flatten()
    })
}

/// The problems of the crate whose library starts at `lib`, relative to
/// `root`, read as any build without `test` compiles it, with `beside` and
/// `kernel` the syntax of the files of the crates with a role that it may
/// use: those of its module, and the kernel.
fn check_crate(root: &Path, lib: &Path, beside: &[syn::File], kernel: &[syn::File]) -> Vec<String> {
    let build = Build::OutsideTests;
    let read = |path: &Path| fs::read_to_string(root.join(path)).ok();
    let declared = integrations::declared(lib, build, integrations::Disk(root));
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
    for missing in &declared.missing {
        let file = missing.file.display();
        let (line, module) = (missing.line, &missing.module);
        problems.push(if missing.linked {
            let looked: Vec<String> = missing
                .looked
                .iter()
                .map(|file| file.display().to_string())
                .collect();
            format!(
                "{file}:{line}: the check that use cases ask their Authorizer cannot tell which \
                 file rustc reads the module `{module}` from, so it cannot read the use cases in \
                 it: rustc reads it from {looked}, whose `..` goes up out of a symbolic link, and \
                 the OS, and so rustc, goes up from the directory that the link leads to, which \
                 the check does not follow. Write the `#[path]` of the module, and those of the \
                 inline modules around it, without a `..` after a symbolic link.",
                looked = looked.join(" or "),
            )
        } else if missing.many {
            format!(
                "{file}:{line}: the check that use cases ask their Authorizer cannot tell which \
                 file rustc reads the module `{module}` from, so it cannot read the use cases in \
                 it: the `cfg_attr`s of the module, of the inline modules around it and of the \
                 `mod`s on its way from the crate's root may give it more than {places} places, \
                 of which the check tries none, as each of them multiplies the places of the \
                 modules inside it. Give them fewer `#[cfg_attr(…, path = …)]`s, or declare the \
                 module outside the inline modules.",
                places = integrations::PLACES,
            )
        } else if missing.stopped {
            format!(
                "{file}:{line}: the check that use cases ask their Authorizer does not read the \
                 module `{module}`, nor the use cases in it: it reads a file once for each module \
                 that it may be and each way down to it that the `cfg_attr`s of the `mod`s on its \
                 way may give, and stops past {reads} files and `mod`s read again, as modules \
                 beside each other here may be read from the same files, each of which declares \
                 more, so that the ways multiply. Give the `mod`s fewer `#[cfg_attr(…, path = \
                 …)]`s, or modules that do not share their files.",
                reads = integrations::READS,
            )
        } else if missing.unread {
            format!(
                "{file}:{line}: the check that use cases ask their Authorizer cannot read a `cfg` or \
                 a `cfg_attr` of the module `{module}`, of an inline module around it or of its \
                 file, so it cannot tell whether a build without `test` compiles the module, nor \
                 which file rustc reads it from, and it does not read the use cases in it. rustc \
                 1.97.0 reads a `cfg` as one predicate, with a comma after it or none: an option, \
                 such as `test` or `feature = \"x\"`, `true`, `false`, or `all`, `any` or `not` of \
                 others, and a `cfg_attr` as a predicate, a comma and the attributes that it gives, \
                 and it refuses any other, as `cfg()` or `cfg(a, b)`: write it so."
            )
        } else if missing.looked.is_empty() {
            format!(
                "{file}:{line}: the check that use cases ask their Authorizer cannot tell which \
                 file rustc reads the module `{module}` from, so it cannot read the use cases in \
                 it. rustc names a module's file, and the directory of an inline module's, after \
                 its name's normalization, NFC, which the check does not do, and the name of this \
                 module, or of an inline module around it, is not all ASCII. Name them in ASCII, \
                 or give the `mod`, or the inline module around it, a `#[path]`."
            )
        } else {
            let looked: Vec<String> = missing
                .looked
                .iter()
                .map(|file| file.display().to_string())
                .collect();
            format!(
                "{file}:{line}: the module `{module}` is not in {looked}, where a build without \
                 `test` that compiles it reads it from, so the check that use cases ask their \
                 Authorizer cannot read it. rustc fails such a build (E0583): add the file, give \
                 the `mod` a `#[path]` to the file that holds it, or a `cfg` that leaves it out \
                 of the builds that do not have it.",
                looked = looked.join(" or "),
            )
        });
    }
    let mut parsed = Vec::new();
    for file in declared
        .files
        .iter()
        .filter(|file| !declared.unread.contains(file))
    {
        let Some(text) = read(file) else { continue };
        let Ok(syntax) = syn::parse_file(&text) else {
            continue;
        };
        parsed.push((file, text, syntax));
    }
    let own = taken(parsed.iter().map(|(_, _, syntax)| syntax));
    let taken = integrations::Taken {
        test: own.contains("test"),
        prelude: own.contains("core") || own.contains("std"),
        tests: tests(parsed.iter().map(|(_, _, syntax)| syntax)),
    };
    let names = Names::of(
        parsed.iter().map(|(_, _, syntax)| syntax),
        beside,
        kernel,
        &taken,
        &own,
    );
    let mut traits = unread::traits(beside.iter().chain(kernel), &names, &taken);
    let mut code = Code {
        names,
        macros: Macros::of(parsed.iter().map(|(_, _, syntax)| syntax)),
        first: traits.to_any.iter().map(|(name, _)| name.clone()).collect(),
        given: std::mem::take(&mut traits.to_any),
        traits,
        taken,
        own,
        ..Code::default()
    };
    for (file, text, syntax) in &parsed {
        let file = *file;
        // A file that its own `#![cfg]` leaves out holds nothing there.
        if !integrations::compiled(&syntax.attrs, build, &code.taken) {
            continue;
        }
        let lines: Vec<&str> = text.lines().collect();
        let comments = comment_lines(text);
        // A file that two `mod`s bring in, as a `#[path]` can, is read as
        // each of those modules, where its paths may lead elsewhere.
        let modules = declared.modules.get(file).cloned().unwrap_or_default();
        for module in modules {
            // One that its file's `#![cfg]` may leave out may be another
            // crate's where it is.
            if !integrations::always_compiled(&syntax.attrs, &code.taken) {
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
    for unread in &code.unread {
        let place = format!("{}:{}", unread.file.display(), unread.line);
        let problem = match &unread.what {
            What::InABlock(name) => format!(
                "{place}: `{name}` takes the caller's `Actor` in a block, such as a function's \
                 body or the value of a `const`, where the check that use cases ask their \
                 Authorizer reads no item, so it cannot tell whether this one does (AGENTS.md \
                 rule 13). Declare it at the top level of its module, or, if it is one of the \
                 exceptions of ADR 0033, say which in a comment on a line of its own above it: \
                 `{EXCEPTION} <reason>`."
            ),
            What::ByAMacro(name) => format!(
                "{place}: `{name}!` may write an entry point of a use case, which the check that \
                 use cases ask their Authorizer cannot read, as it does not expand macros \
                 (AGENTS.md rule 13). Write out what it writes, or, if that holds no function \
                 that takes the caller's `Actor`, say so in a comment on a line of its own above \
                 it: `{EXCEPTION} <reason>`."
            ),
            What::InAFile(name) => format!(
                "{place}: the module `{name}` is declared in a block, such as a function's body \
                 or the value of a `const`, where the check that use cases ask their Authorizer \
                 reads no module's file, so it cannot tell whether one there does (AGENTS.md rule \
                 13). Declare it at the top level of its module, or, if its file holds no \
                 function that takes the caller's `Actor`, say so in a comment on a line of its \
                 own above it: `{EXCEPTION} <reason>`."
            ),
        };
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    }
    let dropped = code.dropped();
    for (function, line, lost) in &dropped {
        let (file, name) = (function.file.display(), function.name());
        let problem = match lost {
            Lost::Refusal => format!(
                "{file}:{line}: `{name}` drops what its `Authorizer` answers, so that it may go \
                 on where the caller is refused, whatever else it asks (AGENTS.md rule 13). Return \
                 the refusal, with `?`: `self.authorizer.authorize(actor, \
                 &ACTION.on(resource)).await?`. Ask only where the answer decides: `if \
                 !order.public {{ ….await?; }}`, not `if ….await.is_err() && !order.public {{ \
                 return Err(…); }}`."
            ),
            Lost::Permissions => format!(
                "{file}:{line}: `{name}` drops what `{FIRST}` gives, which asks about what the \
                 first request led to, so that it may return an item that a policy hides from its \
                 caller (AGENTS.md rule 13). Keep it, `let permissions = \
                 self.authorizer.{FIRST}(actor, &request).await?;`, and ask about each item \
                 before you return any, `permissions.authorize_each(&each).await?;`. Where there \
                 is nothing more to ask, call `authorize`."
            ),
        };
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    }
    for function in code.unauthorized() {
        // One that asks and drops the answer is told so above.
        let told = |(by, _, lost): &(&Function, usize, Lost)| {
            *lost == Lost::Refusal && std::ptr::eq(*by, function)
        };
        if dropped.iter().any(told) {
            continue;
        }
        let problem = format!(
            "{file}:{line}: `{name}` takes the caller's `Actor` but never asks its `Authorizer`. \
             A use case that reads or changes data asks before it returns or changes anything \
             (AGENTS.md rule 13): call `self.authorizer.authorize(actor, \
             &ACTION.on(resource)).await?`, or `authorize_or_hide`, \
             `authorize_or_hide_unless_readable`, `authorize_each` or `{FIRST}`, in it or in a \
             function of its crate that it calls, such as a method of its own or another use case \
             that it holds. Ask on what is plainly the kernel's `Authorizer`, a field or a parameter \
             typed `Arc<dyn Authorizer>` or `&dyn Authorizer` in a crate that gives that name to \
             nothing else, and pass its answer on, with `?`: `let _ = …;` and `.ok();` drop it, \
             `self.may_read(id).await?;` drops the `false` of a function that answers \
             `Result<bool, AppError>`, and `self.check(id).await?;` lets a refused caller on where \
             `check` answers one with an `Ok(())`. \
             Write that call plainly, where every build without `test` makes it: one in a \
             closure, in a macro such as `debug_assert!` or in what a `cfg!(…)` chooses, one \
             under a `cfg` or `cfg_attr` that a feature or the target decides, in a function \
             declared inside the use case, or through a name that a local binding takes, such \
             as a closure's, does not count, and nor does a call that may lead to a version \
             that does not ask, or that something else may answer in some build, as another \
             crate's function or a trait's method may: through a name that only a glob brings \
             in, a type alias, a `use` or a re-export of another crate's, a module that some \
             builds leave out or move, a function or a method that some builds of the caller \
             lack, a field that the caller cannot name, which Rust passes over for one that \
             `Deref` gives, a method that the caller cannot name, that only a trait gives, that \
             a trait of the kernel or of the module's `domain` or `contracts` may answer first, \
             as one does `self.authorizer.authorize(…)` where it gives every type an `authorize`, \
             or whose `self` the call does not reach first, as `check(&mut self)` for `self.check(…)` in a `&self` \
             method, or for `self.get_order.check(…)` on a field typed `GetOrder`, whatever the \
             caller takes, or a type that the check cannot name. A caller that an attribute \
             named `test` marks, other than the built-in `#[test]`, as `#[tokio::test]` does, or \
             whose `impl` one marks, may be in any build without `test`, so what it calls must \
             be in each. Nor does a call by a name that \
             is not all ASCII, or through one: rustc compares names after Unicode's \
             normalization, NFC, which the check does not, so it cannot tell which binding or \
             item such a name is. Nor does a method of an `impl` \
             that names its type with type arguments, as `impl<R: OrderRepository> GetOrder<R>` \
             does, even the use case's own, called as `self.check(…)` or `Self::check(…)`, nor \
             `impl GetOrder`'s, where `struct GetOrder<R = PgOrders>` makes it `impl \
             GetOrder<PgOrders>`, nor one of an `impl` with a `where` clause or bounds, as \
             `impl<'a> GetOrder where Rc<&'a ()>: Send`, which may hold for no value: the check \
             does not compare the type arguments of `impl`s, nor read what a `where` clause or \
             a bound holds for, and a method of `impl GetOrder<u8>` is not every value's. Nor \
             does a call through \
             `self` or `Self` in an `impl` for a reference or a pointer to the type, as `impl \
             Queries for Arc<GetOrder>`: `Self` is the pointer, and a trait's method that the \
             pointer has, as `impl<T> Check for T` gives one, comes before the type's own; call \
             it there by the type's name, `GetOrder::check(self, …)`. Nor does a path, \
             `Self::check(…)` or `GetOrder::check(…)`, where the enum `GetOrder` has a variant \
             `check`, which the path builds instead. And a method call on \
             `self` counts only in a method that takes `self`, `&self` or `&mut self`, the \
             receivers that the check compares: in one that takes `self: Arc<Self>` or `self: \
             Box<Self>`, `self.check(…)` does not count, even where `check` takes `self` so too \
             and Rust runs it first; write `Self::check(self, …)` there. Instead, call the \
             function by its path from `crate`, where it is defined, or a method that its \
             type's own `impl` gives in every build, one that names the type without type \
             arguments, a `where` clause or bounds, where the type is a struct, an enum or a \
             union declared without type or const parameters, lifetimes aside, and that takes \
             `self`, `&self` or `&mut self` as the caller does, for a call on `self`, or as the \
             field passes it, for a call through a field that the caller can name: `self` or \
             `&self` on a field typed `GetOrder`, even where the caller takes `&mut self`, \
             `&self` on a `&GetOrder` or an `Arc<GetOrder>`, and `&mut self` on a `&mut \
             GetOrder`, which Rust runs whatever trait's method of its name the type has, but \
             for one that takes a field typed \
             `GetOrder` by value, before its `&self`, and one that an `Arc` has; or ask in the \
             use case itself. An `Arc`, a `Box` or an `Rc` counts only as std's, written from the root, \
             `::std::sync::Arc<GetOrder>`, or after a `use` of it that every build has, as \
             `use std::sync::Arc;`, the prelude's `Box` too: `use std::boxed::Box;`. \
             A generic use case, even one whose parameters all have defaults, asks in itself, \
             or calls a function of its module that takes the authorizer, by its path from \
             `crate`: `crate::get_order::check(self.authorizer.as_ref(), actor).await?`. If it \
             is one of the exceptions of ADR 0033, an identity flow that proves who the caller \
             is or a use case that only the system or a bridge calls, say which in a comment on \
             a line of its own above it: `{EXCEPTION} <reason>`.",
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
    /// Each declaration of each field of a struct, a union or an enum's
    /// variant that a build without `test` may compile, by the type, its
    /// module's names then its own, and by the field's name, after its
    /// variant's if it has one, `Live::authorizer`, as `#[cfg(not(test))]`
    /// and `#[cfg(test)]` give two.
    fields: BTreeMap<(Vec<String>, String), Vec<Field>>,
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
    /// The names of the variants of each enum, by its module's names then
    /// its own: each that a build without `test` may compile, in any of its
    /// declarations.
    variants: BTreeMap<Vec<String>, BTreeSet<String>>,
    /// What the `use`s of each module bring in, by the module's names.
    uses: BTreeMap<Vec<String>, Vec<Use>>,
    /// Which of the names that lead to the built-in `#[test]` the crate
    /// takes for its own, so that an attribute of that name may leave its
    /// item in every build.
    taken: integrations::Taken,
    /// Which of `test`, `core`, `std`, `alloc` and `kernel` the crate takes
    /// for its own ([`taken`]), so that a path through one may lead elsewhere
    /// than to Rust's own, or the kernel's.
    own: BTreeSet<&'static str>,
    /// What [`Self::bare`] and [`Self::type_in`] found, once the crate is
    /// read.
    followed: RefCell<Followed>,
    /// The names that lead to the caller's `Actor`, to the kernel's
    /// `Authorizer` and to a future.
    names: Names,
    /// The names of the macros that the crate declares, or renames.
    macros: Macros,
    /// The traits of the other crates of the workspace that the crate may
    /// use.
    traits: unread::Traits,
    /// The methods that one of those, or a trait that a block declares or
    /// implements, may give a type of the crate, before the type's own.
    given: BTreeSet<unread::OfATrait>,
    /// The names of the methods that an `impl` of a trait may give a pointer
    /// to the kernel's `Authorizer`, as an `Arc<dyn Authorizer>` is, which
    /// come before the `Authorizer`'s own.
    first: BTreeSet<String>,
    /// The traits, by their names, that such an `impl` of the crate gives, of
    /// which the pointer has the methods with a body of the trait's too.
    over: BTreeSet<String>,
    /// The places that may hold an entry point that the check does not
    /// read.
    unread: Vec<Unread>,
}

/// What [`Code::bare`] and [`Code::type_in`] found for a module, a name and
/// a depth, each once: a module may lead to another by several `use`s of a
/// name, of which `cfg`s choose one, and a chain of such modules leads to
/// its last in as many ways as the product of theirs, `4^12` for four
/// `use`s in each of 12 modules.
#[derive(Debug, Default)]
struct Followed {
    functions: BTreeMap<Asked, Option<Vec<usize>>>,
    types: BTreeMap<Asked, Option<Vec<Vec<String>>>>,
}

/// A module, by its names from the crate's root, a name in it, how many
/// `use`s led there, and the builds that compile the caller, which alone
/// need what the name leads to.
type Asked = (Vec<String>, String, usize, Condition);

/// A path to a type, as a module writes it.
#[derive(Debug, Clone)]
struct Written {
    /// The module, by its names from the crate's root.
    module: Vec<String>,
    /// The path's names: `["GetOrder"]`, or `["crate", "orders",
    /// "GetOrder"]`.
    path: Vec<String>,
}

/// A declaration of a field of a struct.
#[derive(Debug)]
struct Field {
    /// The type that it names, as the struct's module writes it: `GetOrder`
    /// for `get_order: GetOrder`, or for `Arc<GetOrder>`, and `None` for a
    /// type that the check does not follow, such as a trait object or a
    /// generic parameter of the struct.
    written: Option<Written>,
    /// The same, behind std's pointers by any name that the crate gives them,
    /// as `Box<Ports>` and `std::sync::Arc<Ports>`: where the field leads to
    /// the `Authorizer` by one of that type.
    behind: Option<Written>,
    /// How a method call on the field passes it to a method of that type,
    /// as [`passed`] gives it.
    passed: Passed,
    /// The builds without `test` that keep it, where they compile the
    /// struct's module: those that a call through it may reach it in
    /// ([`Condition::of`]).
    condition: Condition,
    /// The builds without `test` that may keep it, where they compile the
    /// struct's module: those that need its type ([`Condition::within`]).
    within: Condition,
    /// The module whose own code, and that of the modules inside it, may
    /// name it, as its visibility says: Rust passes over a field that the
    /// caller's module cannot name, and takes one of that name through
    /// `Deref`.
    seen: Vec<String>,
    /// Whether it is the kernel's `Authorizer`, as its type says
    /// ([`Names::is_the_authorizer`]).
    authorizer: bool,
}

/// A type, a trait or a type alias that a module declares.
#[derive(Debug)]
struct Type {
    name: String,
    declared: Declared,
    /// The builds without `test` that keep it, where they compile its
    /// module.
    condition: Condition,
}

/// What a declaration of a [`Type`] declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Declared {
    /// A struct, an enum or a union without type or const parameters,
    /// lifetimes aside, as `struct GetOrder`: an `impl` that names it
    /// without type arguments gives methods that every value of it has.
    Plain,
    /// A struct, an enum or a union with type or const parameters, as
    /// `struct GetOrder<R = PgOrders>`, of which `impl GetOrder` names one
    /// type alone, `GetOrder<PgOrders>`.
    Parameters,
    /// A trait.
    Trait,
    /// A type alias, which the check does not follow.
    Alias,
}

/// The type, or the trait, that a method belongs to, as the check knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Owner {
    /// Those of the crate that it may be, in one build or another, each by
    /// the names of its module from the crate's root, then its own.
    Known(Vec<Vec<String>>),
    /// One whose path the check cannot follow, such as a type that a macro
    /// declares or a type alias, by its last name: it may be any type of
    /// that name.
    Unknown(String),
    /// One that no path of the crate names, such as `<T as Trait>::Type`, a
    /// tuple or a generic parameter of its `impl`: it may be any type.
    Unnamed,
}

/// The type or the trait whose method a function is, as its `impl` or its
/// trait writes it.
#[derive(Debug, Clone)]
enum Of {
    /// By a path, as its module writes it: `["GetOrder"]`, or `["crate",
    /// "orders", "GetOrder"]`.
    Path(Vec<String>),
    /// By a reference or a pointer to the type that the path names, as
    /// `impl Queries for Arc<GetOrder>` or `&GetOrder` does. `Self` is the
    /// pointer, which has no method of the type's, and a trait's method that
    /// the pointer has, as `impl<T> Check for T` gives it, answers
    /// `self.check(…)` before the type's own: no call through `self` or
    /// `Self` there reaches a method of the type. `self.field` is still the
    /// type's field, through `Deref`.
    Pointer(Vec<String>),
    /// By no path of the crate, as [`Owner::Unnamed`]; with the name that a
    /// message gives it.
    Unnamed(String),
}

impl Of {
    /// Its last name.
    fn name(&self) -> Option<&str> {
        match self {
            Self::Path(path) | Self::Pointer(path) => path.last().map(String::as_str),
            Self::Unnamed(name) => Some(name),
        }
    }
}

/// A name that a `use` brings into its module, and the path it stands for,
/// as the `use` writes it: `readable_file` for
/// `crate::get_file::readable_file`. A glob, `use crate::lookup::*;`, brings
/// in `*`, for the module it names.
#[derive(Debug)]
struct Use {
    name: String,
    path: Vec<String>,
    /// The builds without `test` that compile it.
    condition: Condition,
}

/// How a module names std's `Arc`, `Box` and `Rc`, which the check sees
/// through to the type that they point to ([`type_path`]).
#[derive(Debug, Default)]
struct Pointers {
    /// The names that a `use` of the module brings in from one of them, in
    /// every build without `test` that compiles the module, as `Arc` after
    /// `use std::sync::Arc;` ([`Code::pointers`]).
    names: BTreeSet<String>,
    /// Those of `std` and `alloc` that are Rust's own: those that the crate
    /// does not take for its own ([`taken`]).
    crates: Vec<&'static str>,
}

/// std's pointers, by their module in `std` and in `alloc`, and their name.
const POINTERS: [(&str, &str); 3] = [("sync", "Arc"), ("rc", "Rc"), ("boxed", "Box")];

impl Pointers {
    /// Whether `names`, a path from a crate, as `["std", "sync", "Arc"]`,
    /// names one of std's pointers.
    fn std(&self, names: &[String]) -> bool {
        matches!(names, [krate, module, name]
            if self.crates.contains(&krate.as_str())
                && POINTERS.contains(&(module.as_str(), name.as_str())))
    }

    /// The type that `ty` points to, where `ty` is one of std's pointers:
    /// written from the root, as `::std::sync::Arc<GetOrder>`, or by a name
    /// that [`Self::names`] holds, as `Arc<GetOrder>` after `use
    /// std::sync::Arc;`. Not without the root's `::`, as
    /// `std::sync::Arc<GetOrder>`, nor the prelude's `Box`, written bare:
    /// a module's own `std` or `Box` comes before Rust's there, even one
    /// that a macro writes, such as a derive, which the check does not read.
    fn pointee<'a>(&self, ty: &'a syn::TypePath) -> Option<&'a syn::Type> {
        if ty.qself.is_some()
            || ty
                .path
                .segments
                .iter()
                .rev()
                .skip(1)
                .any(|segment| !segment.arguments.is_none())
        {
            return None;
        }
        let last = ty.path.segments.last()?;
        let syn::PathArguments::AngleBracketed(arguments) = &last.arguments else {
            return None;
        };
        let Some(syn::GenericArgument::Type(inner)) = arguments.args.first() else {
            return None;
        };
        let names: Vec<String> = ty
            .path
            .segments
            .iter()
            .map(|segment| name_of(&segment.ident))
            .collect();
        let std = match names.as_slice() {
            [name] => ty.path.leading_colon.is_none() && self.names.contains(name),
            names => ty.path.leading_colon.is_some() && self.std(names),
        };
        std.then_some(inner)
    }
}

/// How Rust finds a function by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A function of a module, by a path to it.
    Free,
    /// A method of an `impl` of no trait that names its type without type
    /// arguments, a `where` clause or bounds ([`unbounded`]), `impl
    /// GetOrder`. Each value of the type has it, before any trait's of that
    /// name, only where the check has read the type's declaration and it has
    /// no type or const parameters ([`Code::every_value`]): with `struct
    /// GetOrder<R = PgOrders>`, `impl GetOrder` is `impl GetOrder<PgOrders>`,
    /// which a `GetOrder<R>` lacks.
    Inherent,
    /// One that a call may reach only where a trait's method does not come
    /// first: a method of a trait's `impl`, or one of an `impl` that names
    /// its type with type arguments, `impl Wrapper<u8>`, which another value
    /// of the type lacks, or that has a `where` clause or bounds, which may
    /// hold for no value.
    Other,
    /// A trait's default method, which an `impl` may replace, and which
    /// each type that implements the trait without replacing it has.
    Provided,
    /// A method that a trait declares without a body.
    Required,
}

/// How a method takes `self`, as its first parameter says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Receiver {
    /// `self`, `mut self` or `self: Self`.
    Value,
    /// `&self` or `self: &Self`.
    Shared,
    /// `&mut self` or `self: &mut Self`.
    Unique,
    /// Another type, such as `self: Box<Self>`.
    Other,
    /// None: a function of the type, which no method call reaches.
    Absent,
}

/// How a method call on a field passes it to a method of the type that
/// [`type_path`] gives, and which other methods of that name Rust may take
/// before that one, as its method probe does: at each step, from the field's
/// type through each `Deref`, by value, then by `&`, then by `&mut`, the
/// type's own methods before any trait's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Passed {
    /// The field is a value of the type, `get_order: GetOrder`: the type's
    /// own method that takes `self` comes before any other, and one that
    /// takes `&self` before any but a trait's that takes the field by value.
    Value,
    /// The field is a reference to the type, `&GetOrder` or `&mut
    /// GetOrder`: the type's own method that takes `self` as that reference
    /// passes it, `&self` or `&mut self`, comes before any other.
    Reference(Receiver),
    /// The field is one of std's pointers to the type, as `Arc<GetOrder>`
    /// ([`Pointers`]), or another type around it: the type's own method
    /// that takes `&self` comes after any of the pointer's, and any trait's
    /// that the pointer has, as `impl<T> Check for T` gives one.
    Pointer,
}

impl Passed {
    /// How the field takes `self`, for a method of the type's own that the
    /// call may reach before a trait's.
    fn takes(self) -> &'static [Receiver] {
        match self {
            Self::Value => &[Receiver::Value, Receiver::Shared],
            Self::Reference(Receiver::Unique) => &[Receiver::Unique],
            Self::Reference(_) | Self::Pointer => &[Receiver::Shared],
        }
    }
}

/// The methods of a name that a call of a type may reach, as
/// [`Code::methods`] finds them.
#[derive(Debug, Default)]
struct Methods {
    /// Those of the type's own that the call reaches before any trait's, of
    /// which every build without `test` that compiles the caller has one.
    own: Vec<usize>,
    /// The others of that name that the type, or an `impl` whose type the
    /// check cannot follow and has its last name, has: a trait's, or one
    /// that takes `self` otherwise than the call passes it. Rust reaches
    /// none before a method of `own` that takes `self` as the call passes
    /// it, but through a field, a trait's method that takes it by value
    /// comes before the type's own that takes it by reference.
    others: Vec<usize>,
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
    /// The type or the trait whose method it is, if it is one.
    owner: Option<Of>,
    name: String,
    kind: Kind,
    receiver: Receiver,
    /// Whether it is an entry point of a use case: a function that takes the
    /// caller's `Actor` ([`Names::takes_the_actor`]) and is `async` or
    /// returns a future ([`Names::answers_later`]), `pub`, a method of a
    /// trait, or a default method of a `pub` trait.
    entry: bool,
    /// The builds without `test` that keep it, where they compile its
    /// module: those that a call may reach it in. An attribute that may mark
    /// a test, as `#[tokio::test]` or `#[my_macros::test]`, leaves only
    /// those with `test` ([`Condition::of`]), so that no call to it counts.
    condition: Condition,
    /// The builds without `test` that may keep it, where they compile its
    /// module: those that need what it calls. Such an attribute leaves all
    /// of them, as it may give back the item it is given, but for the
    /// built-in `#[test]`, which leaves those with `test`
    /// ([`Condition::within`]).
    within: Condition,
    /// The module whose own code, and that of the modules inside it, may
    /// name it, as its visibility says: `[]`, the crate's root, for `pub`.
    seen: Vec<String>,
    /// Whether a comment names its exception.
    excepted: bool,
    /// Whether what it returns is the kernel's `Authorizer`.
    gives: bool,
    /// Whether what it returns holds nothing but the error that it may be
    /// ([`only_an_error`]).
    only_an_error: bool,
    /// Whether it returns nothing ([`answers_nothing`]).
    nothing: bool,
    /// The functions of its crate that it may call, and what else it asks
    /// on, with what it does with the answer.
    calls: Vec<(Call, Fate)>,
    /// Those of whose answer it plainly drops something, with the line of each.
    dropped: Vec<(Call, usize, Lost)>,
}

impl Function {
    /// Its name, after its type's if it is a method: `GetOrder::execute`.
    fn name(&self) -> String {
        match self.owner.as_ref().and_then(Of::name) {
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
    /// One of [`ASKS`] on a value of this origin, which asks where that is
    /// the kernel's `Authorizer`: a method call of this name, before which a
    /// trait's method of its name may come, or, where it is `None`, a call of
    /// the trait's own function, `Authorizer::authorize(…)`.
    Ask(Origin, Option<String>),
}

/// What a body plainly drops of an ask's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lost {
    /// The refusal, so that the body may go on where there is one.
    Refusal,
    /// What [`FIRST`] gives where there is none, so that the body asks nothing
    /// about what the first request led to.
    Permissions,
}

/// What a body does with a value that may be a refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fate {
    /// With the error that it may be.
    error: Heed,
    /// With what it holds otherwise, which may be a refusal too: `false`, as
    /// `self.may_read(id).await?;` drops it.
    other: Heed,
}

impl Fate {
    const DROPPED: Self = Self::of(Heed::Drops);
    const HEEDED: Self = Self::of(Heed::Heeds);
    /// The value is the body's own answer.
    const ANSWERED: Self = Self::of(Heed::Ends);
    /// The value is dropped at the end of a body that answers nothing, which
    /// is all the same where what is called answers nothing either.
    const DONE: Self = Self {
        error: Heed::Drops,
        other: Heed::Ends,
    };

    const fn of(heed: Heed) -> Self {
        Self {
            error: heed,
            other: heed,
        }
    }

    /// What it does with the value whatever it is.
    fn whole(self) -> Heed {
        self.error.min(self.other)
    }

    /// How a body asks that does this with the answer of a call which asks as
    /// `called` says. One whose own answer holds [`only_an_error`] has no other
    /// way to tell of a refusal, but where it plainly hides that.
    fn asks(self, called: Asks, only_an_error: bool) -> Asks {
        let heed = match called {
            Asks::Never => return Asks::Never,
            Asks::AndAnswers => self.whole(),
            Asks::AndFails => self.error,
        };
        match heed {
            Heed::Drops => Asks::Never,
            Heed::Ends => called,
            Heed::Heeds if only_an_error => Asks::AndFails,
            Heed::Heeds | Heed::Hides => Asks::AndAnswers,
        }
    }
}

/// What a body does with a part of such a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Heed {
    /// It drops it, so that it goes on where that is a refusal.
    Drops,
    /// It ends with an `Ok(…)` where that is a refusal, of which its caller
    /// then learns nothing.
    Hides,
    /// It looks at it, or gives it to a function.
    Heeds,
    /// It ends with it: its own answer is that, or it panics.
    Ends,
}

/// A name, a literal or an operator of what a branch of a body gives, by which
/// the check tells whether another gives the same.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Word {
    /// A name alone, which a pattern there may bind.
    Name(String),
    /// What a pattern gives such a name: the part of its value at this place.
    Part(String),
    /// Another, such as a field's or a method's name.
    Other(String),
}

/// Where the ways through a branch of a body come out: each that is so for
/// some way, whatever decides which of them the body takes.
#[derive(Debug, Clone, Default)]
struct Ways {
    /// It ends with an error, with which the body does this.
    fails: Option<Heed>,
    /// It comes to the branch's end after no more than a log, and gives this
    /// there, as [`spelled`] says: nothing, where the body drops what it gives.
    goes_on: BTreeSet<Vec<Word>>,
    /// It comes there after anything else.
    acts: bool,
    /// It goes elsewhere, as `return Ok(None)` and `continue` do.
    leaves: bool,
    /// It ends with an `Ok(…)`, of which nothing in the body learns.
    allows: bool,
}

impl Ways {
    /// One to the branch's end, after no more than a log.
    fn on() -> Self {
        Self {
            goes_on: BTreeSet::from([Vec::new()]),
            ..Self::default()
        }
    }

    /// One there after anything else.
    fn acting() -> Self {
        Self {
            acts: true,
            ..Self::default()
        }
    }

    /// One that ends with an error, with which the body does what `heed` says.
    fn failing(heed: Heed) -> Self {
        Self {
            fails: Some(heed),
            ..Self::default()
        }
    }

    /// Those of either of two branches.
    fn or(mut self, other: Self) -> Self {
        self.goes_on.extend(other.goes_on);
        Self {
            fails: self.fails.into_iter().chain(other.fails).min(),
            goes_on: self.goes_on,
            acts: self.acts || other.acts,
            leaves: self.leaves || other.leaves,
            allows: self.allows || other.allows,
        }
    }

    /// Those of this branch and, from its end, of `next`.
    fn then(self, next: Self) -> Self {
        let (goes_on, acts) = (!self.goes_on.is_empty(), self.acts);
        if !goes_on && !acts {
            return self;
        }
        // What does something that may fail may be what stops a refusal, as
        // `deny(refused)?; Ok(())` does.
        let stops = !goes_on && self.fails.is_some();
        let next = Self {
            acts: next.acts || acts && !next.goes_on.is_empty(),
            goes_on: if goes_on {
                next.goes_on
            } else {
                BTreeSet::new()
            },
            allows: next.allows && !stops,
            ..next
        };
        let before = Self {
            goes_on: BTreeSet::new(),
            acts: false,
            ..self
        };
        before.or(next)
    }

    /// These, to which the body comes only once it has asked again, where
    /// `asked` says so: an `Ok(…)` there answers that ask, not the refusal
    /// before it, as in `if a.is_ok() || b.is_ok() { return Ok(()); }`.
    fn after(self, asked: bool) -> Self {
        Self {
            allows: self.allows && !asked,
            ..self
        }
    }

    /// Those that a `return` takes with what these give.
    fn out(self) -> Self {
        Self {
            leaves: self.leaves || self.acts || !self.goes_on.is_empty(),
            goes_on: BTreeSet::new(),
            acts: false,
            ..self
        }
    }

    /// These, of a branch of a body that binds `names`: what one of those is
    /// in, no other branch gives.
    fn apart(mut self, names: &Scope) -> Self {
        let before = self.goes_on.len();
        self.goes_on.retain(|given| {
            !given.iter().any(|word| {
                matches!(word, Word::Name(name)
                    if names.takes(name) && !name.starts_with(char::is_uppercase))
            })
        });
        self.acts |= self.goes_on.len() < before;
        self
    }

    /// These, of `arm` of a `match`: a name that its pattern binds stands for
    /// the part of the value that it is at, which each arm may give, as
    /// `order` in `(_, order)`; what one that it binds elsewhere is in, no
    /// other arm gives.
    fn of(self, arm: &syn::Arm) -> Self {
        let mut places = BTreeMap::new();
        places_in(&arm.pat, "", &mut places);
        let mut own = bound_in(|bound| {
            if let Some((_, guard)) = &arm.guard {
                bound.visit_expr(guard);
            }
            bound.visit_expr(&arm.body);
        });
        own.bound_by_macro |= bound_in(|bound| bound.visit_pat(&arm.pat)).bound_by_macro;
        // One that a `|` binds in more than one place may be any of them.
        let several = places.iter().filter(|(_, places)| places.len() > 1);
        own.values.extend(several.map(|(name, _)| name.clone()));
        let mut ways = self.apart(&own);
        let stands_for = |word: Word| {
            let place = match &word {
                Word::Name(name) => places.get(name).and_then(BTreeSet::first),
                Word::Part(_) | Word::Other(_) => None,
            };
            place.cloned().map_or(word, Word::Part)
        };
        let given = ways.goes_on.into_iter();
        ways.goes_on = given
            .map(|words| words.into_iter().map(stands_for).collect())
            .collect();
        ways
    }

    /// What the body does with the error, where each way ends with one.
    fn only_fails(&self) -> Option<Heed> {
        self.fails
            .filter(|_| self.goes_on.is_empty() && !self.acts && !self.leaves)
    }

    /// Whether each comes to the branch's end after no more than a log, and
    /// gives there what the others do.
    fn alike(&self) -> bool {
        self.goes_on.len() == 1 && self.fails.is_none() && !self.acts && !self.leaves
    }

    /// Whether a value that takes these may go on after no more than a log,
    /// and give there what one that takes `others` does, which does no more
    /// either, unless it fails.
    fn goes_on_as(&self, others: &Self) -> bool {
        let given = |given| others.goes_on.iter().all(|other| other == given);
        !others.acts && !others.leaves && self.goes_on.iter().any(given)
    }

    /// What the body does with a value that takes these, where one that is no
    /// refusal takes `allowed`, if the check can tell the two apart, and if it
    /// `looks` at it.
    fn heed(&self, allowed: Option<&Self>, looks: bool) -> Heed {
        match (self.only_fails(), allowed) {
            (Some(heed), _) => heed,
            (None, Some(allowed)) if self.goes_on_as(allowed) => Heed::Drops,
            (None, _) if !looks => Heed::Drops,
            (None, Some(_)) if self.allows => Heed::Hides,
            (None, _) => Heed::Heeds,
        }
    }
}

/// Where a part of a branch of a body stands.
#[derive(Debug, Clone, Copy)]
struct Place<'a> {
    /// What the body does with what is given there, or `None` where what is
    /// around it in the branch looks at that.
    fate: Option<Fate>,
    /// Whether it is in a loop of the branch's own, in which a `break` and a
    /// `continue` stay.
    looped: bool,
    /// The name of the answer that the branch takes the whole of, `other` in
    /// `other => other?`, and whether that is an error.
    answer: Option<(&'a str, bool)>,
}

impl Place<'_> {
    /// Of what the branch looks at.
    const READ: Self = Self {
        fate: None,
        looped: false,
        answer: None,
    };

    /// Of a branch with whose value the body does `fate`.
    const fn of(fate: Fate) -> Self {
        Self {
            fate: Some(fate),
            ..Self::READ
        }
    }

    /// Of a part there with whose value the body does `fate`, if the branch
    /// does not look at it itself.
    const fn with(self, fate: Option<Fate>) -> Self {
        Self { fate, ..self }
    }

    /// Of the body of a loop there, which is the branch's own.
    const fn in_a_loop(self) -> Self {
        Self {
            fate: Some(Fate::DROPPED),
            looped: true,
            ..self
        }
    }

    /// Whether `expr`, if it is the answer that has a name there, itself or as
    /// a method hands it on, `other.map_err(hide)`, is an error.
    fn answers(self, expr: &syn::Expr) -> Option<bool> {
        match expr {
            syn::Expr::Paren(inner) => self.answers(&inner.expr),
            syn::Expr::MethodCall(call) if HANDS_ON.contains(&name_of(&call.method).as_str()) => {
                self.answers(&call.receiver)
            }
            syn::Expr::Path(path) => {
                let (name, error) = self.answer?;
                (name_of(path.path.get_ident()?) == name).then_some(error)
            }
            _ => None,
        }
    }

    /// Whether the body drops what is given there.
    fn drops(self) -> bool {
        self.fate.is_some_and(|fate| fate.whole() == Heed::Drops)
    }
}

/// Whether a function asks, and what its caller learns of a refusal by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Asks {
    /// It does not, as far as the check can tell.
    Never,
    /// It does something with the answer, so that its own may be anything
    /// where that is a refusal: `false`.
    AndAnswers,
    /// It ends with the refusal, as `?` does, so that its own is an error.
    AndFails,
}

/// Which builds without `test`, of those that compile a function, must have the
/// field that an ask of it goes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Builds {
    /// Each, for one that counts.
    Each,
    /// Some, for one whose answer the function drops: that may be under the
    /// field's own `cfg`.
    Some,
}

impl Builds {
    /// Whether they have one of the fields whose conditions are `each`, where
    /// `within` gives those that compile the function.
    fn have<'a>(self, each: impl Iterator<Item = &'a Condition>, within: &Condition) -> bool {
        match self {
            Self::Each => one_always_within(each, within),
            Self::Some => each.count() > 0,
        }
    }
}

/// Where a value that may be the kernel's `Authorizer` comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Origin {
    /// A parameter, or a `let`, of a type that is it, or what a function of
    /// the trait takes, `Authorizer::authorize(…)`.
    Typed,
    /// `self`, or the field that these names lead to from it, one after
    /// another, as `self.ports.authorizer` does, and `authorizer` after `let
    /// Self { authorizer, .. } = self;`.
    Own(Vec<String>),
    /// What that field gives a reference to, by `*`, `as_ref` and the like
    /// ([`SEES_THROUGH`]): itself, where it is the authorizer, but maybe a
    /// value of another type, whose fields the check does not tell.
    Behind(Vec<String>),
    /// What the method of this name gives, called on `self`:
    /// `self.authorizer()`.
    Given(String),
}

impl Origin {
    /// Where what a reference to it gives comes from.
    fn behind(self) -> Self {
        match self {
            Self::Own(fields) => Self::Behind(fields),
            other => other,
        }
    }
}

impl Code {
    /// Adds what `items` hold, from `source`, as `build` compiles them.
    fn read(&mut self, source: &Source<'_>, items: &[syn::Item], build: Build<'_>) {
        // What a name leads to may change with what is read.
        *self.followed.get_mut() = Followed::default();
        let pointers = self.pointers(items, build);
        self.modules.insert(source.module.clone());
        self.files
            .entry(source.module.clone())
            .or_default()
            .insert(source.file.to_path_buf());
        for item in items {
            if !matches!(item, syn::Item::Mod(_))
                && integrations::compiled(item_attributes(item), build, &self.taken)
            {
                let mut unseen = Unseen {
                    source,
                    names: &self.names,
                    taken: &self.taken,
                    macros: &self.macros,
                    traits: &self.traits,
                    in_a_body: false,
                    found: Vec::new(),
                    given: BTreeSet::new(),
                    first: BTreeSet::new(),
                    over: BTreeSet::new(),
                    declared: BTreeMap::new(),
                };
                unseen.visit_item(item);
                self.unread.extend(unseen.found);
                self.given.extend(unseen.given);
                self.first.extend(unseen.first);
                for name in unseen.over {
                    let of_a_block = unseen.declared.remove(&name);
                    self.first.extend(of_a_block.into_iter().flatten());
                    self.over.insert(name);
                }
            }
            match item {
                syn::Item::Fn(function)
                    if integrations::compiled(&function.attrs, build, &self.taken) =>
                {
                    let public = matches!(function.vis, syn::Visibility::Public(_));
                    let head = Head {
                        attrs: &function.attrs,
                        vis: &function.vis,
                        sig: &function.sig,
                        around: None,
                        condition: Condition::of(&function.attrs, &self.taken),
                        within: Condition::within(&function.attrs, &self.taken),
                        seen: seen(&function.vis, &source.module),
                        kind: Kind::Free,
                    };
                    self.add(source, None, public, &head, Some(&function.block));
                }
                syn::Item::Impl(block)
                    if integrations::compiled(&block.attrs, build, &self.taken) =>
                {
                    // An `impl` whose type the check cannot name still has
                    // entry points, though no call through its type asks;
                    // nor does one through `self` or `Self` in an `impl` for
                    // a pointer to the type.
                    let owner = match type_path(&block.self_ty, &pointers) {
                        Some(path) if generic(&block.generics, &path) => {
                            Of::Unnamed(label(&block.self_ty))
                        }
                        Some(path) if pointer(&block.self_ty, &pointers) => Of::Pointer(path),
                        Some(path) => Of::Path(path),
                        None => Of::Unnamed(label(&block.self_ty)),
                    };
                    let kind = if block.trait_.is_none()
                        && matches!(owner, Of::Path(_))
                        && plain(&block.self_ty)
                        && unbounded(&block.generics)
                    {
                        Kind::Inherent
                    } else {
                        Kind::Other
                    };
                    // Of those that another crate's trait gives a body, one
                    // that takes a value of the type, or whose type may be a
                    // pointer to it, may come before the type's own.
                    let points = self.may_point(&owner);
                    let left = self.traits.left_by(block, &self.taken);
                    if let Some(name) = unread::over_the_authorizer(block, &self.names) {
                        let methods = unread::of_an_impl(block, |attrs| {
                            integrations::compiled(attrs, build, &self.taken)
                        });
                        let names = methods.chain(left.iter().cloned()).map(|(name, _)| name);
                        self.first.extend(names);
                        self.over.insert(name);
                    }
                    self.given.extend(left.into_iter().filter(|(_, receiver)| {
                        points || matches!(receiver, Receiver::Value | Receiver::Other)
                    }));
                    let named = names::of_type(&block.self_ty);
                    let around = Condition::of(&block.attrs, &self.taken);
                    let around_within = Condition::within(&block.attrs, &self.taken);
                    for inner in &block.items {
                        let syn::ImplItem::Fn(method) = inner else {
                            continue;
                        };
                        if !integrations::compiled(&method.attrs, build, &self.taken) {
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
                            around: Some((&block.generics, &named)),
                            condition: around.and(&Condition::of(&method.attrs, &self.taken)),
                            within: around_within
                                .and(&Condition::within(&method.attrs, &self.taken)),
                            seen: if block.trait_.is_some() {
                                Vec::new()
                            } else {
                                seen(&method.vis, &source.module)
                            },
                            kind,
                        };
                        self.add(
                            source,
                            Some(owner.clone()),
                            public,
                            &head,
                            Some(&method.block),
                        );
                    }
                }
                syn::Item::Trait(definition)
                    if integrations::compiled(&definition.attrs, build, &self.taken) =>
                {
                    self.declare(
                        source,
                        &definition.ident,
                        Declared::Trait,
                        &definition.attrs,
                    );
                    // A default method of a `pub` trait can be called on
                    // each type that implements it and does not replace it.
                    let public = matches!(definition.vis, syn::Visibility::Public(_));
                    let inherited = syn::Visibility::Inherited;
                    let named = BTreeSet::from([name_of(&definition.ident)]);
                    let around = Condition::of(&definition.attrs, &self.taken);
                    let around_within = Condition::within(&definition.attrs, &self.taken);
                    for inner in &definition.items {
                        let syn::TraitItem::Fn(method) = inner else {
                            continue;
                        };
                        if !integrations::compiled(&method.attrs, build, &self.taken) {
                            continue;
                        }
                        let block = method.default.as_ref();
                        let head = Head {
                            attrs: &method.attrs,
                            vis: &inherited,
                            sig: &method.sig,
                            around: Some((&definition.generics, &named)),
                            condition: around.and(&Condition::of(&method.attrs, &self.taken)),
                            within: around_within
                                .and(&Condition::within(&method.attrs, &self.taken)),
                            seen: Vec::new(),
                            kind: if block.is_some() {
                                Kind::Provided
                            } else {
                                Kind::Required
                            },
                        };
                        let owner = Some(Of::Path(vec![name_of(&definition.ident)]));
                        self.add(source, owner, public && block.is_some(), &head, block);
                    }
                }
                syn::Item::Struct(structure)
                    if integrations::compiled(&structure.attrs, build, &self.taken) =>
                {
                    self.declare(
                        source,
                        &structure.ident,
                        declared(&structure.generics),
                        &structure.attrs,
                    );
                    let held = Held {
                        fields: structure.fields.iter().collect(),
                        vis: None,
                        generics: &structure.generics,
                        around: vec![&structure.attrs],
                    };
                    self.hold(source, &structure.ident, "", &held, &pointers, build);
                }
                syn::Item::Enum(enumeration)
                    if integrations::compiled(&enumeration.attrs, build, &self.taken) =>
                {
                    self.declare(
                        source,
                        &enumeration.ident,
                        declared(&enumeration.generics),
                        &enumeration.attrs,
                    );
                    let mut named = source.module.clone();
                    named.push(name_of(&enumeration.ident));
                    for variant in &enumeration.variants {
                        if integrations::compiled(&variant.attrs, build, &self.taken) {
                            self.variants
                                .entry(named.clone())
                                .or_default()
                                .insert(name_of(&variant.ident));
                            let held = Held {
                                fields: variant.fields.iter().collect(),
                                vis: Some(&enumeration.vis),
                                generics: &enumeration.generics,
                                around: vec![&enumeration.attrs, &variant.attrs],
                            };
                            let of = format!("{}::", name_of(&variant.ident));
                            self.hold(source, &enumeration.ident, &of, &held, &pointers, build);
                        }
                    }
                }
                syn::Item::Union(union)
                    if integrations::compiled(&union.attrs, build, &self.taken) =>
                {
                    self.declare(
                        source,
                        &union.ident,
                        declared(&union.generics),
                        &union.attrs,
                    );
                    let held = Held {
                        fields: union.fields.named.iter().collect(),
                        vis: None,
                        generics: &union.generics,
                        around: vec![&union.attrs],
                    };
                    self.hold(source, &union.ident, "", &held, &pointers, build);
                }
                syn::Item::Type(alias)
                    if integrations::compiled(&alias.attrs, build, &self.taken) =>
                {
                    self.declare(source, &alias.ident, Declared::Alias, &alias.attrs);
                }
                syn::Item::Use(used) if integrations::compiled(&used.attrs, build, &self.taken) => {
                    // `use ::other::f;` names another crate, which no module
                    // of this one is.
                    let mut prefix: Vec<String> =
                        used.leading_colon.iter().map(|_| "::".to_owned()).collect();
                    let uses = self.uses.entry(source.module.clone()).or_default();
                    let start = uses.len();
                    brought_in(&used.tree, &mut prefix, uses);
                    for brought in uses.iter_mut().skip(start) {
                        brought.condition = Condition::of(&used.attrs, &self.taken);
                    }
                }
                syn::Item::Mod(module)
                    if integrations::compiled(&module.attrs, build, &self.taken) =>
                {
                    let mut inner = source.module.clone();
                    inner.push(name_of(&module.ident));
                    self.declarations
                        .entry(inner.clone())
                        .or_default()
                        .push(integrations::always_compiled(&module.attrs, &self.taken));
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

    /// How the module whose items are `items` names std's pointers: the
    /// names that its `use`s bring in from one of them, where one such `use`
    /// is in every build without `test` that compiles the module. There, no
    /// other item of the module may take the name, as rustc refuses two of
    /// one name, and a glob's, or the prelude's `Box`, comes after it; where
    /// a build has none, a glob or a macro's item may give the name.
    fn pointers(&self, items: &[syn::Item], build: Build<'_>) -> Pointers {
        let mut pointers = Pointers {
            names: BTreeSet::new(),
            crates: ["std", "alloc"]
                .into_iter()
                .filter(|krate| !self.own.contains(krate))
                .collect(),
        };
        let mut conditions: BTreeMap<String, Vec<Condition>> = BTreeMap::new();
        for item in items {
            let syn::Item::Use(used) = item else {
                continue;
            };
            if !integrations::compiled(&used.attrs, build, &self.taken) {
                continue;
            }
            // `use ::std::sync::Arc;` and `use std::sync::Arc;` lead to the
            // same crate, but where the crate takes `std` for its own: a
            // glob's `std`, or a macro's, makes the `use` ambiguous there,
            // which rustc refuses.
            let mut uses = Vec::new();
            brought_in(&used.tree, &mut Vec::new(), &mut uses);
            for brought in uses {
                if pointers.std(&brought.path) {
                    conditions
                        .entry(brought.name)
                        .or_default()
                        .push(Condition::of(&used.attrs, &self.taken));
                }
            }
        }
        pointers.names = conditions
            .into_iter()
            .filter(|(_, conditions)| one_always(conditions))
            .map(|(name, _)| name)
            .collect();
        pointers
    }

    /// Adds `name`, a type, a trait or a type alias, as `declared` says, to
    /// what the module of `source` declares.
    fn declare(
        &mut self,
        source: &Source<'_>,
        name: &syn::Ident,
        declared: Declared,
        attrs: &[syn::Attribute],
    ) {
        self.types
            .entry(source.module.clone())
            .or_default()
            .push(Type {
                name: name_of(name),
                declared,
                condition: Condition::of(attrs, &self.taken),
            });
    }

    /// Adds the fields that `held` holds, of the type `name` that the module
    /// of `source` declares, or of its variant whose name, before `::`, is
    /// `of`.
    fn hold(
        &mut self,
        source: &Source<'_>,
        name: &syn::Ident,
        of: &str,
        held: &Held<'_>,
        pointers: &Pointers,
        build: Build<'_>,
    ) {
        let owner = [source.module.as_slice(), &[name_of(name)]].concat();
        let parameters = self.names.parameters([held.generics]);
        for (name, field) in named(&held.fields, build, &self.taken) {
            let written = |ty: &syn::Type| {
                type_path(ty, pointers)
                    .filter(|path| !generic(held.generics, path))
                    .map(|path| Written {
                        module: source.module.clone(),
                        path,
                    })
            };
            let mut condition = Condition::of(&field.attrs, &self.taken);
            let mut within = Condition::within(&field.attrs, &self.taken);
            for attrs in &held.around {
                condition = condition.and(&Condition::of(attrs, &self.taken));
                within = within.and(&Condition::within(attrs, &self.taken));
            }
            self.fields
                .entry((owner.clone(), format!("{of}{name}")))
                .or_default()
                .push(Field {
                    written: written(&field.ty),
                    behind: written(self.names.pointee(&field.ty)),
                    passed: passed(&field.ty, pointers),
                    condition,
                    within,
                    seen: seen(held.vis.unwrap_or(&field.vis), &source.module),
                    authorizer: self.names.is_the_authorizer(&field.ty, &parameters),
                });
        }
    }

    /// Adds the function whose head is `head` and whose body is `block`, if
    /// it has one, a method of `owner` if it has one.
    fn add(
        &mut self,
        source: &Source<'_>,
        owner: Option<Of>,
        public: bool,
        head: &Head<'_>,
        block: Option<&syn::Block>,
    ) {
        let mut calls = Calls {
            names: &self.names,
            macros: &self.macros,
            taken: &self.taken,
            parameters: names::Parameters::default(),
            calls: Vec::new(),
            dropped: Vec::new(),
            counted: true,
            scopes: Vec::new(),
            fate: Fate::ANSWERED,
            block: Fate::ANSWERED,
            broken: Fate::DROPPED,
        };
        calls.enter(head);
        if let Some(block) = block {
            calls.visit_block(block);
        }
        let (parameters, dropped, calls) = (calls.parameters, calls.dropped, calls.calls);
        let entry = public
            && self.names.answers_later(head.sig)
            && self.names.takes_the_actor(head.sig, head.around);
        self.functions.push(Function {
            file: source.file.to_path_buf(),
            module: source.module.clone(),
            line: line(head.sig.fn_token.span),
            owner,
            name: name_of(&head.sig.ident),
            kind: head.kind,
            receiver: receiver(head.sig),
            entry,
            condition: head.condition.clone(),
            within: head.within.clone(),
            seen: head.seen.clone(),
            excepted: excepted(
                source.comments,
                source.lines,
                first_line(head.attrs, head.vis, head.sig),
                line(head.sig.fn_token.span),
            ),
            gives: matches!(&head.sig.output, syn::ReturnType::Type(_, ty)
                if self.names.is_the_authorizer(ty, &parameters)),
            only_an_error: matches!(&head.sig.output, syn::ReturnType::Type(_, ty)
                if only_an_error(ty)),
            nothing: answers_nothing(head.sig),
            calls,
            dropped,
        });
    }

    /// The entry points that neither ask nor name their exception.
    fn unauthorized(&self) -> Vec<&Function> {
        let asking = self.asking();
        self.functions
            .iter()
            .zip(asking)
            .filter(|(function, asks)| function.entry && !function.excepted && *asks == Asks::Never)
            .map(|(function, _)| function)
            .collect()
    }

    /// Each ask of whose answer a function plainly drops something, by the
    /// function and the line of the ask, but in one whose exception a comment
    /// names. What becomes of the answer of a function that asks is its caller's
    /// choice: another use case's may be work that the caller can do without.
    fn dropped(&self) -> Vec<(&Function, usize, Lost)> {
        let owners = self.owners();
        let mut found = Vec::new();
        for (function, owner) in self.functions.iter().zip(&owners) {
            for (call, line, lost) in &function.dropped {
                let asks = self.asks(function, owner.as_ref(), call, &owners, Builds::Some);
                if asks && !function.excepted {
                    found.push((function, *line, *lost));
                }
            }
        }
        found
    }

    /// The owner of each function, by its index.
    fn owners(&self) -> Vec<Option<Owner>> {
        self.functions
            .iter()
            .map(|function| self.owner(function))
            .collect()
    }

    /// Whether each function asks, itself or through a call whose every
    /// function asks, by the index of the function. A loop of calls that
    /// never reaches an ask does not ask.
    fn asking(&self) -> Vec<Asks> {
        let owners = self.owners();
        // The functions that each call may be, or `None` for an ask.
        let calls: Vec<Vec<(Option<Vec<usize>>, Fate)>> = self
            .functions
            .iter()
            .zip(&owners)
            .map(|(function, owner)| {
                let owner = owner.as_ref();
                let leads_to = |call: &Call| {
                    (!self.asks(function, owner, call, &owners, Builds::Each)).then(|| {
                        self.callees(function, owner, call, &owners)
                            .unwrap_or_default()
                    })
                };
                function
                    .calls
                    .iter()
                    .map(|(call, fate)| (leads_to(call), *fate))
                    .collect()
            })
            .collect();
        let mut asking = vec![Asks::Never; self.functions.len()];
        loop {
            let before = asking.clone();
            for (index, (function, calls)) in self.functions.iter().zip(&calls).enumerate() {
                let through = |(callees, fate): &(Option<Vec<usize>>, Fate)| {
                    let Some(callees) = callees else {
                        return fate.asks(Asks::AndFails, function.only_an_error);
                    };
                    let called = callees.iter().filter_map(|callee| asking.get(*callee));
                    let called = called.min().copied().unwrap_or(Asks::Never);
                    let mut functions = callees.iter().filter_map(|at| self.functions.get(*at));
                    if *fate == Fate::DONE && functions.all(|function| function.nothing) {
                        return called;
                    }
                    fate.asks(called, function.only_an_error)
                };
                let asks = calls.iter().map(through).max().unwrap_or(Asks::Never);
                // A refusal that it answers with an `Ok(…)` it keeps from its
                // caller, whatever else it ends with.
                let hides = calls
                    .iter()
                    .any(|(callees, fate)| callees.is_none() && fate.error == Heed::Hides);
                if let Some(found) = asking.get_mut(index) {
                    *found = if hides {
                        asks.min(Asks::AndAnswers)
                    } else {
                        asks
                    };
                }
            }
            if asking == before {
                return asking;
            }
        }
    }

    /// Whether `call`, in `caller`, a method of `owner` if it is one, asks
    /// the kernel's `Authorizer`: one of [`ASKS`] on a value that is it, in
    /// the builds that `builds` says. `owners` gives the owner of each
    /// function, by its index.
    fn asks(
        &self,
        caller: &Function,
        owner: Option<&Owner>,
        call: &Call,
        owners: &[Option<Owner>],
        builds: Builds,
    ) -> bool {
        match call {
            Call::OnField { field, name } if ASKS.contains(&name.as_str()) => {
                !self.comes_first(name)
                    && self.own_authorizer(caller, owner, std::slice::from_ref(field), builds)
            }
            // One on what `FIRST` gave is one only if the kernel's gave it.
            Call::Ask(_, Some(name)) if self.comes_first(name) || self.comes_first(FIRST) => false,
            Call::Ask(Origin::Typed, _) => true,
            Call::Ask(Origin::Own(fields) | Origin::Behind(fields), _) => {
                self.own_authorizer(caller, owner, fields, builds)
            }
            Call::Ask(Origin::Given(method), _) => self.gives_it(caller, owner, method, owners),
            _ => false,
        }
    }

    /// Whether a trait's method of the name `ask` may come before the
    /// kernel's `Authorizer`'s on a pointer to it, an `Arc<dyn Authorizer>`,
    /// as that of `impl<T> Quiet for T` does, itself or by the body that the
    /// trait gives it.
    fn comes_first(&self, ask: &str) -> bool {
        self.first.contains(ask)
            || self.functions.iter().any(|function| {
                let of = function.owner.as_ref().and_then(Of::name);
                function.name == ask && of.is_some_and(|of| self.over.contains(of))
            })
    }

    /// Whether `of`, the type of an `impl`, may be a pointer to another: one
    /// that the check cannot name, or whose name no type of the crate's has,
    /// as `Box<dyn Authorizer>` or an alias of it.
    fn may_point(&self, of: &Of) -> bool {
        match of {
            Of::Path(path) => !path.last().is_some_and(|name| self.names.declares(name)),
            Of::Pointer(_) | Of::Unnamed(_) => true,
        }
    }

    /// Whether `self.name()`, in `caller`, a method of `owner`, is the
    /// kernel's `Authorizer` in every build without `test` that compiles the
    /// caller: what each method of its type's own that the call may be
    /// returns, as [`Self::callees`] gives them, or, in a trait's default
    /// method, what each that the trait declares by that name does.
    fn gives_it(
        &self,
        caller: &Function,
        owner: Option<&Owner>,
        name: &str,
        owners: &[Option<Owner>],
    ) -> bool {
        let methods = if caller.kind == Kind::Provided {
            let of = caller.owner.as_ref().and_then(Of::name);
            let declared = self.matching(|_, function| {
                function.module == caller.module
                    && function.owner.as_ref().and_then(Of::name) == of
                    && function.receiver == caller.receiver
                    && function.name == name
            });
            let conditions = declared
                .iter()
                .filter_map(|index| self.functions.get(*index))
                .map(|function| &function.condition);
            one_always_within(conditions, &caller.within).then_some(declared)
        } else {
            self.callees(caller, owner, &Call::OnSelf(name.to_owned()), owners)
        };
        methods.is_some_and(|methods| {
            methods.iter().all(|index| {
                self.functions
                    .get(*index)
                    .is_some_and(|function| function.gives)
            })
        })
    }

    /// Whether what `fields` lead to from the `self` of `caller`, a method of
    /// `owner`, each a field of the one before, is the kernel's `Authorizer`
    /// in the builds that `builds` says of those that compile the caller, as
    /// the types of the crate that have them declare them. One that another
    /// type has, another crate's or what `Deref` gives, the check does not
    /// tell.
    fn own_authorizer(
        &self,
        caller: &Function,
        owner: Option<&Owner>,
        fields: &[String],
        builds: Builds,
    ) -> bool {
        match (owner, &caller.owner) {
            (Some(Owner::Known(types)), _) => self.leads_to_it(caller, types, fields, builds),
            (Some(Owner::Unknown(_)), Some(Of::Path(path) | Of::Pointer(path))) => self
                .unfollowed(&caller.module, path)
                .is_some_and(|types| self.leads_to_it(caller, &types, fields, builds)),
            _ => false,
        }
    }

    /// The types that `path`, as module `module` writes it, may name where
    /// [`Self::types_at`] cannot tell: the module's own of that name, which
    /// one that builds read from different files declares in each, or, where
    /// only a glob may bring it in, each of the crate's of that name. `None`
    /// where a `use` or an alias may give the name, or none of them has it.
    fn unfollowed(&self, module: &[String], path: &[String]) -> Option<Vec<Vec<String>>> {
        let [name] = path else { return None };
        let brings_in = |name: &str| {
            let mut uses = self.uses.get(module).into_iter().flatten();
            uses.any(|used| used.name == name)
        };
        let mut types: Vec<(&[String], &Type)> = Vec::new();
        for (home, declared) in &self.types {
            let named = declared.iter().filter(|ty| ty.name == *name);
            types.extend(named.map(|ty| (home.as_slice(), ty)));
        }
        let own = types.iter().any(|(home, _)| *home == module);
        let glob = brings_in("*");
        if own == glob || brings_in(name) {
            return None;
        }
        types.retain(|(home, _)| glob || *home == module);
        let aliased = |(_, ty): &(&[String], &Type)| ty.declared == Declared::Alias;
        let types = (!types.iter().any(aliased)).then_some(types)?;
        let paths = types.iter().map(|(home, _)| [*home, path].concat());
        Some(paths.collect()).filter(|types: &Vec<_>| !types.is_empty())
    }

    /// Whether `fields` lead to the kernel's `Authorizer`, as
    /// [`Self::own_authorizer`] says, from a value of any of `types`, by
    /// their paths from the crate's root.
    fn leads_to_it(
        &self,
        caller: &Function,
        types: &[Vec<String>],
        fields: &[String],
        builds: Builds,
    ) -> bool {
        let Some((field, rest)) = fields.split_first() else {
            return false;
        };
        types.iter().all(|named| {
            // `Live::authorizer` is a variant's, or that of a struct whose
            // path, `ports::Live`, a pattern writes.
            let declarations = [field.as_str(), field.rsplit("::").next().unwrap_or(field)]
                .iter()
                .find_map(|field| self.fields.get(&(named.clone(), (*field).to_owned())))
                .map(Vec::as_slice)
                .unwrap_or_default();
            builds.have(
                declarations.iter().map(|declared| &declared.condition),
                &caller.within,
            ) && declarations.iter().all(|declared| {
                // Rust passes over a field that the caller cannot name.
                caller.module.starts_with(&declared.seen)
                    && if rest.is_empty() {
                        declared.authorizer
                    } else {
                        // Its type is there wherever the field may be.
                        declared
                            .behind
                            .as_ref()
                            .and_then(|Written { module, path }| {
                                self.types_at(module, path, 0, &declared.within)
                                    .or_else(|| self.unfollowed(module, path))
                            })
                            .is_some_and(|types| self.leads_to_it(caller, &types, rest, builds))
                    }
            })
        })
    }

    /// The type or the trait whose method `function` is, if it is one: the
    /// ones of the crate that its path leads to, or, where the check cannot
    /// follow it, any of its last name, or any at all.
    fn owner(&self, function: &Function) -> Option<Owner> {
        Some(match function.owner.as_ref()? {
            // The type is there wherever its `impl` may be, as rustc
            // requires.
            Of::Path(path) | Of::Pointer(path) => {
                match self.types_at(&function.module, path, 0, &function.within) {
                    Some(types) => Owner::Known(types),
                    None => Owner::Unknown(path.last().cloned().unwrap_or_default()),
                }
            }
            Of::Unnamed(_) => Owner::Unnamed,
        })
    }

    /// The functions of the crate that `call`, in `caller`, a method of
    /// `owner` if it is one, may be, in one build or another: `None` where
    /// it may lead to one that the check does not read, such as a method of
    /// a trait object, a trait's method or a function of another crate, or
    /// to none in some build, where something else may answer it. `owners`
    /// gives the owner of each function, by its index.
    fn callees(
        &self,
        caller: &Function,
        owner: Option<&Owner>,
        call: &Call,
        owners: &[Option<Owner>],
    ) -> Option<Vec<usize>> {
        match call {
            // Rust takes the first method, of the type's own then of a trait
            // in scope, that takes `self` as the call passes it, then by
            // reference, then by `&mut`: one of the type's own comes first
            // only where it takes `self` as the caller does, and there it
            // comes before any trait's of its name, which Rust never
            // reaches. In an `impl` for a pointer to the type, a trait's
            // method that the pointer has comes before any of the type's.
            Call::OnSelf(name) => {
                if matches!(caller.owner, Some(Of::Pointer(_))) {
                    return None;
                }
                let takes = match caller.receiver {
                    Receiver::Value | Receiver::Shared | Receiver::Unique => {
                        std::slice::from_ref(&caller.receiver)
                    }
                    Receiver::Other | Receiver::Absent => &[],
                };
                self.methods(
                    owner?,
                    name,
                    &caller.module,
                    Some(takes),
                    owners,
                    &caller.within,
                )
                .map(|methods| methods.own)
            }
            Call::OnField { field, name } => {
                let Owner::Known(structures) = owner? else {
                    return None;
                };
                let mut found = Vec::new();
                for structure in structures {
                    let declarations = self.fields.get(&(structure.clone(), field.clone()))?;
                    // A build that compiles the caller without the field may
                    // find another of its name, through `Deref`.
                    if !one_always_within(
                        declarations.iter().map(|declared| &declared.condition),
                        &caller.within,
                    ) {
                        return None;
                    }
                    for declared in declarations {
                        // Rust passes over a field that the caller cannot
                        // name, and takes another of its name through
                        // `Deref`, which the check does not follow.
                        if !caller.module.starts_with(&declared.seen) {
                            return None;
                        }
                        let written = declared.written.as_ref()?;
                        // Its type is there wherever the field may be.
                        let types =
                            self.types_at(&written.module, &written.path, 0, &declared.within)?;
                        let methods = self.methods(
                            &Owner::Known(types),
                            name,
                            &caller.module,
                            Some(declared.passed.takes()),
                            owners,
                            &caller.within,
                        )?;
                        // A trait's method in scope that takes the field as
                        // the call passes it may come before the type's own,
                        // as one that takes it by value does before `&self`:
                        // of the crate's, each that the type, a pointer to
                        // it or any type may have, a default method or one
                        // of an `impl` whose type the check cannot name, is
                        // a version too. Through a reference, the type's own
                        // comes before any of them, and so does one that
                        // takes the field by value; through a pointer, a
                        // trait's that takes the pointer comes first, which
                        // the check does not tell apart.
                        let receiver = |index: &usize| {
                            self.functions
                                .get(*index)
                                .map_or(Receiver::Other, |function| function.receiver)
                        };
                        let before = |index: &usize| match declared.passed {
                            Passed::Value => {
                                matches!(receiver(index), Receiver::Value | Receiver::Other)
                            }
                            Passed::Reference(_) => false,
                            Passed::Pointer => true,
                        };
                        let first = match declared.passed {
                            Passed::Value => methods
                                .own
                                .iter()
                                .all(|index| receiver(index) == Receiver::Value),
                            Passed::Reference(_) => true,
                            Passed::Pointer => false,
                        };
                        found.extend(methods.own);
                        // One that a trait of another crate of the
                        // workspace, or one that a block declares, gives the
                        // type, or any, the check does not follow.
                        if !first
                            && self.given.iter().any(|(given, receiver)| {
                                given == name
                                    && match declared.passed {
                                        Passed::Value => {
                                            matches!(receiver, Receiver::Value | Receiver::Other)
                                        }
                                        Passed::Reference(_) => false,
                                        Passed::Pointer => *receiver != Receiver::Absent,
                                    }
                            })
                        {
                            return None;
                        }
                        if !first {
                            found.extend(methods.others.into_iter().filter(before));
                            found.extend(
                                self.matching(|index, function| {
                                    function.name == *name
                                        && match function.kind {
                                            Kind::Provided => true,
                                            // Each `impl` gives it a body.
                                            Kind::Required => false,
                                            _ => matches!(
                                                owners.get(index),
                                                Some(Some(Owner::Unknown(_) | Owner::Unnamed))
                                            ),
                                        }
                                })
                                .into_iter()
                                .filter(before),
                            );
                        }
                    }
                }
                found.sort_unstable();
                found.dedup();
                Some(found)
            }
            Call::Path(path) => self.along(caller, owner, path, owners),
            // What it asks on is no function of the crate.
            Call::Ask(..) => None,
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
        let within = &caller.within;
        let (name, qualifier) = path.split_last()?;
        match qualifier {
            [] => self.bare(module, name, 0, within),
            // A path takes the type's own function first, however it takes
            // `self`, but for an enum's variant of that name, which it
            // builds. In an `impl` for a pointer to the type, `Self` is the
            // pointer, which has none of the type's.
            [only] if only == "Self" => {
                if matches!(caller.owner, Some(Of::Pointer(_))) {
                    return None;
                }
                let owner = owner?;
                if self.variant(owner, name) {
                    return None;
                }
                self.methods(owner, name, module, None, owners, within)
                    .map(|methods| methods.own)
            }
            _ => match self.absolute(module, qualifier, 0, within) {
                // A function of a module of the crate, as a call of its name
                // there finds it, through what the module brings in too.
                Some(target) if self.modules.contains(&target) => {
                    self.bare(&target, name, 0, within)
                }
                // A method of a type of the crate.
                _ => {
                    let owner = Owner::Known(self.types_at(module, qualifier, 0, within)?);
                    if self.variant(&owner, name) {
                        return None;
                    }
                    self.methods(&owner, name, module, None, owners, within)
                        .map(|methods| methods.own)
                }
            },
        }
    }

    /// The functions of the crate that `name(…)`, in `module`, may call: the
    /// module's own functions of that name and those that its `use`s bring
    /// in by it. `None` unless one of those is there in every build without
    /// `test` that compiles the module and the caller, whose builds `within`
    /// gives, read from one place: in a build without them, a glob, the
    /// prelude or a macro's item may answer the name; and where a `use` may
    /// bring in one of another crate, or after `depth` `use`s too many. A
    /// glob is never followed: what it brings in depends on what the caller
    /// may name, and a macro's item may take its place. Each function once,
    /// however many ways lead to it.
    fn bare(
        &self,
        module: &[String],
        name: &str,
        depth: usize,
        within: &Condition,
    ) -> Option<Vec<usize>> {
        let key = (module.to_vec(), name.to_owned(), depth, within.clone());
        if let Some(found) = self.followed.borrow().functions.get(&key) {
            return found.clone();
        }
        let found = self.bare_once(module, name, depth, within);
        self.followed
            .borrow_mut()
            .functions
            .insert(key, found.clone());
        found
    }

    /// What [`Self::bare`] finds, which it tells once for each module, name,
    /// depth and caller's builds ([`Followed`]).
    fn bare_once(
        &self,
        module: &[String],
        name: &str,
        depth: usize,
        within: &Condition,
    ) -> Option<Vec<usize>> {
        if depth > USES || !self.single(module) {
            return None;
        }
        let mut found = self.function(module, name);
        let mut conditions: Vec<&Condition> = found
            .iter()
            .filter_map(|index| self.functions.get(*index))
            .map(|function| &function.condition)
            .collect();
        let uses = self.uses.get(module).map(Vec::as_slice).unwrap_or_default();
        for used in uses.iter().filter(|used| used.name == name) {
            let target = self.absolute(module, &used.path, 0, within)?;
            let (last, home) = target.split_last()?;
            if !self.modules.contains(home) {
                return None;
            }
            // What the module that it names has by that name, its own
            // `use`s included.
            let functions = self.bare(home, last, depth + 1, within)?;
            if functions.is_empty() {
                return None;
            }
            found.extend(functions);
            conditions.push(&used.condition);
        }
        found.sort_unstable();
        found.dedup();
        one_always_within(conditions, within).then_some(found)
    }

    /// The types and traits of the crate that `path`, as module `module`
    /// writes it, may name, in one build or another, of which the builds
    /// that `within` gives need one: `None` where it may name one of another
    /// crate, or one that the check does not follow, and where it names
    /// none.
    fn types_at(
        &self,
        module: &[String],
        path: &[String],
        depth: usize,
        within: &Condition,
    ) -> Option<Vec<Vec<String>>> {
        let (name, qualifier) = path.split_last()?;
        let home = if qualifier.is_empty() {
            module.to_vec()
        } else {
            self.absolute(module, qualifier, 0, within)?
        };
        if !self.modules.contains(&home) {
            return None;
        }
        let types = self.type_in(&home, name, depth, within)?;
        (!types.is_empty()).then_some(types)
    }

    /// The types and traits of the crate that `name`, in `module`, may
    /// name, as [`Self::bare`] finds functions: those that the module
    /// declares by that name and those that its `use`s bring in by it.
    /// `None` unless one of those is there in every build without `test`
    /// that compiles the module and what names the type, whose builds
    /// `within` gives, read from one place, where the name may be a type
    /// alias, which the check does not follow, or one of another crate, or
    /// after `depth` steps too many. Each type once, however many ways lead
    /// to it: of one alone, the `impl`'s methods are its own
    /// ([`Self::methods`]).
    fn type_in(
        &self,
        module: &[String],
        name: &str,
        depth: usize,
        within: &Condition,
    ) -> Option<Vec<Vec<String>>> {
        let key = (module.to_vec(), name.to_owned(), depth, within.clone());
        if let Some(found) = self.followed.borrow().types.get(&key) {
            return found.clone();
        }
        let found = self.type_in_once(module, name, depth, within);
        self.followed.borrow_mut().types.insert(key, found.clone());
        found
    }

    /// What [`Self::type_in`] finds, which it tells once for each module,
    /// name, depth and caller's builds ([`Followed`]).
    fn type_in_once(
        &self,
        module: &[String],
        name: &str,
        depth: usize,
        within: &Condition,
    ) -> Option<Vec<Vec<String>>> {
        if depth > USES || !self.single(module) {
            return None;
        }
        let mut found = Vec::new();
        let mut conditions = Vec::new();
        let declared = self
            .types
            .get(module)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for declared in declared.iter().filter(|declared| declared.name == name) {
            if declared.declared == Declared::Alias {
                return None;
            }
            let path: Vec<String> = module.iter().cloned().chain([name.to_owned()]).collect();
            if !found.contains(&path) {
                found.push(path);
            }
            conditions.push(&declared.condition);
        }
        let uses = self.uses.get(module).map(Vec::as_slice).unwrap_or_default();
        for used in uses.iter().filter(|used| used.name == name) {
            let target = self.absolute(module, &used.path, 0, within)?;
            let (last, home) = target.split_last()?;
            if !self.modules.contains(home) {
                return None;
            }
            for named in self.type_in(home, last, depth + 1, within)? {
                if !found.contains(&named) {
                    found.push(named);
                }
            }
            conditions.push(&used.condition);
        }
        one_always_within(conditions, within).then_some(found)
    }

    /// The names, from the crate's root, of `path` as module `module` writes
    /// it: from the root after `crate`, from `module` after `self`, from the
    /// module around it after each `super`, and otherwise from a module that
    /// `module` holds, or from what a `use` of it brings in by that name.
    /// `None` when the path leaves the crate, as one into another crate does,
    /// after `depth` `use`s too many, where its first name may be brought in
    /// more than one way, or only by some of the builds that compile the
    /// path, which `within` gives, and where it goes through a module that
    /// some build may leave out or read from another file, where another
    /// crate's or a macro's may take its place: but for `module` and the
    /// modules around it, which every build that compiles `module` has.
    fn absolute(
        &self,
        module: &[String],
        path: &[String],
        depth: usize,
        within: &Condition,
    ) -> Option<Vec<String>> {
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
                        if one_always_within([&only.condition], within)
                            && self.single(module)
                            && depth < USES =>
                    {
                        self.absolute(module, &only.path, depth + 1, within)?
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
            let next: Vec<String> = absolute.iter().chain([name]).cloned().collect();
            // Every build that compiles `module` compiles it and the modules
            // around it, whatever `cfg` gates them.
            if self.modules.contains(&next)
                && !module.starts_with(&next)
                && !self.holds(&absolute, name)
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

    /// Whether every build without `test` that compiles module `from`
    /// compiles module `module`, read from one place: it is `from`, or a
    /// module around it, or each module between the one around both and it
    /// holds the next.
    fn present(&self, module: &[String], from: &[String]) -> bool {
        let shared = module
            .iter()
            .zip(from)
            .take_while(|(one, other)| one == other)
            .count();
        self.single(module)
            && (shared..module.len()).all(|depth| match module.get(depth) {
                Some(name) => self.holds(&module[..depth], name),
                None => false,
            })
    }

    /// The methods named `name` of `owner` that code in module `from` may
    /// call: for each type or trait of the crate that it may be, those of
    /// its own and those of each `impl` whose type the check cannot follow
    /// and has its last name, but for a method of its own that `from`
    /// cannot name, which Rust passes over. Apart, in [`Methods::own`],
    /// those that the call reaches before any trait's: the type's own, of
    /// an `impl` that names it without type arguments, of a type declared
    /// without type or const parameters ([`Self::every_value`]), that take
    /// `self` as one of `takes`, if the call reaches only those first, or
    /// any of the type's own, for a path. Every build without `test` that
    /// compiles `from` and the caller, as `within` gives them, has one of
    /// them, in place of any other of its name, since rustc refuses two of
    /// the type's own of one name (E0592). `None` where the check cannot
    /// follow the owner, and where such a build may have none of them:
    /// there, a trait's method may answer the call, as one may where the
    /// type has none at all. `owners` gives the owner of each function, by
    /// its index.
    fn methods(
        &self,
        owner: &Owner,
        name: &str,
        from: &[String],
        takes: Option<&[Receiver]>,
        owners: &[Option<Owner>],
        within: &Condition,
    ) -> Option<Methods> {
        let Owner::Known(types) = owner else {
            return None;
        };
        let mut found = Methods::default();
        for named in types {
            let last = named.last()?;
            let every = self.every_value(named);
            let methods = self.matching(|index, function| {
                function.name == name
                    && function.kind != Kind::Required
                    && from.starts_with(&function.seen)
                    && owners
                        .get(index)
                        .and_then(Option::as_ref)
                        .is_some_and(|owner| match owner {
                            Owner::Known(types) => types.contains(named),
                            Owner::Unknown(unknown) => unknown == last,
                            Owner::Unnamed => false,
                        })
            });
            let (own, others): (Vec<usize>, Vec<usize>) = methods.into_iter().partition(|index| {
                self.functions.get(*index).is_some_and(|function| {
                    let known = matches!(
                        owners.get(*index),
                        Some(Some(Owner::Known(types))) if types == std::slice::from_ref(named)
                    );
                    every
                        && known
                        && function.kind == Kind::Inherent
                        && takes.is_none_or(|takes| takes.contains(&function.receiver))
                        && self.present(&function.module, from)
                })
            });
            let conditions = own
                .iter()
                .filter_map(|index| self.functions.get(*index))
                .map(|function| &function.condition);
            if !one_always_within(conditions, within) {
                return None;
            }
            found.own.extend(own);
            found.others.extend(others);
        }
        Some(found)
    }

    /// Whether an `impl` that names the type `named`, by the names of its
    /// module and its own, without type arguments gives methods that every
    /// value of it has, before any trait's: only where the check has read
    /// its declaration, a struct, an enum or a union, and no declaration of
    /// it that a build without `test` may compile has type or const
    /// parameters, lifetimes aside. With `struct GetOrder<R = PgOrders>`,
    /// `impl GetOrder` is `impl GetOrder<PgOrders>`, whose methods a
    /// `GetOrder<R>` lacks: in `impl<R> GetOrder<R>`, a trait's method in
    /// scope answers `self.check(…)` and `Self::check(…)`. So with a default
    /// const parameter.
    fn every_value(&self, named: &[String]) -> bool {
        let Some((name, module)) = named.split_last() else {
            return false;
        };
        let mut declarations = self
            .types
            .get(module)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter(|declaration| declaration.name == *name)
            .peekable();
        declarations.peek().is_some()
            && declarations.all(|declaration| declaration.declared == Declared::Plain)
    }

    /// Whether `owner` may be an enum with a variant named `name`, which a
    /// path to it, `Self::name(…)` or `GetOrder::name(…)`, builds before any
    /// method of that name.
    fn variant(&self, owner: &Owner, name: &str) -> bool {
        let Owner::Known(types) = owner else {
            return false;
        };
        types.iter().any(|named| {
            self.variants
                .get(named)
                .is_some_and(|variants| variants.contains(name))
        })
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

/// The module whose own code, and that of the modules inside it, may name
/// an item of module `module` whose visibility is `vis`: `[]`, the crate's
/// root, for `pub` and `pub(crate)`, the module around for `pub(super)`,
/// and `module` itself for an item without `pub`, or one whose `pub(in …)`
/// the check does not read.
fn seen(vis: &syn::Visibility, module: &[String]) -> Vec<String> {
    let syn::Visibility::Restricted(restricted) = vis else {
        return match vis {
            syn::Visibility::Public(_) => Vec::new(),
            _ => module.to_vec(),
        };
    };
    let mut names = restricted
        .path
        .segments
        .iter()
        .map(|segment| name_of(&segment.ident));
    let mut within = match names.next().as_deref() {
        Some("crate") => Vec::new(),
        Some("self") => module.to_vec(),
        Some("super") => match module.split_last() {
            Some((_, around)) => around.to_vec(),
            None => return module.to_vec(),
        },
        _ => return module.to_vec(),
    };
    for name in names {
        if name == "super" {
            if within.pop().is_none() {
                return module.to_vec();
            }
        } else {
            within.push(name);
        }
    }
    // rustc refuses a `pub(in …)` that names no module around the item's.
    if module.starts_with(&within) {
        within
    } else {
        module.to_vec()
    }
}

/// Whether `path`, the type of an item whose generics are `generics`,
/// starts with one of its generic type parameters, as `T` in `impl<T>
/// Queries for T`, which names no type of the crate.
fn generic(generics: &syn::Generics, path: &[String]) -> bool {
    path.first().is_some_and(|first| {
        generics
            .type_params()
            .any(|parameter| name_of(&parameter.ident) == *first)
    })
}

/// Whether `ty`, the type of an `impl`, names its type without type
/// arguments, lifetimes aside, as `GetOrder` or `crate::orders::GetOrder`,
/// so that the methods of the `impl` are those of each value of it, where
/// the type's declaration has no type or const parameters either
/// ([`Code::every_value`]).
fn plain(ty: &syn::Type) -> bool {
    let syn::Type::Path(path) = ty else {
        return false;
    };
    path.qself.is_none()
        && path
            .path
            .segments
            .iter()
            .all(|segment| match &segment.arguments {
                syn::PathArguments::None => true,
                syn::PathArguments::AngleBracketed(arguments) => arguments
                    .args
                    .iter()
                    .all(|argument| matches!(argument, syn::GenericArgument::Lifetime(_))),
                syn::PathArguments::Parenthesized(_) => false,
            })
}

/// Whether `generics`, an `impl`'s, leave nothing that can make it not
/// apply to a value of its type: no `where` clause and no bounds. With
/// `impl<'a> GetOrder where Rc<&'a ()>: Send`, which holds for no value, a
/// trait's method in scope answers `self.check(…)`, `Self::check(…)` and
/// `GetOrder::check(…)`; the check does not read what a `where` clause or a
/// bound holds for.
fn unbounded(generics: &syn::Generics) -> bool {
    generics
        .where_clause
        .as_ref()
        .is_none_or(|clause| clause.predicates.is_empty())
        && generics.params.iter().all(|parameter| match parameter {
            syn::GenericParam::Lifetime(lifetime) => lifetime.bounds.is_empty(),
            syn::GenericParam::Type(ty) => ty.bounds.is_empty(),
            syn::GenericParam::Const(_) => true,
        })
}

/// What a struct, an enum or a union whose generics are `generics`
/// declares: [`Declared::Plain`] where it has no type or const parameters,
/// lifetimes aside.
fn declared(generics: &syn::Generics) -> Declared {
    if generics
        .params
        .iter()
        .all(|parameter| matches!(parameter, syn::GenericParam::Lifetime(_)))
    {
        Declared::Plain
    } else {
        Declared::Parameters
    }
}

/// What a message calls the type of an `impl` that no path of the crate
/// names: its last name, as `UseCase` for `<Billing as Family>::UseCase`,
/// or `_` for a type without one, such as a tuple.
fn label(ty: &syn::Type) -> String {
    match ty {
        syn::Type::Reference(reference) => label(&reference.elem),
        syn::Type::Paren(inner) => label(&inner.elem),
        syn::Type::Group(inner) => label(&inner.elem),
        syn::Type::Path(path) => path
            .path
            .segments
            .last()
            .map_or_else(|| "_".to_owned(), |segment| name_of(&segment.ident)),
        _ => "_".to_owned(),
    }
}

/// Adds to `uses` what `tree`, a `use` after the names of `prefix`, brings
/// in, as a `use` that every build compiles.
fn brought_in(tree: &syn::UseTree, prefix: &mut Vec<String>, uses: &mut Vec<Use>) {
    match tree {
        syn::UseTree::Path(path) => {
            prefix.push(name_of(&path.ident));
            brought_in(&path.tree, prefix, uses);
            prefix.pop();
        }
        syn::UseTree::Name(name) => uses.push(used(prefix, &name.ident, &name.ident)),
        syn::UseTree::Rename(rename) => uses.push(used(prefix, &rename.ident, &rename.rename)),
        syn::UseTree::Glob(_) => uses.push(Use {
            name: "*".to_owned(),
            path: prefix.clone(),
            condition: Condition::everywhere(),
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
        path.push(name_of(item));
    }
    let name = if name == "self" {
        prefix.last().cloned().unwrap_or_default()
    } else {
        name_of(name)
    };
    Use {
        name,
        path,
        condition: Condition::everywhere(),
    }
}

/// Which of the names that rustc reads as Rust's own, or as the kernel's,
/// where the crate does not take them for its own, the crate whose files'
/// syntax is `files` takes, anywhere, in a module, an `impl` or a block,
/// whatever `cfg` gates it: `test`, for a `test` that a `use` brings in, or
/// for `#[macro_use] extern crate`, which loads its crate's macros into every
/// module, so that `#[test]` may be another attribute
/// ([`integrations::Taken`]); and `core`, `std`, `alloc` or `kernel`, for one
/// that an item declares, a `use` brings in, but for `use kernel::{self};`, or
/// `extern crate … as` names, so that a path through it may lead elsewhere.
/// A glob that may bring in one does not count: rustc refuses as ambiguous
/// an attribute, or a `use`, that starts with a name that a glob may give,
/// and a type written from the root, `::std::sync::Arc`, starts with a
/// crate. Nor does `extern crate alloc;`, which names Rust's own.
fn taken<'a>(files: impl IntoIterator<Item = &'a syn::File>) -> BTreeSet<&'static str> {
    struct Names(BTreeSet<&'static str>);
    impl Names {
        fn name(&mut self, name: &str) {
            if let Some(own) = ["test", "core", "std", "alloc", "kernel"]
                .into_iter()
                .find(|own| *own == name)
            {
                self.0.insert(own);
            }
        }
    }
    impl<'ast> Visit<'ast> for Names {
        fn visit_item(&mut self, item: &'ast syn::Item) {
            let declared = match item {
                syn::Item::Mod(item) => Some(&item.ident),
                syn::Item::Struct(item) => Some(&item.ident),
                syn::Item::Enum(item) => Some(&item.ident),
                syn::Item::Union(item) => Some(&item.ident),
                syn::Item::Trait(item) => Some(&item.ident),
                syn::Item::TraitAlias(item) => Some(&item.ident),
                syn::Item::Type(item) => Some(&item.ident),
                _ => None,
            };
            if let Some(declared) = declared {
                let declared = name_of(declared);
                if declared != "test" {
                    self.name(&declared);
                }
            }
            syn::visit::visit_item(self, item);
        }

        fn visit_item_use(&mut self, used: &'ast syn::ItemUse) {
            let mut uses = Vec::new();
            brought_in(&used.tree, &mut Vec::new(), &mut uses);
            for used in uses {
                if used.path != ["kernel"] {
                    self.name(&used.name);
                }
            }
        }

        fn visit_item_extern_crate(&mut self, krate: &'ast syn::ItemExternCrate) {
            // `#[macro_use]`, or a `cfg_attr` that may give it.
            if krate.attrs.iter().any(|attr| {
                attr.path().get_ident().is_some_and(|ident| {
                    ["macro_use", "cfg_attr"].contains(&name_of(ident).as_str())
                })
            }) {
                self.0.insert("test");
            }
            if let Some((_, name)) = &krate.rename {
                self.name(&name_of(name));
            }
        }
    }
    let mut names = Names(BTreeSet::new());
    for file in files {
        names.visit_file(file);
    }
    names.0
}

/// The names by which the crate whose files' syntax is `files` may bring in
/// the built-in `#[test]` with a `use`, anywhere, whatever `cfg` gates it
/// ([`integrations::Taken::tests`]): each that a `use` brings in for a path
/// whose last name is `test`, renamed or not, as `use
/// std::prelude::rust_2024::test as only_in_tests;` does, then each that a
/// `use` brings in for a path whose last name is one of those, as `use
/// shim::only_in_tests as only;` does, until no `use` adds one. A glob
/// brings in each name as it is, so it adds none. A `use` that a macro
/// writes, and one of another crate's, are not read.
fn tests<'a>(files: impl IntoIterator<Item = &'a syn::File>) -> BTreeSet<String> {
    /// The last name of the path of each `use`, with the name it brings in.
    struct Uses(Vec<(String, String)>);
    impl<'ast> Visit<'ast> for Uses {
        fn visit_item_use(&mut self, used: &'ast syn::ItemUse) {
            let mut uses = Vec::new();
            brought_in(&used.tree, &mut Vec::new(), &mut uses);
            for used in uses {
                if used.name != "*"
                    && let Some(last) = used.path.last()
                {
                    self.0.push((last.clone(), used.name));
                }
            }
        }
    }
    let mut uses = Uses(Vec::new());
    for file in files {
        uses.visit_file(file);
    }
    let mut taken = integrations::Taken::default();
    loop {
        let before = taken.tests.len();
        for (last, name) in &uses.0 {
            if last == "test" || taken.may_name_a_test(last) {
                taken.tests.insert(name.clone());
            }
        }
        if taken.tests.len() == before {
            return taken.tests;
        }
    }
}

/// What comes before a function's body, and what the item around it gives
/// it.
struct Head<'a> {
    attrs: &'a [syn::Attribute],
    vis: &'a syn::Visibility,
    sig: &'a syn::Signature,
    /// The generics of the `impl` or the trait that it is in, and the names
    /// that the type of its `self` mentions.
    around: Option<(&'a syn::Generics, &'a BTreeSet<String>)>,
    /// The builds without `test` that keep it, where they compile its
    /// module.
    condition: Condition,
    /// The builds without `test` that may keep it, where they compile its
    /// module ([`Function::within`]).
    within: Condition,
    /// The module inside which its visibility lets code name it.
    seen: Vec<String>,
    kind: Kind,
}

/// The fields of a type, or of an enum's variant.
struct Held<'a> {
    fields: Vec<&'a syn::Field>,
    /// The visibility of an enum, which each field of its variants has.
    vis: Option<&'a syn::Visibility>,
    /// The generics of the type.
    generics: &'a syn::Generics,
    /// The attributes of what is around them: the type, and its variant.
    around: Vec<&'a [syn::Attribute]>,
}

/// The line that a function starts on: that of its first attribute, a doc
/// comment included, or of its first word. Its `attrs` hold those inside its
/// body too, `#![…]`, which come after.
fn first_line(attrs: &[syn::Attribute], vis: &syn::Visibility, sig: &syn::Signature) -> usize {
    let first = attrs
        .iter()
        .find(|attr| matches!(attr.style, syn::AttrStyle::Outer))
        .map(|attr| attr.pound_token.span)
        .or(match vis {
            syn::Visibility::Public(token) => Some(token.span),
            syn::Visibility::Restricted(restricted) => Some(restricted.pub_token.span),
            syn::Visibility::Inherited => None,
        })
        .or(sig.constness.as_ref().map(|token| token.span))
        .or(sig.asyncness.as_ref().map(|token| token.span))
        .or(sig.unsafety.as_ref().map(|token| token.span))
        .or(sig.abi.as_ref().map(|abi| abi.extern_token.span))
        .unwrap_or(sig.fn_token.span);
    line(first)
}

/// Each of `fields` that `build` compiles, by its name: its place, as `0`,
/// where it has none, among those that the build has. None after one that
/// `build` may leave out, whose places depend on the build.
fn named<'a>(
    fields: &[&'a syn::Field],
    build: Build<'_>,
    taken: &integrations::Taken,
) -> Vec<(String, &'a syn::Field)> {
    let mut found = Vec::new();
    let mut known = true;
    let compiled = fields
        .iter()
        .filter(|field| integrations::compiled(&field.attrs, build, taken));
    for (place, field) in compiled.enumerate() {
        match &field.ident {
            Some(name) => found.push((name_of(name), *field)),
            None if known => found.push((place.to_string(), *field)),
            None => {}
        }
        known &= integrations::always_compiled(&field.attrs, taken);
    }
    found
}

/// The names of a crate's macros, and of what may be one.
#[derive(Debug, Default)]
struct Macros {
    /// Those that it declares by `macro_rules!`, anywhere.
    declared: BTreeSet<String>,
    /// Those that a `use … as` gives, anywhere, which may be another item's.
    renamed: BTreeSet<String>,
}

impl Macros {
    /// Of the crate whose files' syntax is `files`.
    fn of<'a>(files: impl IntoIterator<Item = &'a syn::File>) -> Self {
        let mut macros = Self::default();
        for file in files {
            macros.visit_file(file);
        }
        macros
    }

    /// Whether one by `name` may be the crate's own, and not std's.
    fn may_have(&self, name: &str) -> bool {
        self.declared.contains(name) || self.renamed.contains(name)
    }
}

impl<'ast> Visit<'ast> for Macros {
    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        self.declared.extend(item.ident.as_ref().map(name_of));
    }

    fn visit_use_rename(&mut self, rename: &'ast syn::UseRename) {
        self.renamed.insert(name_of(&rename.rename));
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

/// The path that `ty`, in a module whose pointers are `pointers`, names,
/// without the references around it and std's pointers ([`Pointers`]), with
/// all its names: `["GetOrder"]` for `&GetOrder`, or for `Arc<GetOrder>`
/// after `use std::sync::Arc;`, `["crate", "orders", "GetOrder"]` for
/// `crate::orders::GetOrder`, and `["::", "other", "Type"]` for
/// `::other::Type`. Another type whose last name is `Arc`, `Box` or `Rc`
/// gives its own path, as any type does: `["Arc"]` for `Arc<GetOrder>`
/// after `use crate::wrapper::Wrapper as Arc;`. `None` for `<T as
/// Trait>::Type`, too.
fn type_path(ty: &syn::Type, pointers: &Pointers) -> Option<Vec<String>> {
    match ty {
        syn::Type::Reference(reference) => type_path(&reference.elem, pointers),
        syn::Type::Paren(inner) => type_path(&inner.elem, pointers),
        syn::Type::Group(inner) => type_path(&inner.elem, pointers),
        syn::Type::Path(path) if path.qself.is_none() => {
            if let Some(inner) = pointers.pointee(path) {
                return type_path(inner, pointers);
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
                            .map(|segment| name_of(&segment.ident)),
                    )
                    .collect(),
            )
        }
        _ => None,
    }
}

/// Whether `ty` is a reference or one of std's pointers ([`Pointers`]), as
/// `&GetOrder` or `Arc<GetOrder>`, around the type that [`type_path`] gives,
/// rather than that type itself.
fn pointer(ty: &syn::Type, pointers: &Pointers) -> bool {
    match ty {
        syn::Type::Reference(_) => true,
        syn::Type::Paren(inner) => pointer(&inner.elem, pointers),
        syn::Type::Group(inner) => pointer(&inner.elem, pointers),
        syn::Type::Path(path) => pointers.pointee(path).is_some(),
        _ => false,
    }
}

/// How a method call on a field of type `ty` passes it to a method of the
/// type that [`type_path`] gives ([`Passed`]): by value or by reference to a
/// value of the type, as `&self` or `&mut self` to a reference to it, as
/// its reference passes it, and by reference through one of std's pointers
/// ([`Pointers`]), such as `Arc`, or another type around it. Otherwise, a
/// trait's method in scope that takes the field as the call passes it comes
/// first.
fn passed(ty: &syn::Type, pointers: &Pointers) -> Passed {
    // A path to a type, not to one of std's pointers around one.
    let named =
        |ty: &syn::Type| matches!(ty, syn::Type::Path(path) if pointers.pointee(path).is_none());
    match ty {
        syn::Type::Path(_) if named(ty) => Passed::Value,
        syn::Type::Reference(reference) if named(&reference.elem) => {
            Passed::Reference(if reference.mutability.is_some() {
                Receiver::Unique
            } else {
                Receiver::Shared
            })
        }
        _ => Passed::Pointer,
    }
}

/// The methods that give a copy of what they are called on.
const COPIES: [&str; 2] = ["clone", "to_owned"];

/// The methods that give a reference to what they are called on, or to what
/// that points to.
const SEES_THROUGH: [&str; 3] = ["as_ref", "borrow", "deref"];

/// The types and the traits of which a path calls one of them, as
/// `Arc::clone(&self.authorizer)` does.
const OF: [&str; 7] = ["Arc", "AsRef", "Borrow", "Box", "Clone", "Deref", "Rc"];

/// The macros whose arguments run wherever they do, in every build, as std's
/// and the futures crates' of these names, but not `debug_assert!`, which
/// drops them in some builds, nor a macro whose expansion the check would
/// have to read to tell, such as one of the crate's own.
const RUNS: [&str; 10] = [
    "assert",
    "assert_eq",
    "assert_ne",
    "dbg",
    "join",
    "matches",
    "pin",
    "ready",
    "try_join",
    "vec",
];

/// The functions of std that drop what they are given.
const DROPS: [&str; 2] = ["drop", "forget"];

/// The macros of std, `tracing` and `log` that write a line and let the body go
/// on, as those do that a release build leaves out.
const LOGS: [&str; 14] = [
    "debug",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "error",
    "event",
    "info",
    "log",
    "print",
    "println",
    "trace",
    "warn",
];

/// The macros of std, `tracing` and `log` that only read what they are given, or
/// log it, and give something.
const READS: [&str; 16] = [
    "cfg",
    "dbg",
    "debug_span",
    "enabled",
    "error_span",
    "event_enabled",
    "format",
    "format_args",
    "info_span",
    "log_enabled",
    "matches",
    "span",
    "span_enabled",
    "trace_span",
    "vec",
    "warn_span",
];

/// The methods whose answer is what they are called on, later or with another
/// error, as std, the futures crates and `tracing` have them.
const HANDS_ON: [&str; 9] = [
    "boxed",
    "boxed_local",
    "in_current_span",
    "inspect",
    "inspect_err",
    "inspect_ok",
    "instrument",
    "map_err",
    "ok",
];

/// What a function's body calls, as its syntax shows it, in every build
/// without `test`.
struct Calls<'a> {
    /// The names that lead to the kernel's `Authorizer`, the macros that the
    /// crate declares, and which of the names that lead to the built-in
    /// `#[test]` it takes for its own, as [`Code`] holds them.
    names: &'a Names,
    macros: &'a Macros,
    taken: &'a integrations::Taken,
    /// The type parameters that are in scope of the body.
    parameters: names::Parameters,
    /// What it calls and asks on in each build, with what the body does with
    /// the answer, but where [`Self::counted`] says not to.
    calls: Vec<(Call, Fate)>,
    /// Those of whose answer it plainly drops something, each with its line,
    /// wherever they are.
    dropped: Vec<(Call, usize, Lost)>,
    /// Whether the body itself does, in each build without `test`, what the
    /// walk is in. A closure does it only where something calls it, if anything
    /// does, and an `async` block whose own answer is dropped is work that the
    /// body can do without.
    counted: bool,
    /// The names that bindings and the items of blocks take where the
    /// walk is, innermost last.
    scopes: Vec<Scope>,
    /// What the body does with the value of what the walk is in.
    fate: Fate,
    /// What it does with what a `?` or a `return` there gives: the value of
    /// an `async` block, where they are in one, and its own answer elsewhere.
    block: Fate,
    /// What it does with what a `break` there gives, the value of a `loop`.
    broken: Fate,
}

/// A pattern that may take a value, as each arm of a `match` has one.
#[derive(Clone)]
struct Case<'a> {
    /// The pattern of the value, or of a part of a tuple that it is, which a
    /// `..` may leave out, as an `else` does all of it.
    pattern: Option<&'a syn::Pat>,
    /// Whether it may not match the value.
    refutable: bool,
    /// Whether each build has it.
    always: bool,
    /// Whether a guard may keep it from what it matches.
    guarded: bool,
    /// Whether another part of a tuple may.
    partly: bool,
    /// The ways through what the body does from there, where the value is no
    /// error if the check tells that apart.
    ways: Ways,
    /// Those where it is one, if so.
    refused: Option<Ways>,
    /// The arm that it is, if it is one, and where that stands.
    arm: Option<(&'a syn::Arm, Place<'a>)>,
}

impl<'a> Case<'a> {
    /// One of a condition, from which the body takes `ways` where `pattern`
    /// matches, or where another does not.
    fn of(pattern: Option<&'a syn::Pat>, ways: &Ways) -> Self {
        Self {
            pattern,
            refutable: true,
            always: true,
            guarded: false,
            partly: false,
            ways: ways.clone(),
            refused: None,
            arm: None,
        }
    }

    /// The ways through what the body does from there with an error, or else
    /// with what is none.
    fn ways(&self, error: bool) -> &Ways {
        let refused = self.refused.as_ref().filter(|_| error);
        refused.unwrap_or(&self.ways)
    }

    /// What its pattern gives what a `Result` holds, as [`held`] says.
    fn held(&self) -> Option<(bool, &'a syn::Pat)> {
        self.pattern.and_then(held)
    }

    /// Whether its guard, or what the body does from there, may look at what
    /// `pattern` is given.
    fn looks(&self, pattern: Option<&syn::Pat>) -> bool {
        self.guarded || pattern.is_some_and(|pattern| !drops(pattern, self.refutable))
    }

    /// Whether it tells the value by something else than whether it is an
    /// error, as `Some(…)` and `true` do.
    fn tells(&self) -> bool {
        let other = self.pattern.filter(|pattern| held(pattern).is_none());
        other.is_some_and(|other| !takes_any(other) && !drops(other, self.refutable))
    }

    /// Of a case that is not for an `Err(…)`: whether the body serves there
    /// what an `Ok(…)` holds, but for a `false` and a `None`, so that `_`
    /// beside it tells an error from that.
    fn serves(&self) -> bool {
        let served = self.always && self.ways.only_fails().is_none();
        served && self.held().is_some_and(|(_, held)| !says_no(held))
    }

    /// Of a case that is not for an `Err(…)`: whether it takes some of what an
    /// `Ok(…)` holds, as `Ok(true)` does, so that `_` after it tells the rest
    /// from that.
    fn parts(&self) -> bool {
        let parted = self.always && (self.serves() || !self.guarded);
        parted && self.held().is_some_and(|(_, held)| !takes_any(held))
    }
}

/// What a `matches!` is given: `matches!(ask, Err(refused) if refused.is_late())`.
struct Matched {
    value: syn::Expr,
    pattern: syn::Pat,
    /// Whether an `if` after the pattern may keep it from what it matches.
    guarded: bool,
}

/// Those of `cases` that may take an error, or else what is none, in turn, to
/// the first that takes every one: `Err(Late(_))` leaves the others to the
/// next.
fn taking<'a, 'b>(cases: &'b [Case<'a>], error: bool) -> Vec<&'b Case<'a>> {
    let mut taking = Vec::new();
    for case in cases {
        let held = case.held();
        if held.is_some_and(|(ok, _)| ok == error) {
            continue;
        }
        taking.push(case);
        let pattern = held.map(|(_, held)| held).or(case.pattern);
        let every = pattern.is_none_or(takes_any);
        if every && case.always && !case.guarded && !case.partly {
            break;
        }
    }
    taking
}

/// What a body does with a value that `cases` take in turn: with an error that
/// it may be, which those take that are not for an `Ok(…)`, and with what it
/// holds otherwise, which those take that are not for an `Err(…)`.
///
/// It drops one that a case takes without a look, as `_` does, unless it ends
/// with an error there: what no case looks at is lost, as a `false` is in `if
/// let Err(refused) = self.may_read(id).await { … }`. Beside a case for an
/// `Ok(…)` that the body serves, `_` tells an error from that, as `Err(_)`
/// does. And it drops an error from which it may go on, after no more than a
/// log, just as it does from an `Ok(…)`. Where a case tells the value by
/// something else, the check does not know which of them takes a refusal.
fn taken_by(cases: &[Case<'_>]) -> Fate {
    let (errors, others) = (taking(cases, true), taking(cases, false));
    let ways = |cases: &[&Case<'_>], error: bool| {
        let ways = cases.iter().map(|case| case.ways(error).clone());
        ways.fold(Ways::default(), Ways::or)
    };
    let allowed = ways(&others, false);
    if allowed.clone().or(ways(&errors, true)).alike() {
        return Fate::DROPPED;
    }
    if cases.iter().any(Case::tells) {
        return Fate::HEEDED;
    }
    let (serves, parts) = (
        others.iter().any(|case| case.serves()),
        others.iter().any(|case| case.parts()),
    );
    let error = errors.iter().map(|case| {
        let looks = serves || case.looks(case.pattern);
        case.ways(true).heed(Some(&allowed), looks)
    });
    let other = others.iter().map(|case| {
        let held = case.held().map(|(_, held)| held);
        let looks = parts || case.looks(held.or(case.pattern));
        case.ways(false).heed(None, looks)
    });
    Fate {
        error: error.min().unwrap_or(Heed::Drops),
        other: if allowed.alike() {
            Heed::Drops
        } else {
            other.min().unwrap_or(Heed::Drops)
        },
    }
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
    /// Whether a macro in a pattern may have bound any name, as a value,
    /// from there on: `let bind!(check) = …;` binds `check`, and the check
    /// does not read what the macro expands to.
    bound_by_macro: bool,
    /// Those of `values` that may be the kernel's `Authorizer`, with where
    /// they come from.
    origins: BTreeMap<String, Origin>,
}

impl Scope {
    /// Whether it takes `name` as a value, or may.
    fn takes(&self, name: &str) -> bool {
        self.glob || self.bound_by_macro || self.values.contains(name)
    }
}

impl Calls<'_> {
    /// Starts the walk of the body of the function whose head is `head`,
    /// where its parameters and its generics are bound.
    fn enter(&mut self, head: &Head<'_>) {
        let around = head.around.iter().map(|(generics, _)| *generics);
        self.parameters = self.names.parameters(around.chain([&head.sig.generics]));
        let mut scope = Scope {
            types: self.parameters.all.clone(),
            ..Scope::default()
        };
        for input in &head.sig.inputs {
            if let syn::FnArg::Typed(typed) = input
                && integrations::compiled(&typed.attrs, Build::OutsideTests, self.taken)
            {
                Bound(&mut scope).visit_pat(&typed.pat);
                // Another parameter of its name may take its place in a
                // build that leaves it out.
                if self.names.is_the_authorizer(&typed.ty, &self.parameters)
                    && self.always(&typed.attrs)
                {
                    leads(&typed.pat, &Origin::Typed, &mut scope);
                }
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
        self.scopes.iter().any(|scope| scope.takes(name))
    }

    /// Whether a scope of the walk takes `name` as a path's start, or may.
    fn type_taken(&self, name: &str) -> bool {
        !["crate", "self", "super", "Self"].contains(&name)
            && self
                .scopes
                .iter()
                .any(|scope| scope.glob || scope.types.contains(name))
    }

    /// Binds the names of `pattern` in the innermost scope, to what `origin`
    /// gives them.
    fn bind(&mut self, pattern: &syn::Pat, origin: Option<&Origin>) {
        let scope = self.scope();
        Bound(scope).visit_pat(pattern);
        if let Some(origin) = origin {
            leads(pattern, origin, scope);
        }
    }

    /// Where the value of `expr` comes from, if it may be the kernel's
    /// `Authorizer`: `self` or a field that it leads to, what a method of
    /// `self` gives, or a name that a parameter, a `let` or a pattern gives
    /// one of them, or a reference to it or a copy of it, as
    /// `self.authorizer.as_ref()` gives.
    fn origin(&self, expr: &syn::Expr) -> Option<Origin> {
        match expr {
            _ if is_self(expr) => Some(Origin::Own(Vec::new())),
            syn::Expr::Paren(inner) => self.origin(&inner.expr),
            syn::Expr::Reference(inner) => self.origin(&inner.expr),
            // `*self` is `Self`, as `self` is.
            syn::Expr::Unary(inner) if matches!(inner.op, syn::UnOp::Deref(_)) => {
                let origin = self.origin(&inner.expr)?;
                Some(if is_self(&inner.expr) {
                    origin
                } else {
                    origin.behind()
                })
            }
            syn::Expr::Path(path) => {
                let name = name_of(path.path.get_ident()?);
                // The innermost scope that takes the name, in which a `let`
                // or a pattern comes before the block's items.
                self.scopes
                    .iter()
                    .rev()
                    .find(|scope| scope.takes(&name))?
                    .origins
                    .get(&name)
                    .cloned()
            }
            syn::Expr::Field(field) => match self.origin(&field.base)? {
                Origin::Own(fields) => {
                    let field = [member(&field.member)];
                    Some(Origin::Own([fields.as_slice(), &field].concat()))
                }
                _ => None,
            },
            syn::Expr::MethodCall(call) => {
                let name = name_of(&call.method);
                if COPIES.contains(&name.as_str()) {
                    self.origin(&call.receiver)
                } else if is_self(&call.receiver) {
                    Some(Origin::Given(name))
                } else if SEES_THROUGH.contains(&name.as_str()) {
                    self.origin(&call.receiver).map(Origin::behind)
                } else {
                    None
                }
            }
            syn::Expr::Call(call) => {
                let syn::Expr::Path(path) = &*call.func else {
                    return None;
                };
                let (of, name) = last_two(&path.path)?;
                let origin = self.origin(call.args.first()?)?;
                if !OF.contains(&of.as_str()) {
                    None
                } else if COPIES.contains(&name.as_str()) {
                    Some(origin)
                } else {
                    SEES_THROUGH
                        .contains(&name.as_str())
                        .then(|| origin.behind())
                }
            }
            // What it gives asks as the `Authorizer` that gave it does.
            syn::Expr::Try(tried) => self.gives_permissions(&tried.expr),
            _ => None,
        }
    }

    /// Whether `path` is that of a function of the kernel's `Authorizer`:
    /// `Authorizer::authorize`, or `<T as Authorizer>::…`, whose first argument
    /// Rust holds to be one. Where a binding or an item of the body may take
    /// its first name, it leads there.
    fn of_the_authorizer(&self, path: &syn::ExprPath) -> bool {
        let names = path.path.segments.iter();
        let mut names: Vec<String> = names.map(|segment| name_of(&segment.ident)).collect();
        names.pop();
        let Some(first) = names.first() else {
            return false;
        };
        if path.qself.is_none() && self.type_taken(first) {
            return false;
        }
        if path.path.leading_colon.is_some() {
            names.insert(0, "::".to_owned());
        }
        self.names.leads_to_the_authorizer(&names)
    }

    /// Where the `Authorizer` comes from whose [`FIRST`] answers `expr`, itself
    /// or as a method hands it on: `self.authorizer.authorize_first(…).await`.
    /// A function of that name which is another's gives what it likes.
    fn gives_permissions(&self, expr: &syn::Expr) -> Option<Origin> {
        match expr {
            syn::Expr::Paren(inner) => self.gives_permissions(&inner.expr),
            syn::Expr::Await(later) => self.gives_permissions(&later.base),
            syn::Expr::MethodCall(call) => {
                let name = name_of(&call.method);
                if name == FIRST {
                    self.origin(&call.receiver).map(Origin::behind)
                } else if HANDS_ON.contains(&name.as_str()) {
                    self.gives_permissions(&call.receiver)
                } else {
                    None
                }
            }
            syn::Expr::Call(call) => match &*call.func {
                syn::Expr::Path(path) if self.of_the_authorizer(path) => given_to(FIRST, expr)
                    .and_then(|asked| self.origin(asked))
                    .map(Origin::behind),
                _ => None,
            },
            _ => None,
        }
    }
}

/// Adds to `scope` where the names that `pattern` binds come from, where its
/// value comes from `origin`: `authorizer` from `self.authorizer`, in `let
/// Self { authorizer, .. } = self;`.
fn leads(pattern: &syn::Pat, origin: &Origin, scope: &mut Scope) {
    match (pattern, origin) {
        (syn::Pat::Ident(ident), _) => {
            scope.origins.insert(name_of(&ident.ident), origin.clone());
        }
        (syn::Pat::Type(typed), _) => leads(&typed.pat, origin, scope),
        (syn::Pat::Struct(parts), Origin::Own(fields)) => {
            // `Self::Live { authorizer }` is a variant's.
            let of = last_two(&parts.path).map_or(String::new(), |(_, name)| name + "::");
            // One under a `cfg` may be another's in some build.
            for part in parts.fields.iter().filter(|part| part.attrs.is_empty()) {
                let field = format!("{of}{}", member(&part.member));
                let origin = Origin::Own([fields.as_slice(), &[field]].concat());
                leads(&part.pat, &origin, scope);
            }
        }
        _ => {}
    }
}

/// Whether `pattern`, where a value that may be a refusal is given to it,
/// drops it: `_`, `()`, or a name that says that it is not used, `_answer`;
/// or drops a part of it, as `(_, order)` and `Asked { order, .. }` do, but
/// for one that may not match, as `refutable` says, and heeds what it tests,
/// `Ok(_)`. Of a tuple, the check does not tell which part may be a refusal.
fn drops(pattern: &syn::Pat, refutable: bool) -> bool {
    let part = |part: &syn::Pat| drops(part, refutable);
    match stripped(pattern) {
        syn::Pat::Wild(_) | syn::Pat::Rest(_) | syn::Pat::Macro(_) => true,
        syn::Pat::Ident(ident) => {
            name_of(&ident.ident).starts_with('_')
                && ident.subpat.as_ref().is_none_or(|(_, inner)| part(inner))
        }
        syn::Pat::Tuple(parts) => parts.elems.is_empty() || parts.elems.iter().any(part),
        _ if refutable => false,
        syn::Pat::TupleStruct(parts) => parts.elems.iter().any(part),
        syn::Pat::Slice(parts) => parts.elems.iter().any(part),
        syn::Pat::Or(cases) => cases.cases.iter().any(part),
        syn::Pat::Struct(parts) => {
            parts.rest.is_some() || parts.fields.iter().any(|field| part(&field.pat))
        }
        _ => false,
    }
}

/// What `pattern` gives what a `Result` holds, and whether that is `Ok`, not
/// `Err`, where it is for one of the two: `_` and `true` for `Ok(_)`.
fn held(pattern: &syn::Pat) -> Option<(bool, &syn::Pat)> {
    match stripped(pattern) {
        syn::Pat::Ident(ident) => held(&ident.subpat.as_ref()?.1),
        syn::Pat::TupleStruct(of) => {
            let ok = match name_of(&of.path.segments.last()?.ident).as_str() {
                "Ok" => true,
                "Err" => false,
                _ => return None,
            };
            Some((ok, of.elems.first()?))
        }
        _ => None,
    }
}

/// Whether `pattern` takes whatever it is given: `_`, `..`, `()`, or a name,
/// but for a constant's, `LATE`, and a variant's, `None`.
fn takes_any(pattern: &syn::Pat) -> bool {
    match stripped(pattern) {
        syn::Pat::Wild(_) | syn::Pat::Rest(_) => true,
        syn::Pat::Tuple(nothing) => nothing.elems.is_empty(),
        syn::Pat::Ident(ident) => match &ident.subpat {
            Some((_, inner)) => takes_any(inner),
            None => !name_of(&ident.ident).starts_with(char::is_uppercase),
        },
        _ => false,
    }
}

/// Whether `pattern` is `false` or `None`.
fn says_no(pattern: &syn::Pat) -> bool {
    match pattern {
        syn::Pat::Lit(literal) => matches!(&literal.lit, syn::Lit::Bool(it) if !it.value),
        syn::Pat::Ident(ident) => name_of(&ident.ident) == "None",
        _ => false,
    }
}

/// `pattern` without the parentheses, the `&` and the type around it.
fn stripped(pattern: &syn::Pat) -> &syn::Pat {
    match pattern {
        syn::Pat::Paren(inner) => stripped(&inner.pat),
        syn::Pat::Reference(inner) => stripped(&inner.pat),
        syn::Pat::Type(typed) => stripped(&typed.pat),
        _ => pattern,
    }
}

/// The patterns that a `|` in `pattern` joins: itself, where none does.
fn alternatives(pattern: &syn::Pat) -> Vec<&syn::Pat> {
    match stripped(pattern) {
        syn::Pat::Or(cases) => cases.cases.iter().flat_map(alternatives).collect(),
        pattern => vec![pattern],
    }
}

/// What `pattern`, one of [`alternatives`] for a tuple of `count` parts,
/// gives the one at `place`: itself, where it is not a tuple's, or `None`,
/// where its `..` leaves the part out.
fn part(pattern: &syn::Pat, place: usize, count: usize) -> Option<&syn::Pat> {
    let syn::Pat::Tuple(tuple) = pattern else {
        return Some(pattern);
    };
    let mut parts = tuple.elems.iter();
    let rest = parts
        .clone()
        .position(|part| matches!(part, syn::Pat::Rest(_)))
        .unwrap_or(count);
    if place < rest {
        parts.nth(place)
    } else {
        // Those after the `..` count from the last.
        parts.skip(rest + 1).rev().nth(count - 1 - place)
    }
}

/// Whether what `expr` gives may plainly be no refusal: `Ok(())`, `Ok(true)`,
/// `Some(())`, `()` or `true`. A method gives it where its value is an error,
/// itself or as what a closure answers, at once or later.
fn allows(expr: &syn::Expr) -> bool {
    /// Whether a `return` gives such a one.
    struct Returned(bool);
    impl<'ast> Visit<'ast> for Returned {
        fn visit_expr_return(&mut self, returned: &'ast syn::ExprReturn) {
            self.0 |= returned.expr.as_deref().is_none_or(allows);
        }

        // What these return is their own answer.
        fn visit_expr_closure(&mut self, _: &'ast syn::ExprClosure) {}
        fn visit_expr_async(&mut self, _: &'ast syn::ExprAsync) {}
        fn visit_item(&mut self, _: &'ast syn::Item) {}
    }
    let mut returned = Returned(false);
    let within = |block: &syn::Block| match block.stmts.last() {
        Some(syn::Stmt::Expr(last, None)) => allows(last),
        _ => false,
    };
    match expr {
        syn::Expr::Paren(inner) => allows(&inner.expr),
        syn::Expr::Closure(closure) => {
            returned.visit_expr(&closure.body);
            returned.0 || allows(&closure.body)
        }
        syn::Expr::Async(later) => {
            returned.visit_block(&later.block);
            returned.0 || within(&later.block)
        }
        syn::Expr::Block(block) => within(&block.block),
        syn::Expr::If(branch) => {
            let otherwise = branch.else_branch.as_ref();
            within(&branch.then_branch) || otherwise.is_some_and(|(_, otherwise)| allows(otherwise))
        }
        syn::Expr::Match(matched) => matched.arms.iter().any(|arm| allows(&arm.body)),
        syn::Expr::Tuple(nothing) => nothing.elems.is_empty(),
        syn::Expr::Lit(literal) => matches!(&literal.lit, syn::Lit::Bool(it) if it.value),
        // `drop` gives `()`, named or called.
        syn::Expr::Path(_) => is_a_drop(expr),
        syn::Expr::Call(call) if is_a_drop(&call.func) => true,
        // `ready(…)` and `ok(…)` are the futures crates'.
        _ => ["Ok", "Some", "ok", "ready"]
            .iter()
            .any(|name| given_to(name, expr).is_some_and(allows)),
    }
}

/// Whether `expr` is what the `Authorizer` answers, itself or as a method hands
/// it on: `self.authorizer.authorize(…).await.map_err(hide)`.
fn asks(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Paren(inner) => asks(&inner.expr),
        syn::Expr::Await(later) => asks(&later.base),
        syn::Expr::MethodCall(call) => {
            let name = name_of(&call.method);
            ASKS.contains(&name.as_str())
                || HANDS_ON.contains(&name.as_str()) && asks(&call.receiver)
        }
        _ => ASKS.iter().any(|name| given_to(name, expr).is_some()),
    }
}

/// What `expr` gives the function or the variant whose last name is `name`,
/// `Err(…)`, if it is a call of it: its first argument.
fn given_to<'a>(name: &str, expr: &'a syn::Expr) -> Option<&'a syn::Expr> {
    let syn::Expr::Call(call) = expr else {
        return None;
    };
    let syn::Expr::Path(path) = &*call.func else {
        return None;
    };
    let last = path.path.segments.last()?;
    call.args.first().filter(|_| name_of(&last.ident) == name)
}

/// What the function that `call`, a method's, is given does with what it takes.
fn of_what_it_takes(call: &syn::ExprMethodCall) -> Heed {
    let drops = call.args.first().is_some_and(|given| match given {
        syn::Expr::Closure(closure) => {
            let input = closure.inputs.first();
            input.is_some_and(|input| drops(input, false))
        }
        given => is_a_drop(given),
    });
    if drops { Heed::Drops } else { Heed::Heeds }
}

/// Whether `expr` names one of [`DROPS`], as `std::mem::drop` does.
fn is_a_drop(expr: &syn::Expr) -> bool {
    let syn::Expr::Path(path) = expr else {
        return false;
    };
    let last = path.path.segments.last();
    last.is_some_and(|last| DROPS.contains(&name_of(&last.ident).as_str()))
}

/// Whether `expr` is plainly an error: `Err(…)`.
fn is_an_error(expr: &syn::Expr) -> bool {
    given_to("Err", expr).is_some()
}

/// The parts of `expr`, where it plainly does no more than read them or make a
/// value of them, as `self.strict && refused.kind() == ErrorKind::Internal` and
/// `Some(refused)` do: no function there is given an argument, which it may
/// change, nor called for what it does, as one is whose answer is `dropped`.
/// `None` where it may do something else.
fn read_by(expr: &syn::Expr, dropped: bool) -> Option<Vec<&syn::Expr>> {
    use syn::Expr;
    Some(match expr {
        // What an `async` block and a closure do, they do later.
        Expr::Async(_) | Expr::Closure(_) | Expr::Lit(_) | Expr::Path(_) => Vec::new(),
        Expr::Array(array) => array.elems.iter().collect(),
        // A future that has a name may do what gave it that.
        Expr::Await(later)
            if !dropped && matches!(*later.base, Expr::Call(_) | Expr::MethodCall(_)) =>
        {
            vec![&later.base]
        }
        Expr::Binary(both) if !assigns(&both.op) => vec![&both.left, &both.right],
        Expr::Call(call) => {
            let Expr::Path(path) = &*call.func else {
                return None;
            };
            // A variant's or a struct's name makes one of it.
            let name = name_of(&path.path.segments.last()?.ident);
            let makes = name.starts_with(char::is_uppercase) || DROPS.contains(&name.as_str());
            if !makes && (dropped || !call.args.is_empty()) {
                return None;
            }
            call.args.iter().collect()
        }
        Expr::Cast(cast) => vec![&cast.expr],
        Expr::Field(field) => vec![&field.base],
        Expr::Index(index) => vec![&index.expr, &index.index],
        Expr::Let(binding) => vec![&binding.expr],
        Expr::MethodCall(call) if !dropped && call.args.is_empty() => vec![&call.receiver],
        Expr::Range(range) => {
            let ends = range.start.iter().chain(&range.end);
            ends.map(|end| &**end).collect()
        }
        Expr::Reference(inner) => vec![&inner.expr],
        Expr::Repeat(repeated) => vec![&repeated.expr, &repeated.len],
        Expr::Struct(made) => {
            let fields = made.fields.iter().map(|field| &field.expr);
            fields.chain(made.rest.as_deref()).collect()
        }
        Expr::Tuple(tuple) => tuple.elems.iter().collect(),
        Expr::Unary(inner) => vec![&inner.expr],
        _ => return None,
    })
}

/// The names, the literals and the operators of `expr`, in turn, by which the
/// check tells whether two branches of a body give the same. Those of `()` are
/// none.
fn spelled(expr: &syn::Expr) -> Vec<Word> {
    use proc_macro2::{TokenStream, TokenTree};
    struct Words(Vec<Word>);
    impl Words {
        fn other(&mut self, word: impl ToString) {
            self.0.push(Word::Other(word.to_string()));
        }

        /// Those of what a macro is given, which may name what the branch binds.
        fn given(&mut self, tokens: TokenStream) {
            for token in tokens {
                match token {
                    TokenTree::Group(group) => {
                        self.other(format!("{:?}", group.delimiter()));
                        self.given(group.stream());
                        self.other("end");
                    }
                    TokenTree::Ident(ident) => self.0.push(Word::Name(name_of(&ident))),
                    TokenTree::Punct(_) | TokenTree::Literal(_) => self.other(token),
                }
            }
        }
    }
    impl<'ast> Visit<'ast> for Words {
        fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
            match path.path.get_ident() {
                Some(name) => self.0.push(Word::Name(name_of(name))),
                None => syn::visit::visit_expr_path(self, path),
            }
        }

        fn visit_ident(&mut self, ident: &'ast syn::Ident) {
            self.other(name_of(ident));
        }

        fn visit_index(&mut self, place: &'ast syn::Index) {
            self.other(place.index);
        }

        fn visit_lit(&mut self, literal: &'ast syn::Lit) {
            match literal {
                syn::Lit::Bool(it) => self.other(it.value),
                syn::Lit::Int(it) => self.other(it),
                syn::Lit::Str(it) => self.other(format!("{:?}", it.value())),
                // Of another, where it stands, as if it were no other's.
                other => self.other(format!("{:?}", other.span().start())),
            }
        }

        fn visit_bin_op(&mut self, op: &'ast syn::BinOp) {
            self.other(format!("{:?}", std::mem::discriminant(op)));
        }

        fn visit_un_op(&mut self, op: &'ast syn::UnOp) {
            self.other(format!("{:?}", std::mem::discriminant(op)));
        }

        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            self.given(mac.tokens.clone());
            syn::visit::visit_macro(self, mac);
        }
    }
    let mut words = Words(Vec::new());
    words.visit_expr(expr);
    words.0
}

/// The ways through `expr`, which does something: on to its end, and out by a
/// `return`, a `break` or a `continue`, if it is one or holds one, but for a
/// `return` of an error.
fn acts(expr: &syn::Expr) -> Ways {
    struct Leaves(Ways);
    impl<'ast> Visit<'ast> for Leaves {
        fn visit_expr_return(&mut self, returned: &'ast syn::ExprReturn) {
            let given = returned.expr.as_deref();
            self.0.leaves |= !given.is_some_and(is_an_error);
            self.0.allows |= given.is_some_and(|given| given_to("Ok", given).is_some());
        }

        fn visit_expr_break(&mut self, _: &'ast syn::ExprBreak) {
            self.0.leaves = true;
        }

        fn visit_expr_continue(&mut self, _: &'ast syn::ExprContinue) {
            self.0.leaves = true;
        }

        // What these hold comes out of them alone.
        fn visit_expr_closure(&mut self, _: &'ast syn::ExprClosure) {}
        fn visit_expr_async(&mut self, _: &'ast syn::ExprAsync) {}
        fn visit_item(&mut self, _: &'ast syn::Item) {}
    }
    let mut leaves = Leaves(Ways::acting());
    leaves.visit_expr(expr);
    leaves.0
}

/// Which builds without `test` come to what `cond` leads to where it is
/// `side`, where a `cfg!` in it makes of it what [`chosen`] says: each, as
/// `Some(true)` says, or only some, or none.
fn led_to(chosen: Option<Option<bool>>, side: bool) -> Option<bool> {
    match chosen {
        None => Some(true),
        Some(None) => Some(false),
        Some(Some(it)) => (it == side).then_some(true),
    }
}

/// Which builds without `test` need `side`, the left or the right of `both`,
/// for what that gives, as [`led_to`] says: `&&` does only where the other
/// holds, and `||` only where the other does not, as a `cfg!` there may choose.
fn depends_on(both: &syn::ExprBinary, side: &syn::Expr) -> Option<bool> {
    let Some(needs) = joins(&both.op) else {
        return Some(true);
    };
    let other = if std::ptr::eq(side, &*both.left) {
        &both.right
    } else {
        &both.left
    };
    led_to(chosen(other), needs)
}

/// Whether `op`, on two conditions, gives that both hold, as `&&` and `&` do,
/// or else that either does, if it does one of the two.
fn joins(op: &syn::BinOp) -> Option<bool> {
    match op {
        syn::BinOp::And(_) | syn::BinOp::BitAnd(_) => Some(true),
        syn::BinOp::Or(_) | syn::BinOp::BitOr(_) => Some(false),
        _ => None,
    }
}

/// Whether `op` changes its left side by its right one, as `+=` does.
fn assigns(op: &syn::BinOp) -> bool {
    use syn::BinOp;
    matches!(
        op,
        BinOp::AddAssign(_)
            | BinOp::SubAssign(_)
            | BinOp::MulAssign(_)
            | BinOp::DivAssign(_)
            | BinOp::RemAssign(_)
            | BinOp::BitXorAssign(_)
            | BinOp::BitAndAssign(_)
            | BinOp::BitOrAssign(_)
            | BinOp::ShlAssign(_)
            | BinOp::ShrAssign(_)
    )
}

/// Whether `expr`, which may ask, is the future of the answer, for which
/// nothing there waits, as `self.check(actor, id)` is.
fn is_a_future(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Paren(inner) => is_a_future(&inner.expr),
        syn::Expr::Reference(inner) => is_a_future(&inner.expr),
        syn::Expr::Field(field) => is_a_future(&field.base),
        syn::Expr::MethodCall(call) => is_a_future(&call.receiver),
        syn::Expr::Async(_) | syn::Expr::Call(_) | syn::Expr::Path(_) => true,
        _ => false,
    }
}

/// The last name of the path of `mac`: `warn`, of `tracing::warn!(…)`.
fn called(mac: &syn::Macro) -> Option<String> {
    mac.path.segments.last().map(|last| name_of(&last.ident))
}

/// What `mac`, one of [`LOGS`], is given, where that is an expression, itself
/// or as a field's value: `asked.is_ok()` in `info!(allowed = asked.is_ok(),
/// "asked")`, whose arguments are only tokens.
fn logged(mac: &syn::Macro) -> Vec<syn::Expr> {
    use proc_macro2::TokenTree;
    let is_one_of = |token: &TokenTree, marks: &str| match token {
        TokenTree::Punct(mark) => marks.contains(mark.as_char()),
        _ => false,
    };
    let read = |part: &[TokenTree]| syn::parse2(part.iter().cloned().collect()).ok();
    let tokens: Vec<TokenTree> = mac.tokens.clone().into_iter().collect();
    tokens
        .split(|token| is_one_of(token, ","))
        .filter_map(|part| {
            read(part).or_else(|| {
                // `answer = ?asked` says how `tracing` writes it.
                let how = part.iter().position(|token| is_one_of(token, "?%"))?;
                read(part.get(how + 1..)?)
            })
        })
        .map(|part| match part {
            syn::Expr::Assign(field) => *field.right,
            part => part,
        })
        .collect()
}

/// The futures that `expr` gives to one of the futures crates' functions
/// that run them together, `futures::future::join(a, b)`, whose answer is a
/// tuple of theirs.
fn joined(expr: &syn::Expr) -> Option<Vec<&syn::Expr>> {
    let syn::Expr::Call(call) = expr else {
        return None;
    };
    let syn::Expr::Path(path) = &*call.func else {
        return None;
    };
    let name = name_of(&path.path.segments.last()?.ident);
    ["join", "join3", "join4", "join5"]
        .contains(&name.as_str())
        .then(|| call.args.iter().collect())
}

/// Whether an assignment to `place` drops what it is given, or a part of it,
/// as `_ = …;`, `(_, order) = …;` and `Asked { order, .. } = …;` do.
fn drops_in(place: &syn::Expr) -> bool {
    match place {
        syn::Expr::Infer(_) => true,
        syn::Expr::Range(_) => true,
        syn::Expr::Path(path) => path
            .path
            .get_ident()
            .is_some_and(|name| name_of(name).starts_with('_')),
        syn::Expr::Paren(inner) => drops_in(&inner.expr),
        syn::Expr::Tuple(parts) => parts.elems.is_empty() || parts.elems.iter().any(drops_in),
        syn::Expr::Array(parts) => parts.elems.iter().any(drops_in),
        syn::Expr::Call(parts) => parts.args.iter().any(drops_in),
        syn::Expr::Struct(parts) => {
            parts.dot2_token.is_some() || parts.fields.iter().any(|field| drops_in(&field.expr))
        }
        _ => false,
    }
}

/// Adds to `places` each name that `pattern` binds, with the part that it takes
/// of the value which is at `at`, as `.1` and `.1.Ok.0` for the `order` of
/// `(_, order)` and `(_, Ok(order))`.
fn places_in(pattern: &syn::Pat, at: &str, places: &mut BTreeMap<String, BTreeSet<String>>) {
    let mut within = |of: &str, parts: &syn::punctuated::Punctuated<syn::Pat, syn::Token![,]>| {
        let rest = parts
            .iter()
            .position(|part| matches!(part, syn::Pat::Rest(_)));
        for (place, part) in parts.iter().enumerate() {
            // Those after a `..` count from the last.
            let place = match rest {
                Some(rest) if place > rest => format!("-{}", parts.len() - place),
                _ => place.to_string(),
            };
            places_in(part, &format!("{at}.{of}{place}"), places);
        }
    };
    // Another variant's part is another.
    let of = |path: &syn::Path| {
        let last = path.segments.last();
        last.map_or(String::new(), |last| name_of(&last.ident) + ".")
    };
    match stripped(pattern) {
        syn::Pat::Ident(ident) => {
            // A constant's name and a variant's, `None`, bind nothing.
            let name = name_of(&ident.ident);
            if !name.starts_with(char::is_uppercase) {
                places.entry(name).or_default().insert(at.to_owned());
            }
            if let Some((_, inner)) = &ident.subpat {
                places_in(inner, at, places);
            }
        }
        syn::Pat::Tuple(parts) => within("", &parts.elems),
        syn::Pat::Slice(parts) => within("", &parts.elems),
        syn::Pat::TupleStruct(parts) => within(&of(&parts.path), &parts.elems),
        syn::Pat::Struct(parts) => {
            for field in &parts.fields {
                let at = format!("{at}.{}{}", of(&parts.path), member(&field.member));
                places_in(&field.pat, &at, places);
            }
        }
        syn::Pat::Or(cases) => {
            for case in &cases.cases {
                places_in(case, at, places);
            }
        }
        _ => {}
    }
}

/// The name that `pattern` gives the whole of its value, as `other` and `other
/// @ Err(_)` do, but for a constant's, `LATE`, and a variant's, `None`.
fn names_all(pattern: &syn::Pat) -> Option<String> {
    let syn::Pat::Ident(ident) = stripped(pattern) else {
        return None;
    };
    Some(name_of(&ident.ident)).filter(|name| !name.starts_with(char::is_uppercase))
}

/// The name of a field: its place, as `0`, where it has none.
fn member(member: &syn::Member) -> String {
    match member {
        syn::Member::Named(name) => name_of(name),
        syn::Member::Unnamed(place) => place.index.to_string(),
    }
}

/// The last two names of `path`, if it has two.
fn last_two(path: &syn::Path) -> Option<(String, String)> {
    let mut names = path
        .segments
        .iter()
        .rev()
        .map(|segment| name_of(&segment.ident));
    let last = names.next()?;
    Some((names.next()?, last))
}

/// Adds to a scope the names that the patterns of what it walks bind, and those
/// that they may: a name alone, such as `None`, may be a constant's instead, and
/// a macro, as in `let bind!(check) = …;`, may bind any.
struct Bound<'a>(&'a mut Scope);

impl<'ast> Visit<'ast> for Bound<'_> {
    fn visit_pat(&mut self, pattern: &'ast syn::Pat) {
        if let syn::Pat::Macro(_) = pattern {
            self.0.bound_by_macro = true;
            self.0.origins.clear();
        }
        syn::visit::visit_pat(self, pattern);
    }

    fn visit_pat_ident(&mut self, ident: &'ast syn::PatIdent) {
        let name = name_of(&ident.ident);
        self.0.origins.remove(&name);
        self.0.values.insert(name);
        syn::visit::visit_pat_ident(self, ident);
    }
}

/// The names that what `walk` walks binds, anywhere in it.
fn bound_in(walk: impl FnOnce(&mut Bound<'_>)) -> Scope {
    let mut scope = Scope::default();
    walk(&mut Bound(&mut scope));
    scope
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
    scope.values.extend(values.into_iter().map(name_of));
    scope.types.extend(types.into_iter().map(name_of));
}

/// The attributes of `stmt`.
fn statement_attributes(stmt: &syn::Stmt) -> &[syn::Attribute] {
    match stmt {
        syn::Stmt::Local(local) => &local.attrs,
        syn::Stmt::Item(item) => item_attributes(item),
        syn::Stmt::Expr(expr, _) => expr_attributes(expr).unwrap_or_default(),
        syn::Stmt::Macro(mac) => &mac.attrs,
    }
}

/// The attributes of `expr`, inner ones included; `None` for an
/// expression whose attributes the check does not know where to find.
fn expr_attributes(expr: &syn::Expr) -> Option<&[syn::Attribute]> {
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

/// What a `cfg!` in `expr`, a condition, makes of it in every build without
/// `test`: `None` where it holds none, and otherwise what `expr` is, where it
/// is a `cfg!`, or not one, that is the same in each of them.
fn chosen(expr: &syn::Expr) -> Option<Option<bool>> {
    struct Held(bool);
    impl<'ast> Visit<'ast> for Held {
        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            self.0 |= is_cfg(mac) || holds_cfg(mac.tokens.clone());
        }
    }
    match expr {
        syn::Expr::Paren(inner) => return chosen(&inner.expr),
        // Of a truth value, `!` is the only one.
        syn::Expr::Unary(inner) => {
            return chosen(&inner.expr).map(|value| value.map(|value| !value));
        }
        syn::Expr::Macro(mac) if is_cfg(&mac.mac) => {
            return Some(integrations::outside_tests(mac.mac.tokens.clone()));
        }
        _ => {}
    }
    let mut held = Held(false);
    held.visit_expr(expr);
    held.0.then_some(None)
}

/// Whether what a function that returns `ty` answers, at once or later,
/// holds nothing but the error that it may be: a `Result` of `()`, as
/// `Result<(), AppError>` and `impl Future<Output = Result<()>>` say. Any
/// other, as `Result<bool, AppError>` and `Option<Result<(), AppError>>`,
/// may hold a refusal that it does not end with.
fn only_an_error(ty: &syn::Type) -> bool {
    // The last type argument, or associated type, of what does its work
    // later: `Output` of a future, `T` of a `BoxFuture<'_, T>`.
    let of_the_last = |arguments: &syn::PathArguments| match arguments {
        syn::PathArguments::AngleBracketed(arguments) => match arguments.args.last() {
            Some(syn::GenericArgument::Type(ty)) => only_an_error(ty),
            Some(syn::GenericArgument::AssocType(later)) => only_an_error(&later.ty),
            _ => false,
        },
        _ => false,
    };
    let later = |bounds: &syn::punctuated::Punctuated<syn::TypeParamBound, syn::Token![+]>| {
        bounds.iter().any(|bound| match bound {
            syn::TypeParamBound::Trait(bound) => bound
                .path
                .segments
                .last()
                .is_some_and(|last| of_the_last(&last.arguments)),
            _ => false,
        })
    };
    match ty {
        syn::Type::Paren(inner) => only_an_error(&inner.elem),
        syn::Type::ImplTrait(ty) => later(&ty.bounds),
        syn::Type::TraitObject(ty) => later(&ty.bounds),
        syn::Type::Path(ty) => ty.path.segments.last().is_some_and(|last| {
            let name = name_of(&last.ident);
            if !name.ends_with("Result") {
                return (names::later(&name) || ["Box", "Pin"].contains(&name.as_str()))
                    && of_the_last(&last.arguments);
            }
            matches!(&last.arguments, syn::PathArguments::AngleBracketed(arguments)
                if matches!(arguments.args.first(),
                    Some(syn::GenericArgument::Type(syn::Type::Tuple(held)))
                        if held.elems.is_empty()))
        }),
        _ => false,
    }
}

/// Whether the function whose signature is `sig` returns nothing.
fn answers_nothing(sig: &syn::Signature) -> bool {
    match &sig.output {
        syn::ReturnType::Default => true,
        syn::ReturnType::Type(_, ty) => {
            matches!(&**ty, syn::Type::Tuple(nothing) if nothing.elems.is_empty())
        }
    }
}

/// Whether `mac` is `cfg!(…)`.
fn is_cfg(mac: &syn::Macro) -> bool {
    mac.path
        .segments
        .last()
        .is_some_and(|last| name_of(&last.ident) == "cfg")
}

/// Whether `tokens`, a macro's arguments, hold a `cfg!`.
fn holds_cfg(tokens: proc_macro2::TokenStream) -> bool {
    use proc_macro2::TokenTree;

    let mut named = false;
    tokens.into_iter().any(|token| {
        let names = matches!(&token, TokenTree::Ident(ident) if name_of(ident) == "cfg");
        let after_it = std::mem::replace(&mut named, names);
        match token {
            TokenTree::Group(group) => holds_cfg(group.stream()),
            TokenTree::Punct(punct) => after_it && punct.as_char() == '!',
            TokenTree::Ident(_) | TokenTree::Literal(_) => false,
        }
    })
}

impl Calls<'_> {
    /// Whether every build without `test` keeps what `attrs` are on.
    fn always(&self, attrs: &[syn::Attribute]) -> bool {
        integrations::always_compiled(attrs, self.taken)
    }

    /// Whether some build without `test` keeps it.
    fn compiles(&self, attrs: &[syn::Attribute]) -> bool {
        integrations::compiled(attrs, Build::OutsideTests, self.taken)
    }

    /// The statements of `block` that some build without `test` keeps.
    fn compiled<'a>(&self, block: &'a syn::Block) -> Vec<&'a syn::Stmt> {
        let stmts = block.stmts.iter();
        stmts
            .filter(|stmt| self.compiles(statement_attributes(stmt)))
            .collect()
    }

    /// Which builds without `test` keep it, as [`led_to`] says.
    fn kept(&self, attrs: &[syn::Attribute]) -> Option<bool> {
        self.compiles(attrs).then(|| self.always(attrs))
    }

    /// Walks, with `walk`, what the builds that `led` says come to, as
    /// [`led_to`] does: what it calls counts only where each does.
    fn where_led(&mut self, led: Option<bool>, walk: impl FnOnce(&mut Self)) {
        let Some(always) = led else { return };
        let before = self.counted;
        self.counted &= always;
        walk(self);
        self.counted = before;
    }

    /// Takes note of `call`, which the body makes at `span`, of what `name`
    /// names.
    fn make(&mut self, call: Call, name: &str, span: proc_macro2::Span) {
        let lost = if self.fate.error == Heed::Drops {
            Some(Lost::Refusal)
        } else {
            (name == FIRST && self.fate.other == Heed::Drops).then_some(Lost::Permissions)
        };
        if let Some(lost) = lost {
            self.dropped.push((call.clone(), line(span), lost));
        }
        // What an `async` block hides, the body does not learn of where it
        // drops all but the block's error.
        let hidden = self.fate.error == Heed::Hides && self.block.other == Heed::Drops;
        if self.counted && !hidden {
            self.calls.push((call, self.fate));
        }
    }

    /// Walks, with `walk`, what the body does `fate` with the value of.
    fn within(&mut self, fate: Fate, walk: impl FnOnce(&mut Self)) {
        let before = std::mem::replace(&mut self.fate, fate);
        walk(self);
        self.fate = before;
    }

    /// Walks `expr`, with whose value the body does `fate`.
    fn value(&mut self, expr: &syn::Expr, fate: Fate) {
        self.within(fate, |calls| calls.visit_expr(expr));
    }

    /// Walks, with `walk`, what does its work apart from the body, whose calls
    /// do not count, and with whose own answer something does `fate`.
    fn apart(&mut self, fate: Fate, walk: impl FnOnce(&mut Self)) {
        let block = std::mem::replace(&mut self.block, fate);
        self.where_led(Some(false), |calls| calls.within(fate, walk));
        self.block = block;
    }

    /// Whether `pattern` gives what it takes the type of the kernel's
    /// `Authorizer`.
    fn typed(&self, pattern: &syn::Pat) -> bool {
        matches!(pattern, syn::Pat::Type(typed)
            if self.names.is_the_authorizer(&typed.ty, &self.parameters))
    }

    /// What the body does with an argument of a function, with whose answer
    /// it does [`Self::fate`]: the function may put it in what it answers.
    fn of_an_argument(&self) -> Fate {
        if self.fate.error == Heed::Drops {
            Fate::DROPPED
        } else {
            Fate::HEEDED
        }
    }

    /// Whether `given`, what a method puts in the place of an error or a closure
    /// that answers it, may plainly be no refusal: it [`allows`], or the closure
    /// comes to its end, and so to a `()`, after no more than a log.
    fn stands_in(&self, given: &syn::Expr) -> bool {
        let syn::Expr::Closure(closure) = given else {
            return allows(given);
        };
        let ways = self.ways(&closure.body, Place::of(Fate::ANSWERED));
        ways.goes_on.contains(&Vec::new()) || allows(given)
    }

    /// What the body does with what `call`, a method's, is called on.
    fn of_the_receiver(&self, call: &syn::ExprMethodCall) -> Fate {
        let Fate { error, other } = self.fate;
        let taken = of_what_it_takes(call);
        match name_of(&call.method).as_str() {
            // These two panic where it is an error, and give what it holds
            // otherwise.
            "expect" | "unwrap" => Fate {
                error: Heed::Ends,
                other: self.fate.whole(),
            },
            // A future's give the function all of its answer.
            "map" | "then" if is_a_future(&call.receiver) => {
                Fate::of(self.of_an_argument().error.min(taken))
            }
            "map" | "map_ok" => Fate {
                error,
                other: other.min(taken),
            },
            "and_then" => Fate {
                error,
                other: taken,
            },
            "is_ok_and" => Fate {
                error: self.of_an_argument().error,
                other: taken,
            },
            // What it holds otherwise is lost.
            "err" | "is_err" | "is_err_and" | "is_ok" => Fate {
                error: self.of_an_argument().error,
                other: Heed::Drops,
            },
            // Where it is an error, the body goes on with what these give, or
            // with nothing, the default of all that the `Authorizer`'s holds.
            "map_or" | "map_or_else" | "or" | "or_else" | "unwrap_or" | "unwrap_or_else"
            | "unwrap_or_default"
                if call
                    .args
                    .first()
                    .map_or_else(|| asks(&call.receiver), |given| self.stands_in(given)) =>
            {
                Fate {
                    error: Heed::Drops,
                    other,
                }
            }
            name if HANDS_ON.contains(&name) => self.fate,
            _ => self.of_an_argument(),
        }
    }

    /// Walks `expr`, whose value the first of `cases` that matches it takes:
    /// a tuple's, or that of a `join!`, one part after another, as in `let
    /// (_, order) = (asked.await, loaded.await);`.
    fn given(&mut self, cases: &[Case<'_>], expr: &syn::Expr) {
        // Which of them takes it, a `cfg!` beside the answer may choose.
        if cases.iter().any(|case| case.refutable) && chosen(expr).is_some() {
            return self.value(expr, Fate::DROPPED);
        }
        let cases: Vec<Case<'_>> = cases
            .iter()
            .flat_map(|case| {
                let patterns = case.pattern.map(alternatives).unwrap_or_default();
                let ok = |pattern: &syn::Pat| held(pattern).is_some_and(|(ok, _)| ok);
                // One that takes an `Ok(…)` and an error alike tells neither
                // from the other, as `_` does not: `Ok(_) | Err(_)`.
                let alike = patterns.iter().any(|pattern| ok(pattern))
                    && patterns
                        .iter()
                        .any(|pattern| !ok(pattern) && drops(pattern, false));
                let patterns = if alike || patterns.is_empty() {
                    vec![None]
                } else {
                    patterns.into_iter().map(Some).collect()
                };
                let one = |pattern| Case {
                    pattern,
                    ..case.clone()
                };
                patterns.into_iter().map(one).collect::<Vec<_>>()
            })
            .collect();
        let arguments: Vec<syn::Expr>;
        let elements: Vec<&syn::Expr> = match expr {
            syn::Expr::Paren(inner) => return self.given(&cases, &inner.expr),
            syn::Expr::Reference(inner) => return self.given(&cases, &inner.expr),
            syn::Expr::Tuple(tuple) => tuple.elems.iter().collect(),
            syn::Expr::Macro(mac) => match self.run_by(&mac.mac) {
                Some((name, given)) if name == "join" => {
                    arguments = given;
                    arguments.iter().collect()
                }
                _ => Vec::new(),
            },
            syn::Expr::Await(later) => joined(&later.base).unwrap_or_default(),
            _ => Vec::new(),
        };
        let count = elements.len();
        for (place, element) in elements.into_iter().enumerate() {
            let parts: Vec<Case<'_>> = cases
                .iter()
                .map(|case| {
                    let of = |place| case.pattern.and_then(|pattern| part(pattern, place, count));
                    let mut others = (0..count).filter(|other| *other != place).filter_map(of);
                    Case {
                        pattern: of(place),
                        partly: case.partly || others.any(|part| !takes_any(part)),
                        ..case.clone()
                    }
                })
                .collect();
            self.given(&parts, element);
        }
        if count == 0 {
            let cases: Vec<Case<'_>> = cases.iter().map(|case| self.told(case)).collect();
            self.value(expr, taken_by(&cases));
        }
    }

    /// `case`, with its ways told apart by whether the value is an error, where
    /// it is an arm that gives the whole of that a name, as `other => other?`.
    fn told<'a>(&self, case: &Case<'a>) -> Case<'a> {
        let named = case.pattern.and_then(names_all);
        let (Some(name), Some((arm, place))) = (named, case.arm) else {
            return case.clone();
        };
        let within = bound_in(|bound| bound.visit_expr(&arm.body));
        if within.takes(&name) {
            return case.clone();
        }
        let where_an_error = |error| {
            let answer = Some((name.as_str(), error));
            self.ways_of(arm, Place { answer, ..place }).of(arm)
        };
        Case {
            ways: where_an_error(false),
            refused: Some(where_an_error(true)),
            ..case.clone()
        }
    }

    /// The ways through `expr`, a branch of the body or a part of one, which
    /// stands at `place`.
    fn ways(&self, expr: &syn::Expr, place: Place<'_>) -> Ways {
        use syn::Expr;
        let read = |expr: &Expr| self.ways(expr, place.with(None));
        // What the body does with an error that is given there, if it does
        // anything.
        let error = place.fate.map(|fate| fate.error);
        let error = error.filter(|heed| *heed != Heed::Drops);
        // Of the answer that has a name there, the case says which it is.
        if let Some(refused) = place.answers(expr) {
            return match error.filter(|_| refused) {
                Some(heed) => Ways::failing(heed),
                None => self.gives(expr, place),
            };
        }
        let ways = match expr {
            // The value of these is that of a part of them.
            Expr::Paren(inner) => self.ways(&inner.expr, place),
            Expr::Block(block) => self.ways_in(&block.block, place),
            Expr::Unsafe(block) => self.ways_in(&block.block, place),
            Expr::If(branch) => {
                let then = self.ways_in(&branch.then_branch, place);
                let otherwise = self.ways_else(branch, place);
                read(&branch.cond).then(self.either_of(&branch.cond, then, otherwise))
            }
            Expr::Match(matched) => {
                let arms = matched.arms.iter().filter(|arm| self.compiles(&arm.attrs));
                let arms = arms.map(|arm| self.ways_of(arm, place));
                let arms = arms.fold(Ways::default(), Ways::or);
                read(&matched.expr).then(arms.after(asks(&matched.expr)))
            }
            // A loop, as if it ran.
            Expr::ForLoop(looped) => {
                read(&looped.expr).then(self.ways_in(&looped.body, place.in_a_loop()))
            }
            Expr::While(looped) => {
                read(&looped.cond).then(self.ways_in(&looped.body, place.in_a_loop()))
            }
            Expr::Loop(looped) => self.ways_in(&looped.body, place.in_a_loop()),
            Expr::Break(out) if place.looped && out.label.is_none() => {
                out.expr.as_deref().map_or_else(Ways::on, read)
            }
            Expr::Continue(on) if place.looped && on.label.is_none() => Ways::on(),
            Expr::Return(returned) => {
                let answered = place.with(Some(self.block));
                let given = returned.expr.as_deref();
                given
                    .map_or_else(Ways::on, |given| self.ways(given, answered))
                    .out()
            }
            Expr::Try(tried) => match place.answers(&tried.expr) {
                Some(true) => Ways::failing(self.block.error),
                Some(false) => Ways::on(),
                None => {
                    // It goes on with what that holds otherwise.
                    let other = if place.drops() {
                        Heed::Drops
                    } else {
                        Heed::Heeds
                    };
                    let error = self.block.error;
                    self.ways(&tried.expr, place.with(Some(Fate { error, other })))
                        .or(Ways::failing(error))
                        .then(self.gives(expr, place))
                }
            },
            Expr::Macro(mac) if self.logs(&mac.mac) => Ways::on(),
            Expr::Macro(mac) if self.reads(&mac.mac) => {
                // What `matches!` tests may do something, as an ask does.
                let matched = self.matched(&mac.mac);
                matched
                    .map_or_else(Ways::on, |matched| read(&matched.value))
                    .then(self.gives(expr, place))
            }
            // `_` drops what it is given.
            Expr::Assign(assign) if matches!(*assign.left, Expr::Infer(_)) => {
                self.ways(&assign.right, place.with(Some(Fate::DROPPED)))
            }
            _ if error.is_some() && is_an_error(expr) => Ways {
                fails: error,
                ..Ways::default()
            },
            _ => match read_by(expr, place.drops()) {
                Some(parts) => {
                    let parts = parts.into_iter().map(read);
                    parts
                        .fold(Ways::on(), Ways::then)
                        .then(self.gives(expr, place))
                }
                None => acts(expr),
            },
        };
        self.where_kept(expr_attributes(expr).unwrap_or_default(), ways)
    }

    /// The way to the end of `expr`, which reads what it gives at `place`.
    fn gives(&self, expr: &syn::Expr, place: Place<'_>) -> Ways {
        let mut ways = Ways::on();
        let Some(fate) = place.fate else { return ways };
        // An answer that is no refusal is an `Ok(())`, whatever its name is.
        let answered = place.answers(expr) == Some(false);
        // Anything but an `Ok(…)` may be an error.
        let ok = answered || given_to("Ok", expr).is_some();
        let given = if ok { fate.other } else { fate.error };
        if given != Heed::Drops {
            let words = if answered {
                vec![Word::Name("Ok".to_owned())]
            } else {
                spelled(expr)
            };
            ways.goes_on = BTreeSet::from([words]);
        }
        // Of an `Ok(…)` with which it ends, or of which it looks at the error
        // alone, it learns nothing.
        ways.allows = ok && fate.error != Heed::Drops && fate.other != Heed::Heeds;
        ways
    }

    /// Those from the start of `block`, which stands at `place`, to its end.
    fn ways_in(&self, block: &syn::Block, place: Place<'_>) -> Ways {
        let dropped = place.with(Some(Fate::DROPPED));
        let mut stmts = self.compiled(block).into_iter().peekable();
        let mut ways = Ways::on();
        while let Some(stmt) = stmts.next() {
            ways = ways.then(match stmt {
                syn::Stmt::Local(local) => {
                    let bound = local.init.as_ref().map_or_else(Ways::on, |init| {
                        let drops = matches!(local.pat, syn::Pat::Wild(_));
                        let given = drops.then_some(Fate::DROPPED);
                        let bound = self.ways(&init.expr, place.with(given));
                        let otherwise = init.diverge.as_ref();
                        bound.then(otherwise.map_or_else(Ways::on, |(_, otherwise)| {
                            let otherwise = self.ways(otherwise, dropped);
                            Ways::on().or(otherwise.after(asks(&init.expr)))
                        }))
                    });
                    self.where_kept(&local.attrs, bound)
                }
                syn::Stmt::Item(_) => Ways::on(),
                // The last expression is what the block gives.
                syn::Stmt::Expr(expr, None) if stmts.peek().is_none() => self.ways(expr, place),
                syn::Stmt::Expr(expr, _) => self.ways(expr, dropped),
                syn::Stmt::Macro(mac) if self.logs(&mac.mac) || self.reads(&mac.mac) => Ways::on(),
                syn::Stmt::Macro(mac) => self.where_kept(&mac.attrs, Ways::acting()),
            });
        }
        ways
    }

    /// Those of `arm`, of a `match` at `place`, from its guard on.
    fn ways_of(&self, arm: &syn::Arm, place: Place<'_>) -> Ways {
        let body = self.ways(&arm.body, place);
        match &arm.guard {
            Some((_, guard)) => self
                .ways(guard, place.with(None))
                .then(body.after(self.asked_where(guard, true))),
            None => body,
        }
    }

    /// Those of what `branch`, at `place`, does where its condition does not
    /// hold.
    fn ways_else(&self, branch: &syn::ExprIf, place: Place<'_>) -> Ways {
        let otherwise = branch.else_branch.as_ref();
        otherwise.map_or_else(Ways::on, |(_, otherwise)| self.ways(otherwise, place))
    }

    /// `ways`, those of what `attrs` are on, and on past it where some build
    /// without `test` leaves it out.
    fn where_kept(&self, attrs: &[syn::Attribute], ways: Ways) -> Ways {
        match self.kept(attrs) {
            None => Ways::on(),
            Some(false) => ways.or(Ways::on()),
            Some(true) => ways,
        }
    }

    /// Whether the body has plainly asked, wherever `cond`, a condition, is
    /// `side`: where `a && b` holds, in `a` or in `b`, and where it does not,
    /// both where `a` does not, and where that does and `b` does not.
    fn asked_where(&self, cond: &syn::Expr, side: bool) -> bool {
        match cond {
            syn::Expr::Paren(inner) => self.asked_where(&inner.expr, side),
            syn::Expr::Unary(not) => self.asked_where(&not.expr, !side),
            syn::Expr::Let(binding) => asks(&binding.expr),
            syn::Expr::Binary(both) if joins(&both.op).is_some() => {
                let and = joins(&both.op) == Some(true);
                let asked = |of, side| self.asked_where(of, side);
                let in_either = asked(&both.left, and) || asked(&both.right, side);
                in_either && (side == and || asked(&both.left, side))
            }
            // What `ask.is_err()` tells, for one.
            syn::Expr::MethodCall(call) => asks(&call.receiver),
            syn::Expr::Macro(mac) => self
                .matched(&mac.mac)
                .is_some_and(|matched| asks(&matched.value)),
            _ => false,
        }
    }

    /// The ways from `cond`, a condition: `then` where it holds, and
    /// `otherwise` where it does not.
    fn either_of(&self, cond: &syn::Expr, then: Ways, otherwise: Ways) -> Ways {
        let then = then.after(self.asked_where(cond, true));
        then.or(otherwise.after(self.asked_where(cond, false)))
    }

    /// Walks `cond`, a condition, from which the body takes the ways `then`
    /// where it holds, and `otherwise` where it does not.
    fn tested(&mut self, cond: &syn::Expr, then: &Ways, otherwise: &Ways) {
        match cond {
            syn::Expr::Paren(inner) => self.tested(&inner.expr, then, otherwise),
            // Of a truth value, `!` is the only one that an ask may be under.
            syn::Expr::Unary(not) => self.tested(&not.expr, otherwise, then),
            syn::Expr::Let(binding) => self.binding(binding, then, otherwise),
            syn::Expr::Binary(both) if joins(&both.op).is_some() => {
                let and = joins(&both.op) == Some(true);
                // `&&` and `||` come to the second only where it decides, and
                // `&` and `|` run both.
                let lazy = matches!(both.op, syn::BinOp::And(_) | syn::BinOp::Or(_));
                for (side, other, leaves) in [
                    (&both.left, &both.right, true),
                    (&both.right, &both.left, !lazy),
                ] {
                    // Where one that must hold does, or one that may does not,
                    // the other decides, unless it is the same in each build.
                    let decides = leaves && !matches!(chosen(other), Some(Some(_)));
                    let either = decides.then(|| {
                        let ways = self.either_of(other, then.clone(), otherwise.clone());
                        if lazy {
                            self.ways(other, Place::READ).then(ways)
                        } else {
                            ways
                        }
                    });
                    let either = either.as_ref();
                    let holds = either.filter(|_| and).unwrap_or(then);
                    let fails = either.filter(|_| !and).unwrap_or(otherwise);
                    self.where_led(depends_on(both, side), |calls| {
                        calls.tested(side, holds, fails);
                    });
                }
            }
            syn::Expr::MethodCall(call)
                if ["is_err", "is_err_and", "is_ok", "is_ok_and"]
                    .contains(&name_of(&call.method).as_str()) =>
            {
                let fate = match name_of(&call.method).as_str() {
                    // What it holds otherwise is lost.
                    "is_err" => Fate {
                        error: then.heed(Some(otherwise), true),
                        other: Heed::Drops,
                    },
                    "is_ok" => Fate {
                        error: otherwise.heed(Some(then), true),
                        other: Heed::Drops,
                    },
                    "is_ok_and" => Fate {
                        error: otherwise.heed(Some(then), true),
                        other: of_what_it_takes(call),
                    },
                    // A refusal that the function does not hold for goes where
                    // an allowed call does.
                    _ => Fate::DROPPED,
                };
                self.value(&call.receiver, fate);
                for function in &call.args {
                    self.value(function, Fate::HEEDED);
                }
            }
            _ => {
                let matched = match cond {
                    syn::Expr::Macro(mac) => self.matched(&mac.mac),
                    _ => None,
                };
                if let Some(matched) = matched {
                    // As `if let` does.
                    let matches = Case {
                        guarded: matched.guarded,
                        ..Case::of(Some(&matched.pattern), then)
                    };
                    self.given(&[matches, Case::of(None, otherwise)], &matched.value);
                } else if then.goes_on_as(otherwise) && otherwise.goes_on_as(then) {
                    // Whichever side a refusal takes, it may go on as the other
                    // does.
                    self.value(cond, Fate::DROPPED);
                } else {
                    self.value(cond, Fate::HEEDED);
                }
            }
        }
    }

    /// Walks `binding`, a `let` in a condition, from which the body takes the
    /// ways `then` where its pattern matches, and `otherwise` where it does not.
    fn binding(&mut self, binding: &syn::ExprLet, then: &Ways, otherwise: &Ways) {
        let origin = self.origin(&binding.expr);
        let matches = Case::of(Some(&binding.pat), then);
        self.given(&[matches, Case::of(None, otherwise)], &binding.expr);
        self.bind(&binding.pat, origin.as_ref());
    }

    /// What `mac` tests, and by what, if it is std's `matches!`.
    fn matched(&self, mac: &syn::Macro) -> Option<Matched> {
        if called(mac)? != "matches" || self.macros.may_have("matches") {
            return None;
        }
        let read = |input: syn::parse::ParseStream<'_>| {
            let value = input.parse()?;
            input.parse::<syn::Token![,]>()?;
            let pattern = syn::Pat::parse_multi_with_leading_vert(input)?;
            let guarded = input.peek(syn::Token![if]);
            input.parse::<proc_macro2::TokenStream>()?;
            Ok(Matched {
                value,
                pattern,
                guarded,
            })
        };
        mac.parse_body_with(read).ok()
    }

    /// Whether `mac` is one of [`LOGS`], and none that the crate declares. What
    /// a `use … as error` names so is a module or a type, or logs too.
    fn logs(&self, mac: &syn::Macro) -> bool {
        called(mac).is_some_and(|name| {
            LOGS.contains(&name.as_str()) && !self.macros.declared.contains(&name)
        })
    }

    /// Whether `mac` is one of [`READS`], and none of the crate's own.
    fn reads(&self, mac: &syn::Macro) -> bool {
        called(mac)
            .is_some_and(|name| READS.contains(&name.as_str()) && !self.macros.may_have(&name))
    }

    /// The name and the arguments of `mac`, where it runs them in every build
    /// ([`RUNS`]) and they are expressions, as in `try_join!(a, b)`: they are
    /// only tokens.
    fn run_by(&self, mac: &syn::Macro) -> Option<(String, Vec<syn::Expr>)> {
        let name = called(mac)?;
        if !RUNS.contains(&name.as_str()) || self.macros.may_have(&name) {
            return None;
        }
        let arguments = mac
            .parse_body_with(
                syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
            )
            .ok()?;
        Some((name, arguments.into_iter().collect()))
    }
}

/// Each expression that is not named here drops what it is made of where its
/// own value is dropped, and heeds it otherwise, as a function that is given
/// an answer does.
impl<'ast> Visit<'ast> for Calls<'_> {
    fn visit_block(&mut self, block: &'ast syn::Block) {
        let stmts = self.compiled(block);
        // The items of a block take their names in all of it, from its
        // start; a `let` takes its from the next statement.
        let mut scope = Scope::default();
        for stmt in &stmts {
            if let syn::Stmt::Item(item) = stmt {
                declares(item, &mut scope);
            }
        }
        self.scopes.push(scope);
        let mut rest = stmts.as_slice();
        while let [stmt, after @ ..] = rest {
            let given = match stmt {
                syn::Stmt::Expr(_, semicolon) => semicolon.is_none(),
                syn::Stmt::Macro(mac) => mac.semi_token.is_none(),
                _ => false,
            };
            // The last expression is the value of the block, as each of those
            // is that `cfg`s choose from; that of any other statement is
            // dropped. A body that ends with a statement answers nothing.
            let chosen = |stmt: &&syn::Stmt| !self.always(statement_attributes(stmt));
            let last = after.is_empty() || rest.iter().all(chosen);
            let fate = match self.fate {
                fate if given && last => fate,
                _ if !after.is_empty() => Fate::DROPPED,
                Fate::ANSWERED | Fate::DONE => Fate::DONE,
                _ => Fate::DROPPED,
            };
            self.within(fate, |calls| calls.visit_stmt(stmt));
            rest = after;
        }
        self.scopes.pop();
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        match stmt {
            syn::Stmt::Local(local) => {
                let kept = self.kept(&local.attrs);
                let mut origin = None;
                if let Some(init) = &local.init {
                    origin = self.origin(&init.expr);
                    let bound = Case {
                        pattern: Some(&local.pat),
                        refutable: init.diverge.is_some(),
                        always: true,
                        guarded: false,
                        partly: false,
                        ways: Ways::acting(),
                        refused: None,
                        arm: None,
                    };
                    let otherwise = init.diverge.as_ref().map(|(_, otherwise)| Case {
                        pattern: None,
                        ways: self.ways(otherwise, Place::of(Fate::DROPPED)),
                        ..bound.clone()
                    });
                    let cases: Vec<Case<'_>> = [bound].into_iter().chain(otherwise).collect();
                    self.where_led(kept, |calls| {
                        calls.given(&cases, &init.expr);
                        if let Some((_, otherwise)) = &init.diverge {
                            let always = chosen(&init.expr).is_none();
                            calls.where_led(Some(always), |calls| calls.visit_expr(otherwise));
                        }
                    });
                }
                if self.typed(&local.pat) {
                    origin = Some(Origin::Typed);
                }
                // Where only some builds bind its names, they may be others'.
                if let Some(always) = kept {
                    self.bind(&local.pat, origin.as_ref().filter(|_| always));
                }
            }
            // An item's calls are its own, whether or not the body calls it.
            syn::Stmt::Item(_) => {}
            syn::Stmt::Expr(expr, _) => self.visit_expr(expr),
            syn::Stmt::Macro(mac) => {
                self.where_led(self.kept(&mac.attrs), |calls| calls.visit_macro(&mac.mac));
            }
        }
    }

    fn visit_item(&mut self, _: &'ast syn::Item) {}

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        let kept = expr_attributes(expr).and_then(|attrs| self.kept(attrs));
        self.where_led(kept, |calls| syn::visit::visit_expr(calls, expr));
    }

    fn visit_field_value(&mut self, field: &'ast syn::FieldValue) {
        self.where_led(self.kept(&field.attrs), |calls| {
            syn::visit::visit_field_value(calls, field);
        });
    }

    /// What becomes of what a closure answers, what calls it decides.
    fn visit_expr_closure(&mut self, closure: &'ast syn::ExprClosure) {
        self.scopes.push(Scope::default());
        for input in &closure.inputs {
            let typed = self.typed(input).then_some(Origin::Typed);
            self.bind(input, typed.as_ref());
        }
        self.apart(Fate::HEEDED, |calls| calls.visit_expr(&closure.body));
        self.scopes.pop();
    }

    fn visit_expr_try(&mut self, tried: &'ast syn::ExprTry) {
        let fate = Fate {
            error: self.block.error,
            other: self.fate.whole(),
        };
        self.value(&tried.expr, fate);
    }

    fn visit_expr_return(&mut self, returned: &'ast syn::ExprReturn) {
        if let Some(expr) = &returned.expr {
            self.value(expr, self.block);
        }
    }

    fn visit_expr_async(&mut self, later: &'ast syn::ExprAsync) {
        if self.fate.error == Heed::Drops && self.fate != Fate::DONE {
            return self.apart(Fate::ANSWERED, |calls| calls.visit_block(&later.block));
        }
        let around = std::mem::replace(&mut self.block, self.fate);
        self.visit_block(&later.block);
        self.block = around;
    }

    /// What a `break` gives is the value of the `loop` around it; of which of
    /// them, or of which block, one with a label is, the check does not tell.
    fn visit_expr_break(&mut self, broken: &'ast syn::ExprBreak) {
        if let Some(expr) = &broken.expr {
            let labelled = broken.label.is_some();
            self.value(expr, if labelled { Fate::DROPPED } else { self.broken });
        }
    }

    fn visit_expr_loop(&mut self, looped: &'ast syn::ExprLoop) {
        let broken = std::mem::replace(&mut self.broken, self.fate);
        self.within(Fate::DROPPED, |calls| calls.visit_block(&looped.body));
        self.broken = broken;
    }

    fn visit_expr_while(&mut self, looped: &'ast syn::ExprWhile) {
        self.scopes.push(Scope::default());
        // Where it holds, the loop does what it does and comes to it again, so
        // that of an `Ok(…)` there, only one that it returns is an answer.
        let again = Ways {
            leaves: true,
            ..Ways::default()
        };
        let round = self.ways_in(&looped.body, Place::of(Fate::DROPPED));
        let round = Ways {
            allows: round.allows && round.leaves,
            ..round
        };
        self.tested(&looped.cond, &round.then(again), &Ways::on());
        self.where_led(led_to(chosen(&looped.cond), true), |calls| {
            calls.within(Fate::DROPPED, |calls| calls.visit_block(&looped.body));
        });
        self.scopes.pop();
    }

    fn visit_expr_for_loop(&mut self, looped: &'ast syn::ExprForLoop) {
        self.value(&looped.expr, Fate::HEEDED);
        self.scopes.push(Scope::default());
        self.bind(&looped.pat, None);
        self.where_led(Some(chosen(&looped.expr).is_none()), |calls| {
            calls.within(Fate::DROPPED, |calls| calls.visit_block(&looped.body));
        });
        self.scopes.pop();
    }

    fn visit_expr_let(&mut self, binding: &'ast syn::ExprLet) {
        self.binding(binding, &Ways::acting(), &Ways::acting());
    }

    fn visit_expr_if(&mut self, branch: &'ast syn::ExprIf) {
        // Neither side of one that a `cfg!` chooses is in every build, but
        // where it chooses alike in each of those without `test`.
        let chosen = chosen(&branch.cond);
        // What `if let` binds, as a chain of `let`s may, is bound in its
        // condition's rest and its block, not after `else`.
        self.scopes.push(Scope::default());
        let place = Place::of(self.fate);
        let bound = bound_in(|bound| bound.visit_expr_if(branch));
        let then = self.ways_in(&branch.then_branch, place).apart(&bound);
        let otherwise = self.ways_else(branch, place).apart(&bound);
        self.tested(&branch.cond, &then, &otherwise);
        self.where_led(led_to(chosen, true), |calls| {
            calls.visit_block(&branch.then_branch);
        });
        self.scopes.pop();
        if let Some((_, otherwise)) = &branch.else_branch {
            self.where_led(led_to(chosen, false), |calls| calls.visit_expr(otherwise));
        }
    }

    fn visit_expr_match(&mut self, matched: &'ast syn::ExprMatch) {
        // What a `cfg!` in an arm's guard makes of it, as `chosen` says: one
        // without a guard is always taken.
        let taken = |arm: &syn::Arm| match &arm.guard {
            Some((_, guard)) => chosen(guard),
            None => Some(Some(true)),
        };
        let arms: Vec<&syn::Arm> = matched
            .arms
            .iter()
            .filter(|arm| self.compiles(&arm.attrs) && taken(arm) != Some(Some(false)))
            .collect();
        let origin = self.origin(&matched.expr);
        let place = Place::of(self.fate);
        let ways: Vec<Ways> = arms
            .iter()
            .map(|arm| self.ways_of(arm, place).of(arm))
            .collect();
        let cases: Vec<Case<'_>> = arms
            .iter()
            .zip(&ways)
            .map(|(arm, ways)| Case {
                pattern: Some(&arm.pat),
                refutable: true,
                always: self.always(&arm.attrs) && taken(arm) != Some(None),
                guarded: taken(arm).is_none(),
                partly: false,
                ways: ways.clone(),
                refused: None,
                arm: Some((*arm, place)),
            })
            .collect();
        self.given(&cases, &matched.expr);
        let mut always = chosen(&matched.expr).is_none();
        for (before, arm) in arms.iter().enumerate() {
            self.scopes.push(Scope::default());
            self.bind(&arm.pat, origin.as_ref());
            self.where_led(Some(always && self.always(&arm.attrs)), |calls| {
                if let Some((_, guard)) = &arm.guard {
                    // Where it does not hold, one of those after it may.
                    let after = ways.iter().skip(before + 1).cloned();
                    let after = after.fold(Ways::default(), Ways::or);
                    let then = calls.ways(&arm.body, place).of(arm);
                    calls.tested(guard, &then, &after);
                }
                calls.where_led(Some(taken(arm) != Some(None)), |calls| {
                    calls.visit_expr(&arm.body);
                });
            });
            self.scopes.pop();
            // Whether a build comes to those after it, a `cfg!` chooses.
            always &= arm.guard.is_none() || taken(arm).is_none();
        }
    }

    /// A field of a value, and an element, leave out the others.
    fn visit_expr_field(&mut self, field: &'ast syn::ExprField) {
        self.value(&field.base, Fate::DROPPED);
    }

    fn visit_expr_index(&mut self, index: &'ast syn::ExprIndex) {
        self.value(&index.expr, Fate::DROPPED);
        self.visit_expr(&index.index);
    }

    fn visit_expr_assign(&mut self, assign: &'ast syn::ExprAssign) {
        self.visit_expr(&assign.left);
        let dropped = drops_in(&assign.left);
        self.value(
            &assign.right,
            if dropped { Fate::DROPPED } else { Fate::HEEDED },
        );
    }

    fn visit_expr_binary(&mut self, binary: &'ast syn::ExprBinary) {
        // `refused |= …;` keeps what it is given.
        let fate = self.of_an_argument();
        let given = if assigns(&binary.op) {
            Fate::HEEDED
        } else {
            fate
        };
        self.where_led(depends_on(binary, &binary.left), |calls| {
            calls.value(&binary.left, fate);
        });
        self.where_led(depends_on(binary, &binary.right), |calls| {
            calls.value(&binary.right, given);
        });
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        let name = name_of(&call.method);
        let of = name.clone();
        let made = if is_self(&call.receiver) {
            ascii([&name]).then_some(Call::OnSelf(of))
        } else if let syn::Expr::Field(field) = &*call.receiver
            && is_self(&field.base)
        {
            let field = member(&field.member);
            ascii([&field, &name]).then_some(Call::OnField { field, name: of })
        } else if ASKS.contains(&name.as_str()) {
            self.origin(&call.receiver)
                .map(|origin| Call::Ask(origin, Some(of)))
        } else {
            None
        };
        if let Some(made) = made {
            self.make(made, &name, call.method.span());
        }
        self.value(&call.receiver, self.of_the_receiver(call));
        for argument in &call.args {
            self.value(argument, self.of_an_argument());
        }
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        let mut argument_fate = self.of_an_argument();
        if let syn::Expr::Path(path) = &*call.func {
            let names: Vec<String> = path
                .path
                .segments
                .iter()
                .map(|segment| name_of(&segment.ident))
                .collect();
            match names.last().map(String::as_str) {
                Some(name) if DROPS.contains(&name) => argument_fate = Fate::DROPPED,
                // Its answer is the error of any of them, or else what each
                // holds.
                Some("pin" | "try_join" | "try_join3" | "try_join4" | "try_join5") => {
                    argument_fate = self.fate;
                }
                _ => {}
            }
            // A path whose first name a binding or an item of the body may
            // take leads there, not to the module's.
            if let Some((name, qualifier)) = names.split_last()
                && let Some(last) = path.path.segments.last()
                && !match qualifier.first() {
                    None => self.value_taken(name),
                    Some(first) => path.qself.is_none() && self.type_taken(first),
                }
            {
                if ASKS.contains(&name.as_str()) && self.of_the_authorizer(path) {
                    self.make(Call::Ask(Origin::Typed, None), name, last.ident.span());
                } else if path.qself.is_none() && path.path.leading_colon.is_none() && ascii(&names)
                {
                    // `<T>::f(…)` and `::other::f(…)` are not followed.
                    self.make(Call::Path(names.clone()), name, last.ident.span());
                }
            }
        }
        self.visit_expr(&call.func);
        for argument in &call.args {
            self.value(argument, argument_fate);
        }
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let Some((name, arguments)) = self.run_by(mac) else {
            // Of an ask that is only logged, or that a release build skips, the
            // body learns nothing.
            if self.logs(mac) {
                self.where_led(Some(false), |calls| {
                    for argument in &logged(mac) {
                        calls.value(argument, Fate::DROPPED);
                    }
                });
            }
            return;
        };
        let (tested, fate) = match name.as_str() {
            // These panic where what they test, before the message that they
            // give only then, is a refusal.
            "assert" => (1, Fate::HEEDED),
            "assert_eq" | "assert_ne" => (2, Fate::HEEDED),
            "dbg" | "pin" | "ready" | "try_join" => (arguments.len(), self.fate),
            _ => (arguments.len(), self.of_an_argument()),
        };
        for argument in arguments.iter().take(tested) {
            self.value(argument, fate);
        }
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

/// How the function whose signature is `sig` takes `self`.
fn receiver(sig: &syn::Signature) -> Receiver {
    let Some(syn::FnArg::Receiver(receiver)) = sig.inputs.first() else {
        return Receiver::Absent;
    };
    // `syn` gives `self`, `&self` and `&mut self` their types too: `Self`,
    // `&Self` and `&mut Self`.
    let is_self = |ty: &syn::Type| matches!(ty, syn::Type::Path(path) if path.qself.is_none() && path.path.is_ident("Self"));
    match &*receiver.ty {
        syn::Type::Reference(reference) if is_self(&reference.elem) => {
            if reference.mutability.is_some() {
                Receiver::Unique
            } else {
                Receiver::Shared
            }
        }
        ty if is_self(ty) => Receiver::Value,
        _ => Receiver::Other,
    }
}

/// Whether each of `names`, as [`name_of`] gives them, is all ASCII, so
/// that the check can tell which names rustc takes for it. A call by a name
/// that is not, or through one, is not followed: `che\u{301}ck(…)`, written
/// with a combining accent, calls what `let ch\u{e9}ck = …;` binds.
fn ascii<'a>(names: impl IntoIterator<Item = &'a String>) -> bool {
    names.into_iter().all(|name| name.is_ascii())
}

/// Whether `expr` is `self`.
fn is_self(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Path(path) if path.qself.is_none() && path.path.is_ident("self"))
}

#[cfg(test)]
mod tests {
    use super::*;

    mod asks;
    mod entry_points;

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

    /// The problems that the check finds with `text` in get_invoice.rs and
    /// `others`, files by their path from the workspace's root, beside it.
    fn problems_beside(text: &str, others: &[(&str, &str)]) -> Vec<String> {
        let fixture = crate::Fixture::new();
        fixture.write(&format!("{SRC}/lib.rs"), "mod get_invoice;\n");
        fixture.write(&format!("{SRC}/get_invoice.rs"), text);
        for (path, text) in others {
            fixture.write(path, text);
        }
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
            "ADR 0033",
            "`// authorization: <reason>`",
        ]
        .into_iter()
        .chain(ASKS)
        {
            assert!(found[0].contains(advice), "{advice}: {}", found[0]);
        }

        // `decide` answers, but refuses nobody, and so does what
        // `decider_for` gives.
        for answers in [
            "self.authorizer.decide(actor, &request).await.map(|_| ())",
            "let held = self.authorizer.decider_for(actor).await?;\n        \
             held.first_denied(&each).await.map(|_| ())",
        ] {
            let decides = use_case(answers, LOAD);
            assert_eq!(problems(&[("get_invoice", &decides)]).len(), 1, "{decides}");
        }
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
use std::sync::Arc;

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
    pub(crate) authorizer: Arc<dyn Authorizer>,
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
        // path or brings it in, with a method that the caller can name.
        for (imports, owner) in [
            ("", "crate::invoices::UseCase"),
            ("", "super::invoices::UseCase"),
            ("use crate::invoices::UseCase;\n", "UseCase"),
            ("use crate::invoices::UseCase as Invoices;\n", "Invoices"),
        ] {
            for (own, other, refused) in [(ASK, never, false), (never, ASK, true)] {
                let checks = format!(
                    "{imports}{}",
                    checking(owner, own)
                        .replace("    async fn check", "    pub(crate) async fn check")
                );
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
            (
                "use std::sync::Arc;\n\nuse crate::invoices::UseCase;\n",
                "Arc<UseCase>",
                false,
            ),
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
        // Even where each variant asks: what such a module holds is never
        // certain, by a glob, a `use` or a path.
        for imports in ["use crate::lookup::*;", "use crate::lookup::readable;"] {
            assert_eq!(variants(READABLE, imports).len(), 1, "{imports}");
        }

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
    fn a_call_through_a_module_that_its_files_own_cfg_may_leave_out_does_not_ask() {
        // The review of 31306d6: no test failed with `holds` blind to a
        // file's own `#![cfg]`, which may leave its module out of a build
        // without `test`, where another crate's `lookup` answers the path,
        // as the crate root brings one in here: the check then passed each
        // of these calls.
        for (imports, function) in [
            ("", "crate::lookup::readable"),
            ("use crate::lookup::readable;", "readable"),
            ("use crate::lookup;", "lookup::readable"),
        ] {
            let text = calling(imports, function);
            for (lookup, other, refused) in [
                (
                    format!("#![cfg(feature = \"x\")]\n{READABLE}"),
                    "#[cfg(not(feature = \"x\"))]\nuse other::lookup;\n",
                    true,
                ),
                // One that every build without `test` keeps holds it.
                (format!("#![cfg(not(test))]\n{READABLE}"), "", false),
                (READABLE.to_owned(), "", false),
            ] {
                let lib = format!("mod get_invoice;\nmod lookup;\n{other}");
                let found = crate_of(&[
                    ("lib.rs", &lib),
                    ("get_invoice.rs", &text),
                    ("lookup.rs", &lookup),
                ]);
                assert_eq!(
                    found.len(),
                    usize::from(refused),
                    "{lookup}{text}{found:#?}"
                );
                assert!(
                    found.iter().all(|problem| {
                        problem.contains("`GetInvoice::execute` takes")
                            && problem.contains("a module that some builds leave out or move")
                    }),
                    "{found:#?}"
                );
            }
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

        // A glob of the module around, which brings in its private `use`s
        // too, brings in nothing that counts.
        for (used, refused) in [
            ("#[cfg(not(unix))]\nuse invoices_domain::readable;\n", true),
            ("", true),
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

    /// `Checked`, whose `check`, in an `impl` that `attributes` give, asks.
    fn checked(attributes: &str) -> String {
        format!(
            "pub struct Checked {{\n    authorizer: Arc<dyn Authorizer>,\n}}\n\n{attributes}\n{}",
            checking("Checked", ASK).replace("    async fn check", "    pub(crate) async fn check")
        )
    }

    /// `Reorder`, whose `execute` calls `self.worker.check(…)`, with
    /// `fields` its fields, after `imports`.
    fn reorder_checking(imports: &str, fields: &str) -> String {
        format!(
            "\
{imports}
pub struct Reorder {{
{fields}
}}

impl Reorder {{
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        self.worker.check(actor, id).await
    }}
}}
"
        )
    }

    #[test]
    fn an_entry_point_is_checked_whatever_its_impl_names() {
        // CodeRabbit's review of 379a883: an `impl` whose type no path of
        // the crate names, as a projection does, still has entry points,
        // and no call through its type asks.
        let queries = |owner: &str, body: &str| {
            format!(
                "\
{}
{owner} {{
    async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {body}
    }}
}}
",
                checked("").replace("Checked", "UseCase")
            )
        };
        for owner in [
            "impl Queries for <Billing as Family>::UseCase",
            "impl Queries for (UseCase, u64)",
            // A generic parameter names no type of the crate.
            "impl<UseCase: Family> Queries for UseCase",
        ] {
            for body in [
                LOAD,
                "self.check(actor, id).await",
                "Self::check(self, actor, id).await",
            ] {
                let text = queries(owner, body);
                let found = problems(&[("queries", &text)]);
                assert_eq!(found.len(), 1, "{text}{found:#?}");
                assert!(
                    found[0].contains("::execute` takes the caller's `Actor`"),
                    "{}",
                    found[0]
                );
            }
            // An ask of its own counts, but not on a field, whose type the
            // check cannot tell.
            assert_eq!(problems(&[("queries", &queries(owner, ASK))]).len(), 1);
            let ask = "Authorizer::authorize(&*self.authorizer, actor, &request).await";
            let text = queries(owner, ask);
            assert_eq!(
                problems(&[("queries", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }
        let found = problems(&[(
            "queries",
            &queries("impl Queries for <Billing as Family>::UseCase", LOAD),
        )]);
        assert!(
            found[0].contains("`UseCase::execute` takes"),
            "{}",
            found[0]
        );
        // Nor does a field whose type is a generic parameter of its struct.
        let text = format!(
            "{}\n{}",
            checked(""),
            reorder_checking("", "    worker: Checked,").replace("Reorder {", "Reorder<Checked> {")
        );
        assert_eq!(problems(&[("reorder", &text)]).len(), 1, "{text}");
    }

    #[test]
    fn a_name_that_only_a_glob_brings_in_does_not_ask() {
        // CodeRabbit's review of 379a883: a glob of a sibling does not bring
        // in its private `readable`, so the call is to another crate's, by
        // its glob; a public one may be shadowed by a macro's item; and
        // what a glob brings in is never followed.
        let private = READABLE.replace("pub(crate) async fn", "async fn");
        for (lookup, imports) in [
            (
                private.as_str(),
                "use crate::lookup::*;\nuse invoices_domain::*;",
            ),
            (READABLE, "use crate::lookup::*;\nuse invoices_domain::*;"),
            (READABLE, "use crate::lookup::*;"),
            (READABLE, "use self::super::lookup::*;"),
        ] {
            let text = calling(imports, "readable");
            let found = problems(&[("get_invoice", &text), ("lookup", lookup)]);
            assert_eq!(found.len(), 1, "{lookup}{text}");
            for advice in [
                "a name that only a glob brings in",
                "call the function by its path from `crate`",
                "or ask in the use case itself",
            ] {
                assert!(found[0].contains(advice), "{advice}: {}", found[0]);
            }
        }
        // The same of a type, and of a private type alias, whose type's
        // method asks, where another crate's glob may name another type.
        let check = "Checked::check(self.authorizer.as_ref(), actor, id).await";
        let associated = checked("").replace("check(&self,", "check(authorizer: &dyn Authorizer,");
        for (checker, call, imports) in [
            (
                associated.clone(),
                check.to_owned(),
                "use crate::checker::*;\nuse invoices_domain::*;\n",
            ),
            (
                associated.clone(),
                check.to_owned(),
                "use crate::checker::*;\n",
            ),
            (
                format!("{associated}\ntype Alias = Checked;\n"),
                check.replace("Checked::", "Alias::"),
                "use crate::checker::*;\nuse invoices_domain::*;\n",
            ),
        ] {
            let text = format!("{imports}{}", invoices(&call));
            let found = problems(&[("checker", &checker), ("invoices", &text)]);
            assert_eq!(found.len(), 1, "{checker}{text}{found:#?}");
        }
        // The same where a glob of the block may bring in what a path starts
        // with, but for `Self` and the like, which nothing takes.
        let glob = "use invoices_domain::*;\n        ";
        let path = "lookup::readable(self.authorizer.as_ref(), actor, id).await";
        for (before, refused) in [("", 0), (glob, 1)] {
            let found = with_lookup("use crate::lookup;", &format!("{before}{path}"));
            assert_eq!(found.len(), refused, "{before}{found:#?}");
        }
        for path in ["Self", "crate::get_invoice::GetInvoice"] {
            let text = use_case(&format!("{glob}{path}::check(self, actor, id).await"), ASK);
            assert_eq!(
                problems(&[("get_invoice", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }
    }

    #[test]
    fn a_type_alias_is_not_followed() {
        // CodeRabbit's review of 379a883: what an alias stands for, and
        // whether the caller may name it, the check does not establish.
        let fields = "    worker: Alias,";
        for imports in [
            "use crate::checked::Checked;\n\ntype Alias = Checked;\n",
            "use crate::checked::Alias;\n",
        ] {
            let text = reorder_checking(imports, fields);
            let found = problems(&[
                (
                    "checked",
                    &format!("{}\npub(crate) type Alias = Checked;\n", checked("")),
                ),
                ("reorder", &text),
            ]);
            assert_eq!(found.len(), 1, "{text}{found:#?}");
            assert!(found[0].contains("a type alias"), "{}", found[0]);
        }
        // Named plainly, it asks.
        let text = reorder_checking("use crate::checked::Checked;\n", "    worker: Checked,");
        assert_eq!(
            problems(&[("checked", &checked("")), ("reorder", &text)]),
            Vec::<String>::new(),
            "{text}"
        );
    }

    #[test]
    fn a_method_that_some_build_lacks_does_not_ask() {
        // CodeRabbit's review of 379a883: where a build has no `check` of
        // the type's own, a trait's in scope answers `self.worker.check(…)`,
        // through an alias or not.
        let imports =
            "use crate::checked::Checked;\nuse invoices_domain::Check;\n\ntype Alias = Checked;\n";
        for (attributes, field, refused) in [
            ("", "Checked", false),
            ("#[cfg(feature = \"x\")]", "Alias", true),
            ("#[cfg(feature = \"x\")]", "Checked", true),
            ("#[cfg(unix)]", "Checked", true),
            ("#[cfg_attr(unix, cfg(feature = \"x\"))]", "Checked", true),
        ] {
            let text = reorder_checking(imports, &format!("    worker: {field},"));
            let found = problems(&[("checked", &checked(attributes)), ("reorder", &text)]);
            assert_eq!(
                found.len(),
                usize::from(refused),
                "{attributes} {field}{found:#?}"
            );
        }
        // Versions for every build that each ask still do.
        let either = format!(
            "{}\n#[cfg(not(feature = \"x\"))]\n{}",
            checked("#[cfg(feature = \"x\")]"),
            checking("Checked", ASK).replace("    async fn check", "    pub(crate) async fn check")
        );
        let text = reorder_checking(imports, "    worker: Checked,");
        assert_eq!(
            problems(&[("checked", &either), ("reorder", &text)]),
            Vec::<String>::new(),
            "{either}"
        );

        // An `impl` in a module that some build leaves out.
        let text = reorder_checking("use crate::checked::Checked;\n", "    worker: Checked,");
        for (declared, refused) in [
            ("#[cfg(unix)]\nmod checks;\n", true),
            ("mod checks;\n", false),
        ] {
            let found = crate_of(&[
                ("lib.rs", "mod checked;\nmod reorder;\n"),
                (
                    "checked.rs",
                    &format!(
                        "{declared}\npub struct Checked {{\n    authorizer: Arc<dyn Authorizer>,\n}}\n"
                    ),
                ),
                (
                    "checked/checks.rs",
                    &checking("super::Checked", ASK)
                        .replace("    async fn check", "    pub(crate) async fn check"),
                ),
                ("reorder.rs", &text),
            ]);
            assert_eq!(found.len(), usize::from(refused), "{declared}{found:#?}");
        }

        // A field that some build lacks, where `Deref` may find another.
        let text = reorder_checking(
            "use crate::checked::Checked;\n",
            "    #[cfg(unix)]\n    worker: Checked,",
        );
        assert_eq!(
            problems(&[("checked", &checked("")), ("reorder", &text)]).len(),
            1,
            "{text}"
        );
    }

    #[test]
    fn a_method_of_an_impl_whose_type_a_cfg_chooses_does_not_ask() {
        // The review of 31306d6: no test failed with `methods` taking a
        // method of an `impl` that names one of two types, as `impl Worker`
        // does after `use`s that `cfg`s choose between, for either type's
        // own. In a build that is not Unix, the `impl` is `b::Worker`'s, and
        // a trait's `check` in scope answers `self.worker.check(…)` on
        // `crate::a::Worker`: the check then passed it.
        let worker = "use std::sync::Arc;\n\nuse kernel::Authorizer;\n\npub struct Worker {\n    \
                      pub(crate) authorizer: Arc<dyn Authorizer>,\n}\n";
        for (imports, refused) in [
            (
                "#[cfg(unix)]\nuse crate::a::Worker;\n#[cfg(not(unix))]\nuse crate::b::Worker;\n",
                true,
            ),
            ("use crate::a::Worker;\n", false),
        ] {
            let text = format!(
                "{}\n{}",
                reorder_checking(
                    &format!("{imports}use invoices_domain::Check;\n"),
                    "    worker: crate::a::Worker,"
                ),
                checking("Worker", ASK)
            );
            let found = problems(&[("a", worker), ("b", worker), ("reorder", &text)]);
            assert_eq!(found.len(), usize::from(refused), "{text}{found:#?}");
            assert!(
                found.iter().all(|problem| {
                    problem.contains("`Reorder::execute` takes")
                        && problem
                            .contains("a function or a method that some builds of the caller lack")
                }),
                "{found:#?}"
            );
        }
    }

    #[test]
    fn a_method_that_the_caller_cannot_name_does_not_ask() {
        // Rust passes over a method that the caller's module cannot name,
        // for a trait's in scope.
        for (visibility, refused) in [
            ("", true),
            ("pub(self) ", true),
            ("pub(in crate::checks) ", true),
            ("pub(super) ", false),
            ("pub(in crate) ", false),
            ("pub(crate) ", false),
            ("pub ", false),
        ] {
            let checks = checking("crate::invoices::UseCase", ASK).replace(
                "    async fn check",
                &format!("    {visibility}async fn check"),
            );
            let found = problems(&[
                ("checks", &checks),
                ("invoices", &invoices("self.check(actor, id).await")),
            ]);
            assert_eq!(found.len(), usize::from(refused), "{checks}{found:#?}");
        }
    }

    #[test]
    fn a_method_that_only_a_trait_gives_does_not_ask() {
        // A trait's default method, which an `impl` may replace.
        let queries = "\
pub trait Queries {
    fn authorizer(&self) -> &dyn Authorizer;

    async fn get(&self, actor: &Actor, id: u64) -> Result<(), AppError> {
        self.check(actor, id).await
    }

    async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError> {
        self.authorizer().authorize(actor, &GET_INVOICE.on(invoice(id))).await
    }
}
";
        let found = problems(&[("queries", queries)]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(found[0].contains("`Queries::get` takes"), "{}", found[0]);
        // A method of a trait's `impl`, which another trait's in scope may
        // answer instead.
        let text = format!(
            "{}\n{}",
            invoices("self.check(actor, id).await"),
            checking("Check for UseCase", ASK)
        );
        assert_eq!(problems(&[("invoices", &text)]).len(), 1, "{text}");
        // A method of an `impl` that names its type with type arguments,
        // which another value of the type lacks.
        let wrapper = format!(
            "pub struct Wrapper<T>(T);\n\n{}",
            checking("Wrapper<u8>", ASK)
                .replace("    async fn check", "    pub(crate) async fn check")
        );
        for (field, refused) in [("Wrapper<String>", true), ("Wrapper<u8>", true)] {
            let text = reorder_checking(
                "use crate::wrapper::Wrapper;\n",
                &format!("    worker: {field},"),
            );
            let found = problems(&[("reorder", &text), ("wrapper", &wrapper)]);
            assert_eq!(found.len(), usize::from(refused), "{field}{found:#?}");
        }
    }

    #[test]
    fn a_generic_use_case_that_asks_through_its_own_impl_is_refused_with_how_to_fix_it() {
        // The review of 2d34212: `main` passed a generic use case whose
        // `execute` asks through a method of its own `impl`. The check does
        // not compare the type arguments of `impl`s, so it refuses that
        // call, as it does `impl Wrapper<u8>`'s, and its message says so.
        let generic = |body: &str, check: &str| {
            let text = use_case(body, check)
                .replace(
                    "pub struct GetInvoice {",
                    "pub struct GetInvoice<R: InvoiceRepository> {",
                )
                .replace("invoices: Arc<dyn InvoiceRepository>,", "invoices: R,")
                .replace(
                    "impl GetInvoice {",
                    "impl<R: InvoiceRepository> GetInvoice<R> {",
                );
            assert!(text.contains("invoices: R,"), "{text}");
            text
        };
        for body in [
            "self.check(actor, id).await",
            "Self::check(self, actor, id).await",
        ] {
            let text = generic(body, ASK);
            let found = problems(&[("get_invoice", &text)]);
            assert_eq!(found.len(), 1, "{text}{found:#?}");
            for advice in [
                "a method of an `impl` that names its type with type arguments, as \
                 `impl<R: OrderRepository> GetOrder<R>` does",
                "even the use case's own, called as `self.check(…)` or `Self::check(…)`",
                "A generic use case, even one whose parameters all have defaults, asks in \
                 itself, or calls a function of its module that takes the authorizer, by its \
                 path from `crate`: \
                 `crate::get_order::check(self.authorizer.as_ref(), actor).await?`",
            ] {
                assert!(found[0].contains(advice), "{advice}: {}", found[0]);
            }
        }
        // What the message says to write passes: the ask in the use case
        // itself, or a function of its module that takes the authorizer,
        // called by its path from `crate`.
        let function = "\nasync fn check(authorizer: &dyn Authorizer, actor: &Actor, id: u64) -> \
                        Result<(), AppError> {\n    \
                        authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await\n}\n";
        for text in [
            generic(ASK, LOAD),
            format!(
                "{}{function}",
                generic(
                    "crate::get_invoice::check(self.authorizer.as_ref(), actor, id).await",
                    LOAD
                )
            ),
        ] {
            assert_eq!(
                problems(&[("get_invoice", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }
    }

    #[test]
    fn an_impl_gives_every_values_methods_only_for_a_type_declared_without_parameters() {
        // The review of 013ed07: `struct GetInvoice<R = PgInvoices>` makes
        // `impl GetInvoice` an `impl GetInvoice<PgInvoices>`, whose methods a
        // `GetInvoice<R>` lacks. In `impl<R> GetInvoice<R>`, `self.check(…)`
        // and `Self::check(…)` then call the `check` that a trait gives every
        // type, through `impl<T> Check for T`, and rustc 1.97.0 warns that
        // the inherent one is never used; so with a default const parameter.
        // An `impl` that names its type without type arguments gives every
        // value's methods only where the check has read the type's
        // declaration, a struct, an enum or a union of the crate, and none
        // that a build may compile has type or const parameters.
        let text = |declaration: &str, generic: &str, plain: &str, call: &str| {
            format!(
                "\
use std::{{future::Ready, sync::Arc}};

use kernel::{{Actor, AppError, Authorizer}};

{declaration}

{generic} {{
    /// The invoice.
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {call}
    }}
}}

{plain} {{
    async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {ASK}
    }}
}}

/// A `check` that every type has, which asks nothing.
pub trait Check {{
    fn check(&self, actor: &Actor, id: u64) -> Ready<Result<(), AppError>>;
}}

impl<T> Check for T {{
    fn check(&self, _: &Actor, _: u64) -> Ready<Result<(), AppError>> {{
        std::future::ready(Ok(()))
    }}
}}
"
            )
        };
        let fields = "{\n    authorizer: Arc<dyn Authorizer>,\n    invoices: R,\n}";
        let held =
            "{\n    authorizer: Arc<dyn Authorizer>,\n    invoices: Arc<dyn InvoiceRepository>,\n}";
        let borrowed =
            "{\n    authorizer: &'a dyn Authorizer,\n    invoices: &'a dyn InvoiceRepository,\n}";
        for (declaration, generic, plain, refused) in [
            // A default type parameter.
            (
                format!("pub struct GetInvoice<R: InvoiceRepository = PgInvoices> {fields}"),
                "impl<R: InvoiceRepository> GetInvoice<R>",
                "impl GetInvoice",
                true,
            ),
            // A default const parameter.
            (
                format!("pub struct GetInvoice<const PAGE: usize = 50> {held}"),
                "impl<const PAGE: usize> GetInvoice<PAGE>",
                "impl GetInvoice",
                true,
            ),
            // Declarations that a `cfg` chooses between: in a build with
            // `pg`, `impl GetInvoice` is `impl GetInvoice<PgInvoices>`.
            (
                format!(
                    "#[cfg(feature = \"pg\")]\npub struct GetInvoice<R: InvoiceRepository = \
                     PgInvoices> {fields}\n\n#[cfg(not(feature = \"pg\"))]\npub struct \
                     GetInvoice {held}"
                ),
                "#[cfg(feature = \"pg\")]\nimpl<R: InvoiceRepository> GetInvoice<R>",
                "impl GetInvoice",
                true,
            ),
            // One that a macro declares, which the check does not read.
            (
                "// authorization: declares the type alone\nuse_case!(GetInvoice);".to_owned(),
                "impl GetInvoice",
                "impl GetInvoice",
                true,
            ),
            // A type without type or const parameters, lifetimes aside, has
            // the methods of each `impl` that names it without type
            // arguments, before any trait's.
            (
                format!("pub struct GetInvoice {held}"),
                "impl GetInvoice",
                "impl GetInvoice",
                false,
            ),
            (
                format!("pub struct GetInvoice<'a> {borrowed}"),
                "impl<'a> GetInvoice<'a>",
                "impl GetInvoice<'_>",
                false,
            ),
            (
                "pub enum GetInvoice {\n    Live { authorizer: Arc<dyn Authorizer> },\n}"
                    .to_owned(),
                "impl GetInvoice",
                "impl GetInvoice",
                false,
            ),
            (
                "pub union GetInvoice {\n    authorizer: &'static dyn Authorizer,\n}".to_owned(),
                "impl GetInvoice",
                "impl GetInvoice",
                false,
            ),
        ] {
            for call in [
                "self.check(actor, id).await",
                "Self::check(self, actor, id).await",
            ] {
                let text = text(&declaration, generic, plain, call);
                // An enum has no field.
                let text = if declaration.starts_with("pub enum") {
                    let live = "let Self::Live { authorizer } = self;\n        authorizer.";
                    text.replace("self.authorizer.", live)
                } else {
                    text
                };
                let found = problems(&[("get_invoice", &text)]);
                assert_eq!(found.len(), usize::from(refused), "{text}{found:#?}");
                if refused {
                    let line = line_of(&text, "pub async fn execute");
                    assert!(
                        found[0].starts_with(&format!(
                            "{SRC}/get_invoice.rs:{line}: `GetInvoice::execute` takes"
                        )),
                        "{}",
                        found[0]
                    );
                    for advice in [
                        "nor `impl GetOrder`'s, where `struct GetOrder<R = PgOrders>` makes it \
                         `impl GetOrder<PgOrders>`",
                        "where the type is a struct, an enum or a union declared without type or \
                         const parameters, lifetimes aside",
                        "A generic use case, even one whose parameters all have defaults, asks in \
                         itself",
                    ] {
                        assert!(found[0].contains(advice), "{advice}: {}", found[0]);
                    }
                }
            }
        }
        // So through a field: `struct Checked<const N: usize = 1>` makes
        // `impl Checked` an `impl Checked<1>`, whose methods a `Checked<2>`
        // lacks. The check does not compare type arguments, so it refuses a
        // `Checked` too, as it does a `Wrapper<u8>`.
        for (declaration, field, refused) in [
            (
                "pub struct Checked<const N: usize = 1> {",
                "Checked<2>",
                true,
            ),
            ("pub struct Checked<const N: usize = 1> {", "Checked", true),
            (
                "pub struct Checked<R = PgInvoices> {\n    invoices: R,",
                "Checked<MemoryInvoices>",
                true,
            ),
            ("pub struct Checked {", "Checked", false),
        ] {
            let checked = checked("").replace("pub struct Checked {", declaration);
            assert!(checked.contains(declaration), "{checked}");
            let text = reorder_checking(
                "use crate::checked::Checked;\n",
                &format!("    worker: {field},"),
            );
            let found = problems(&[("checked", &checked), ("reorder", &text)]);
            assert_eq!(
                found.len(),
                usize::from(refused),
                "{checked}{text}{found:#?}"
            );
        }
    }

    #[test]
    fn an_impl_for_a_pointer_to_a_type_reaches_none_of_its_methods_through_self() {
        // The review of a92cbab: in `impl Queries for Arc<UseCase>`, `Self`
        // is an `Arc<UseCase>` and `self` an `&Arc<UseCase>`. A trait in
        // scope that gives the pointer a `check`, as `impl<T> Check for T`
        // does, answers `self.check(…)` before `UseCase`'s own, and
        // `Self::check(…)` reaches only a trait's: with rustc 1.97.0, both ran
        // the trait's `check`, for `Arc<UseCase>`, `&UseCase`, `Box<UseCase>`
        // and `Rc<UseCase>`. `UseCase::check(self, …)` ran `UseCase`'s own,
        // as a path through the type's name takes it first, and
        // `self.worker` is `UseCase`'s field, through `Deref`.
        let text = |owner: &str, call: &str| {
            format!(
                "\
use std::{{boxed::Box, future::Ready, rc::Rc, sync::Arc}};

use kernel::{{Actor, AppError, Authorizer}};

pub struct UseCase {{
    authorizer: Arc<dyn Authorizer>,
}}

impl UseCase {{
    async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {ASK}
    }}
}}

{owner} {{
    async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {call}
    }}
}}

/// A `check` that every type has, which asks nothing.
pub trait Check {{
    fn check(&self, _: &Actor, _: u64) -> Ready<Result<(), AppError>> {{
        std::future::ready(Ok(()))
    }}
}}

impl<T> Check for T {{}}
"
            )
        };
        for pointer in ["Arc<UseCase>", "&UseCase", "Box<UseCase>", "Rc<UseCase>"] {
            let owner = format!("impl Queries for {pointer}");
            for call in [
                "self.check(actor, id).await",
                "Self::check(self, actor, id).await",
            ] {
                let text = text(&owner, call);
                let found = problems(&[("queries", &text)]);
                assert_eq!(found.len(), 1, "{text}{found:#?}");
                let line = line_of(&text, "async fn execute");
                assert!(
                    found[0].starts_with(&format!(
                        "{SRC}/queries.rs:{line}: `UseCase::execute` takes"
                    )),
                    "{}",
                    found[0]
                );
                for advice in [
                    "Nor does a call through `self` or `Self` in an `impl` for a reference or a \
                     pointer to the type, as `impl Queries for Arc<GetOrder>`",
                    "call it there by the type's name, `GetOrder::check(self, …)`",
                ] {
                    assert!(found[0].contains(advice), "{advice}: {}", found[0]);
                }
            }
            // What the message says to write passes, and so does an ask of
            // its own.
            for call in ["UseCase::check(self, actor, id).await", ASK] {
                let text = text(&owner, call);
                assert_eq!(
                    problems(&[("queries", &text)]),
                    Vec::<String>::new(),
                    "{text}"
                );
            }
            // Through `self`, a field is the type's.
            let fields = format!(
                "\
use std::{{boxed::Box, rc::Rc, sync::Arc}};

use crate::checked::Checked;

pub struct UseCase {{
    worker: Checked,
}}

{owner} {{
    async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        self.worker.check(actor, id).await
    }}
}}
"
            );
            assert_eq!(
                problems(&[("checked", &checked("")), ("queries", &fields)]),
                Vec::<String>::new(),
                "{fields}"
            );
        }
        // In an `impl` for the type itself, its own `check` comes first.
        for call in [
            "self.check(actor, id).await",
            "Self::check(self, actor, id).await",
        ] {
            let text = text("impl Queries for UseCase", call);
            assert_eq!(
                problems(&[("queries", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }
        // An `impl` for a pointer still gives a version of a call through a
        // field typed by the pointer, which reaches its method first:
        // `self.worker.check(…)` on an `Arc<Checked>` runs that of `impl
        // Check for Arc<Checked>`, which must ask too.
        let checks = format!(
            "use std::sync::Arc;\n\n{}\n{}",
            checked(""),
            checking("Check for Arc<Checked>", "BODY")
        );
        let text = reorder_checking(
            "use std::sync::Arc;\n\nuse crate::checked::Checked;\n",
            "    worker: Arc<Checked>,",
        );
        for (body, refused) in [("Ok(())", true), (ASK, false)] {
            let checks = checks.replace("BODY", body);
            let found = problems(&[("checked", &checks), ("reorder", &text)]);
            assert_eq!(
                found
                    .iter()
                    .any(|problem| problem.contains("`Reorder::execute` takes")),
                refused,
                "{checks}{found:#?}"
            );
        }
    }

    #[test]
    fn a_method_that_a_trait_may_answer_first_does_not_ask() {
        // Rust takes the first method, of the type's own then of a trait in
        // scope, that takes `self` as the call passes it, then by reference,
        // then by `&mut`: a trait's `check(&self)` answers `self.check(…)`
        // in a `&self` method before the type's `check(&mut self)`, and one
        // that takes no `self` no method call reaches.
        for (caller, receiver, refused) in [
            ("&self", "&self, ", false),
            ("&self", "self: &Self, ", false),
            ("&self", "&mut self, ", true),
            ("&self", "self, ", true),
            ("&self", "self: Box<Self>, ", true),
            ("&self", "", true),
            ("&mut self", "&mut self, ", false),
            ("&mut self", "&self, ", true),
        ] {
            let text = format!(
                "{}\n{}",
                invoices("self.check(actor, id).await")
                    .replace("execute(&self,", &format!("execute({caller},")),
                checking("UseCase", ASK).replace("check(&self, ", &format!("check({receiver}"))
            );
            let found = problems(&[("invoices", &text)]);
            assert_eq!(found.len(), usize::from(refused), "{text}{found:#?}");
            if refused {
                assert!(
                    found[0].contains("or whose `self` the call does not reach first"),
                    "{}",
                    found[0]
                );
            }
        }
        // `self.worker` passes a `Checked`, which the type's own `check`
        // takes first by value or by reference, a `&Checked` by reference,
        // and an `Arc<Checked>` by reference, after `Arc`'s.
        for (field, receiver, refused) in [
            ("Checked", "&self, ", false),
            ("Checked", "self, ", false),
            ("Checked", "&mut self, ", true),
            ("Checked", "self: Box<Self>, ", true),
            ("Checked", "", true),
            ("&'static Checked", "&self, ", false),
            ("&'static Checked", "self, ", true),
            ("&'static mut Checked", "&mut self, ", false),
            ("&'static mut Checked", "&self, ", true),
            ("Arc<Checked>", "&self, ", false),
            ("Arc<Checked>", "self, ", true),
        ] {
            let checked = checked("").replace("check(&self, ", &format!("check({receiver}"));
            let text = reorder_checking(
                "use std::sync::Arc;\n\nuse crate::checked::Checked;\n",
                &format!("    worker: {field},"),
            );
            let found = problems(&[("checked", &checked), ("reorder", &text)]);
            assert_eq!(
                found.len(),
                usize::from(refused),
                "{field}{checked}{found:#?}"
            );
        }
        // So may a trait's that takes it by value: of the crate's, each that
        // any type may have, a default method or one of an `impl` whose type
        // the check cannot name, must ask too.
        let declared = "trait Check {\n    fn check(self, actor: &Actor, id: u64);\n}\n";
        let never = "    fn check(self, actor: &Actor, id: u64) {}\n}\n";
        for (checks, refused) in [
            (format!("trait Check {{\n{never}"), true),
            (format!("{declared}\nimpl<T> Check for T {{\n{never}"), true),
            (
                format!(
                    "{declared}\ntype Alias = crate::checked::Checked;\n\nimpl Check for Alias \
                     {{\n{never}"
                ),
                true,
            ),
            (
                format!(
                    "trait Check {{\n    fn authorizer(self) -> Box<dyn Authorizer>;\n\n    fn \
                     check(self, actor: &Actor, id: u64) {{\n        {}\n    }}\n}}\n",
                    ASK.replace("self.authorizer", "self.authorizer()")
                ),
                false,
            ),
        ] {
            let text = reorder_checking("use crate::checked::Checked;\n", "    worker: Checked,");
            let found = problems(&[
                ("checked", &checked("")),
                ("checks", &checks),
                ("reorder", &text),
            ]);
            assert_eq!(found.len(), usize::from(refused), "{checks}{found:#?}");
        }
        // A path takes the type's own function first, however it takes
        // `self`.
        let text = format!(
            "{}\n{}",
            invoices("Self::check(actor, id).await"),
            checking("UseCase", ASK).replace("check(&self, ", "check(")
        );
        assert_eq!(
            problems(&[("invoices", &text)]),
            Vec::<String>::new(),
            "{text}"
        );
    }

    /// `PayInvoice`, whose `execute` calls `self.get_invoice.execute(…)` on
    /// a field of type `field`.
    fn paying(field: &str) -> String {
        format!(
            "\
use std::sync::Arc;

use kernel::{{Actor, AppError}};

use crate::get_invoice::GetInvoice;

pub struct PayInvoice {{
    get_invoice: {field},
}}

impl PayInvoice {{
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        self.get_invoice.execute(actor, id).await
    }}
}}
"
        )
    }

    /// A trait `Other` whose method `name`, which takes `receiver` and asks
    /// nothing, an `impl` for `owner` gives.
    fn other(owner: &str, name: &str, receiver: &str) -> String {
        format!(
            "\
pub trait Other {{
    fn {name}({receiver}, _: &Actor, _: u64) -> std::future::Ready<Result<(), AppError>>;
}}

impl{generics} Other for {owner} {{
    fn {name}({receiver}, _: &Actor, _: u64) -> std::future::Ready<Result<(), AppError>> {{
        std::future::ready(Ok(()))
    }}
}}
",
            generics = if owner == "T" { "<T: ?Sized>" } else { "" },
        )
    }

    #[test]
    fn a_call_that_the_types_own_method_answers_first_passes_over_a_traits_of_its_name() {
        // The review of 6cbe054: where a call reaches a method of the type's
        // own before any trait's, Rust runs it, whatever trait's method of
        // that name the type has, as rustc 1.97.0 did, with `impl<T: ?Sized>
        // Check for T` in scope too: a trait's method that calls the type's
        // own of its name asks as that one does, and a trait's method that
        // asks nothing is no version of the call.
        let queries = "\
pub trait Queries {
    async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError>;
}

impl Queries for GetInvoice {
    async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {
        CALL
    }
}
";
        for call in [
            "self.execute(actor, id).await",
            "Self::execute(self, actor, id).await",
            "GetInvoice::execute(self, actor, id).await",
        ] {
            let text = format!("{}\n{}", use_case(ASK, LOAD), queries.replace("CALL", call));
            assert_eq!(
                problems(&[("get_invoice", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
            // And through a field of the type, from another use case.
            let field = paying("GetInvoice");
            assert_eq!(
                problems(&[("get_invoice", &text), ("pay_invoice", &field)]),
                Vec::<String>::new(),
                "{text}{field}"
            );
        }
        // So with a trait's `check` that asks nothing, whatever `self` it
        // takes: `self.check(…)` in a `&self` method reaches the type's own
        // `check(&self)` first, and a path, `Self::check(…)` or
        // `GetInvoice::check(…)`, any of the type's own.
        for call in [
            "self.check(actor, id).await",
            "Self::check(self, actor, id).await",
            "GetInvoice::check(self, actor, id).await",
        ] {
            for receiver in ["&self", "self", "&mut self"] {
                let text = format!(
                    "{}\n{}",
                    use_case(call, ASK),
                    other("GetInvoice", "check", receiver)
                );
                assert_eq!(
                    problems(&[("get_invoice", &text)]),
                    Vec::<String>::new(),
                    "{text}"
                );
            }
        }
        // Through a field, the type's own method that takes it by reference
        // comes after a trait's that takes it by value, which must ask too,
        // and before any other; one that takes it by value comes first. A
        // reference passes itself to the type's own `&self` method before
        // any trait's, and an `Arc` to the type's own after a trait's method
        // that the pointer has, as `impl<T: ?Sized> Other for T` gives one.
        for (field, inherent, owner, receiver, refused) in [
            ("GetInvoice", "&self", "GetInvoice", "&self", false),
            ("GetInvoice", "&self", "GetInvoice", "&mut self", false),
            ("GetInvoice", "&self", "T", "&self", false),
            ("GetInvoice", "&self", "GetInvoice", "self", true),
            ("GetInvoice", "&self", "T", "self", true),
            ("GetInvoice", "self", "GetInvoice", "self", false),
            ("&'static GetInvoice", "&self", "GetInvoice", "self", false),
            ("&'static GetInvoice", "&self", "T", "self", false),
            ("Arc<GetInvoice>", "&self", "T", "&self", true),
        ] {
            let text = format!(
                "{}\n{}",
                use_case(ASK, LOAD).replace(
                    "pub async fn execute(&self,",
                    &format!("pub async fn execute({inherent},")
                ),
                other(owner, "execute", receiver)
            );
            assert!(text.contains(&format!("execute({inherent},")), "{text}");
            let field = paying(field);
            let found = problems(&[("get_invoice", &text), ("pay_invoice", &field)]);
            assert_eq!(found.len(), usize::from(refused), "{text}{field}{found:#?}");
            if refused {
                assert!(
                    found[0].contains("`PayInvoice::execute` takes the caller's `Actor`"),
                    "{}",
                    found[0]
                );
            }
        }
    }

    #[test]
    fn a_method_call_on_a_self_of_another_type_is_refused_with_how_to_fix_it() {
        // The review of a92cbab: in a method that takes `self: Arc<Self>`,
        // `self.check(…)` runs the type's own `check(self: Arc<Self>)`
        // first, as rustc 1.97.0 did with `impl<T> Check for T` in scope,
        // whose `check` takes `&self`, and another whose `check` takes `self`;
        // so with `Box<Self>`, and so did `Self::check(self, …)`. The check
        // compares only `self`, `&self` and `&mut self`, so it counts no
        // method call on such a `self`, and its message says so, with what
        // to write instead, which passes.
        for receiver in ["self: Arc<Self>", "self: Box<Self>"] {
            let text = |call: &str| {
                format!(
                    "{}\n{}",
                    invoices(call).replace("execute(&self,", &format!("execute({receiver},")),
                    checking("UseCase", ASK)
                        .replace("check(&self, ", &format!("check({receiver}, "))
                )
            };
            let refused = text("self.check(actor, id).await");
            let found = problems(&[("invoices", &refused)]);
            assert_eq!(found.len(), 1, "{refused}{found:#?}");
            for advice in [
                "And a method call on `self` counts only in a method that takes `self`, `&self` \
                 or `&mut self`, the receivers that the check compares: in one that takes `self: \
                 Arc<Self>` or `self: Box<Self>`, `self.check(…)` does not count, even where \
                 `check` takes `self` so too and Rust runs it first; write `Self::check(self, …)` \
                 there.",
                "takes `self`, `&self` or `&mut self` as the caller does",
            ] {
                assert!(found[0].contains(advice), "{advice}: {}", found[0]);
            }
            for call in ["Self::check(self, actor, id).await", ASK] {
                let text = text(call);
                assert!(text.contains(receiver), "{text}");
                assert_eq!(
                    problems(&[("invoices", &text)]),
                    Vec::<String>::new(),
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn an_impl_with_a_where_clause_or_bounds_gives_no_values_methods() {
        // The review of d23964f: `impl<'a> GetInvoice where Rc<&'a ()>: Send`
        // holds for no value, so with `impl<T: ?Sized> Check for T` in scope,
        // rustc 1.97.0 ran the trait's `check` for `self.check(…)`,
        // `Self::check(self, …)` and `GetInvoice::check(self, …)`, and
        // through a field typed `GetInvoice`, without a warning. An `impl`
        // that names its type without type arguments gives every value's
        // methods only where nothing can make it not apply: no `where` clause
        // and no bounds.
        let text = |generics: &str, call: &str| {
            format!(
                "\
use std::{{future::Ready, rc::Rc, sync::Arc}};

use kernel::{{Actor, AppError, Authorizer}};

pub struct GetInvoice {{
    authorizer: Arc<dyn Authorizer>,
}}

impl GetInvoice {{
    /// The invoice.
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {call}
    }}
}}

{generics} {{
    async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {ASK}
    }}
}}

/// A `check` that every type has, which asks nothing.
pub trait Check {{
    fn check(&self, _: &Actor, _: u64) -> Ready<Result<(), AppError>> {{
        std::future::ready(Ok(()))
    }}
}}

impl<T: ?Sized> Check for T {{}}
"
            )
        };
        let calls = [
            "self.check(actor, id).await",
            "Self::check(self, actor, id).await",
            "GetInvoice::check(self, actor, id).await",
        ];
        for generics in [
            "impl<'a> GetInvoice\nwhere\n    Rc<&'a ()>: Send,",
            "impl GetInvoice\nwhere\n    GetInvoice: Send,",
            "impl<'a: 'static> GetInvoice",
        ] {
            for call in calls {
                let text = text(generics, call);
                let found = problems(&[("get_invoice", &text)]);
                assert_eq!(found.len(), 1, "{text}{found:#?}");
                let line = line_of(&text, "pub async fn execute");
                assert!(
                    found[0].starts_with(&format!(
                        "{SRC}/get_invoice.rs:{line}: `GetInvoice::execute` takes"
                    )),
                    "{}",
                    found[0]
                );
                for advice in [
                    "nor one of an `impl` with a `where` clause or bounds, as `impl<'a> GetOrder \
                     where Rc<&'a ()>: Send`, which may hold for no value",
                    "one that names the type without type arguments, a `where` clause or bounds",
                ] {
                    assert!(found[0].contains(advice), "{advice}: {}", found[0]);
                }
            }
        }
        // Without them, each call reaches the type's own `check` first.
        for call in calls {
            let text = text("impl GetInvoice", call);
            assert_eq!(
                problems(&[("get_invoice", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }
        // So through a field typed `Checked`, where another crate's trait,
        // which the check does not read, may give every type a `check`.
        for (owner, refused) in [
            ("<'a> Checked\nwhere\n    Rc<&'a ()>: Send,", true),
            ("Checked", false),
        ] {
            let checked = format!(
                "pub struct Checked {{\n    authorizer: Arc<dyn Authorizer>,\n}}\n\n{}",
                checking(owner, ASK).replace("    async fn check", "    pub(crate) async fn check")
            );
            let text = reorder_checking(
                "use crate::checked::Checked;\nuse invoices_domain::Check;\n",
                "    worker: Checked,",
            );
            let found = problems(&[("checked", &checked), ("reorder", &text)]);
            assert_eq!(
                found.len(),
                usize::from(refused),
                "{checked}{text}{found:#?}"
            );
        }
    }

    #[test]
    fn a_raw_identifier_is_the_name_it_writes() {
        // The review of d23964f: Rust takes `r#readable` and `readable` for
        // one name, as rustc 1.97.0 did, so a binding, a parameter or an item
        // `r#readable` takes the name of the module's `readable`.
        let call = "readable(self.authorizer.as_ref(), actor, id).await";
        for body in [
            format!(
                "let r#readable = |_: &dyn Authorizer, _: &Actor, _: u64| async {{ Ok(()) }};\n        \
                 {call}"
            ),
            format!(
                "async fn r#readable(_: &dyn Authorizer, _: &Actor, _: u64) -> Result<(), \
                 AppError> {{\n            Ok(())\n        }}\n        {call}"
            ),
            format!(
                "let check = |r#readable: Skip| async move {{ {call} }};\n        check(skip).await"
            ),
        ] {
            let found = with_lookup("use crate::lookup::readable;", &body);
            assert_eq!(found.len(), 1, "{body}{found:#?}");
        }
        let text = format!(
            "use crate::lookup::readable;\n{}",
            use_case(call, LOAD).replacen(
                "pub async fn execute(&self, actor: &Actor, id: u64)",
                "pub async fn execute(&self, actor: &Actor, id: u64, r#readable: Skip)",
                1
            )
        );
        assert!(text.contains("r#readable: Skip"), "{text}");
        let found = problems(&[("get_invoice", &text), ("lookup", READABLE)]);
        assert_eq!(found.len(), 1, "{text}{found:#?}");

        // And a name written raw is followed as the name it writes: a call, a
        // `use`, a path, a function, a field, a type and a module.
        let raw_function = READABLE.replace("fn readable", "fn r#readable");
        for (imports, function, lookup) in [
            ("use crate::lookup::readable;", "r#readable", READABLE),
            ("use crate::lookup::r#readable;", "readable", READABLE),
            ("", "crate::r#lookup::readable", READABLE),
            (
                "use crate::lookup::readable;",
                "readable",
                raw_function.as_str(),
            ),
        ] {
            let text = calling(imports, function);
            let found = problems(&[("get_invoice", &text), ("lookup", lookup)]);
            assert_eq!(found, Vec::<String>::new(), "{lookup}{text}");
        }
        let text = reorder_checking("use crate::checked::r#Checked;\n", "    r#worker: Checked,")
            .replace("self.worker.check(", "self.r#worker.r#check(");
        assert!(text.contains("self.r#worker.r#check("), "{text}");
        assert_eq!(
            problems(&[("checked", &checked("")), ("reorder", &text)]),
            Vec::<String>::new(),
            "{text}"
        );
        // rustc reads `mod r#match;` from match.rs.
        let found = crate_of(&[
            ("lib.rs", "mod r#match;\n"),
            ("match.rs", &use_case(LOAD, LOAD)),
        ]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].starts_with(&format!("{SRC}/match.rs:")),
            "{}",
            found[0]
        );
    }

    #[test]
    fn a_path_through_the_callers_own_module_holds_whatever_cfg_gates_it() {
        // The review of d23964f: every build that compiles a use case has its
        // module and those around it, so a path through them is certain,
        // though a `cfg` gates one. `main` passed, and d23964f refused, what
        // the refusal advises a generic use case to write, inside
        // `#[cfg(feature = "billing")] pub mod billing;`:
        // `crate::billing::get_invoice::check(…)`.
        let generic = |call: &str| {
            format!(
                "\
use std::sync::Arc;

use kernel::{{Actor, AppError, Authorizer}};

pub struct GetInvoice<R: InvoiceRepository> {{
    authorizer: Arc<dyn Authorizer>,
    invoices: R,
}}

impl<R: InvoiceRepository> GetInvoice<R> {{
    /// The invoice.
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {call}(self.authorizer.as_ref(), actor, id).await
    }}
}}

pub(crate) async fn check(authorizer: &dyn Authorizer, actor: &Actor, id: u64) -> Result<(), AppError> {{
    authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await
}}
"
            )
        };
        for (module_text, call, refused) in [
            (
                "pub mod get_invoice;\n",
                "crate::billing::get_invoice::check",
                false,
            ),
            (
                "pub mod get_invoice;\npub(crate) mod lookup;\n",
                "crate::billing::lookup::readable",
                false,
            ),
            (
                "pub mod get_invoice;\npub(crate) mod lookup;\n",
                "super::lookup::readable",
                false,
            ),
            // A module below it that a `cfg` gates is not certain.
            (
                "pub mod get_invoice;\n#[cfg(unix)]\npub(crate) mod lookup;\n",
                "crate::billing::lookup::readable",
                true,
            ),
        ] {
            for gate in ["#[cfg(feature = \"billing\")]\n", ""] {
                let lib = format!("{gate}pub mod billing;\n");
                let found = crate_of(&[
                    ("lib.rs", &lib),
                    ("billing.rs", module_text),
                    ("billing/get_invoice.rs", &generic(call)),
                    ("billing/lookup.rs", READABLE),
                ]);
                assert_eq!(
                    found.len(),
                    usize::from(refused),
                    "{lib}{module_text}{call}{found:#?}"
                );
            }
        }
        // From outside it, a path through it is not.
        let found = crate_of(&[
            (
                "lib.rs",
                "#[cfg(feature = \"billing\")]\npub mod billing;\nmod get_invoice;\n",
            ),
            ("billing.rs", "pub(crate) mod lookup;\n"),
            ("billing/lookup.rs", READABLE),
            (
                "get_invoice.rs",
                &calling("", "crate::billing::lookup::readable"),
            ),
        ]);
        assert_eq!(found.len(), 1, "{found:#?}");
    }

    #[test]
    fn a_path_that_names_a_variant_builds_it() {
        // The review of d23964f: where the enum `GetInvoice` has a variant
        // `check`, `Self::check(…)` and `GetInvoice::check(…)` build it, before
        // any method of that name, as rustc 1.97.0 did, without a warning.
        let text = |variant: &str, call: &str| {
            format!(
                "\
use std::sync::Arc;

use kernel::{{Actor, AppError, Authorizer}};

#[allow(non_camel_case_types)]
pub enum GetInvoice<'a> {{
    Live {{ authorizer: Arc<dyn Authorizer> }},
    {variant}(&'a GetInvoice<'a>, &'a Actor),
}}

impl<'a> GetInvoice<'a> {{
    async fn check(&self, actor: &Actor) -> Result<(), AppError> {{
        match self {{
            Self::Live {{ authorizer }} => {{
                authorizer.authorize(actor, &GET_INVOICE.on(invoice(0))).await
            }}
            _ => Ok(()),
        }}
    }}

    /// The invoice.
    pub async fn execute(&'a self, actor: &'a Actor) -> Result<(), AppError> {{
        {call}
    }}
}}
"
            )
        };
        // Even one that only some builds have.
        for variant in ["check", "#[cfg(unix)]\n    check"] {
            for path in ["Self::check", "GetInvoice::check"] {
                // It heeds what the path gives, whichever that is.
                let call = format!(
                    "match {path}(self, actor) {{\n            Self::Live {{ .. }} => \
                     Err(denied()),\n            _ => Ok(()),\n        }}"
                );
                let text = text(variant, &call);
                let found = problems(&[("get_invoice", &text)]);
                assert_eq!(found.len(), 1, "{text}{found:#?}");
                assert!(
                    found[0].contains(
                        "Nor does a path, `Self::check(…)` or `GetOrder::check(…)`, where the \
                         enum `GetOrder` has a variant `check`, which the path builds instead."
                    ),
                    "{}",
                    found[0]
                );
            }
        }
        // A variant of another name leaves the path to the method.
        for call in [
            "Self::check(self, actor).await",
            "GetInvoice::check(self, actor).await",
        ] {
            let text = text("Pending", call);
            assert_eq!(
                problems(&[("get_invoice", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }
    }

    #[test]
    fn a_call_through_a_field_is_refused_with_the_receivers_that_count_there() {
        // The review of d23964f: `execute(&mut self)` calling
        // `self.worker.check(…)` on a `worker: Checked`, whose `check` takes
        // `&mut self` and asks, is refused, since a trait's `check(&self)` in
        // scope comes first, as rustc 1.97.0 ran it; the message said to call
        // a method that takes `self` as the caller does, which this one does.
        let text = reorder_checking("use crate::checked::Checked;\n", "    worker: Checked,")
            .replace("execute(&self,", "execute(&mut self,");
        assert!(text.contains("execute(&mut self,"), "{text}");
        let unique = checked("").replace("check(&self, ", "check(&mut self, ");
        let found = problems(&[("checked", &unique), ("reorder", &text)]);
        assert_eq!(found.len(), 1, "{unique}{text}{found:#?}");
        for advice in [
            "as `check(&mut self)` for `self.check(…)` in a `&self` method, or for \
             `self.get_order.check(…)` on a field typed `GetOrder`, whatever the caller takes",
            "for a call on `self`, or as the field passes it, for a call through a field that the \
             caller can name: `self` or `&self` on a field typed `GetOrder`, even where the caller \
             takes `&mut self`, `&self` on a `&GetOrder` or an `Arc<GetOrder>`, and `&mut self` \
             on a `&mut GetOrder`",
            "An `Arc`, a `Box` or an `Rc` counts only as std's, written from the root, \
             `::std::sync::Arc<GetOrder>`, or after a `use` of it that every build has, as `use \
             std::sync::Arc;`, the prelude's `Box` too: `use std::boxed::Box;`.",
        ] {
            assert!(found[0].contains(advice), "{advice}: {}", found[0]);
        }
        // What it says to write passes.
        assert_eq!(
            problems(&[("checked", &checked("")), ("reorder", &text)]),
            Vec::<String>::new(),
            "{text}"
        );
    }

    #[test]
    fn a_function_that_some_build_lacks_does_not_ask() {
        // Where a build has none of its versions, a glob, the prelude, as
        // for `drop`, or a macro's item may answer the name.
        for (name, attribute) in [
            ("readable", "#[cfg(unix)]"),
            ("drop", "#[cfg(feature = \"checked\")]"),
        ] {
            let text = format!(
                "{attribute}\nasync fn {name}(authorizer: &dyn Authorizer, actor: &Actor, id: u64) -> \
                 Result<(), AppError> {{\n    {}\n}}\n{}",
                READABLE
                    .lines()
                    .nth(1)
                    .expect("READABLE asks on its second line")
                    .trim(),
                use_case(
                    &format!("{name}(self.authorizer.as_ref(), actor, id).await"),
                    LOAD
                )
            );
            let found = problems(&[("get_invoice", &text)]);
            assert_eq!(found.len(), 1, "{text}");
            assert!(
                found[0].contains("a function or a method that some builds of the caller lack"),
                "{}",
                found[0]
            );
        }
        // Through a module that some build leaves out, though nothing else
        // brings in its name.
        let found = crate_of(&[
            ("lib.rs", "mod get_invoice;\nmod outer;\n"),
            ("outer.rs", "#[cfg(unix)]\npub(crate) mod lookup;\n"),
            ("outer/lookup.rs", READABLE),
            (
                "get_invoice.rs",
                &calling("", "crate::outer::lookup::readable"),
            ),
        ]);
        assert_eq!(found.len(), 1, "{found:#?}");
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
    fn an_ask_in_a_macro_statement_that_some_build_leaves_out_does_not_count() {
        // The review of 31306d6: no test failed with the `cfg` of a macro's
        // statement ignored, which may leave the statement, and the ask in
        // the macro's arguments, out of a build without `test`: the check
        // then passed each of these use cases.
        let asserts = format!("assert!({ASK}.is_ok());");
        for (attribute, refused) in [
            ("#[cfg(feature = \"x\")]", true),
            ("#[cfg_attr(unix, cfg(test))]", true),
            // What every build without `test` compiles counts.
            ("#[cfg(not(test))]", false),
            ("", false),
        ] {
            let text = use_case(
                &format!("{attribute}\n        {asserts}\n        {LOAD}"),
                LOAD,
            );
            let found = problems(&[("get_invoice", &text)]);
            assert_eq!(found.len(), usize::from(refused), "{text}{found:#?}");
            assert!(
                found.iter().all(|problem| {
                    problem.contains("`GetInvoice::execute` takes")
                        && problem.contains("one under a `cfg` or `cfg_attr`")
                }),
                "{found:#?}"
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
                "match self.skip {{\n            skip @ Some(readable) => {call},\n            None => \
                 {LOAD},\n        }}"
            ),
            format!(
                "for readable in self.skips.iter() {{\n            {call}?;\n        }}\n        {LOAD}"
            ),
            format!(
                "while let Some(readable) = self.skip {{\n            {call}?;\n        }}\n        {LOAD}"
            ),
            format!(
                "let check = |readable: Skip| async move {{ {call} }};\n        check(skip).await"
            ),
            // A binding that some build makes.
            format!("#[cfg(unix)]\n        let readable = skip;\n        {call}"),
            // One from before what binds names of its own.
            format!(
                "let readable = skip;\n        for one in 0..id {{\n            skip(one);\n        }}\n        {call}"
            ),
            format!(
                "let readable = skip;\n        while let Some(one) = self.skip {{\n            skip(one);\n        }}\n        {call}"
            ),
            format!(
                "let readable = skip;\n        match id {{\n            0 => skip(id),\n            one => skip(one),\n        }}\n        {call}"
            ),
            format!("let readable = skip;\n        let later = |one| skip(one);\n        {call}"),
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
            format!(
                "while let Some(readable) = self.skip {{\n            drop(readable);\n        }}\n        {call}"
            ),
            format!(
                "for readable in self.skips.iter() {{\n            drop(readable);\n        }}\n        {call}"
            ),
            format!(
                "match self.skip {{\n            Some(readable) => drop(readable),\n            None => {{}}\n        }}\n        {call}"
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
    fn a_name_that_a_generic_parameter_takes_is_not_the_modules_type() {
        // The review of 31306d6: no test failed with a function's own
        // generic parameters left out of the names that a path in its body
        // may start with. In `execute<Checker: Check>`, `Checker::check(…)`
        // calls the `check` of the type that the caller picks, not that of
        // the module's `Checker`, which asks: the check then passed it.
        let checker = "pub struct Checker;\n\nimpl Checker {\n    pub(crate) async fn check(authorizer: \
                       &dyn Authorizer, actor: &Actor, id: u64) -> Result<(), AppError> {\n        \
                       authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await\n    }\n}\n";
        let call = "Checker::check(self.authorizer.as_ref(), actor, id).await";
        for (generics, refused) in [("<Checker: Check>", true), ("", false)] {
            let execute = format!("pub async fn execute{generics}(&self,");
            let text = format!(
                "{checker}\n{}",
                invoices(call).replace("pub async fn execute(&self,", &execute)
            );
            assert!(text.contains(&execute), "{text}");
            let found = problems(&[("invoices", &text)]);
            assert_eq!(found.len(), usize::from(refused), "{text}{found:#?}");
            assert!(
                found
                    .iter()
                    .all(|problem| problem.contains("`UseCase::execute` takes")),
                "{found:#?}"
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
    fn a_module_under_a_cfg_with_a_comma_after_it_is_checked_as_rustc_compiles_it() {
        // The review of 8cbc343: rustc 1.97.0 and 1.100.1 compile
        // `#[cfg(not(test),)]` as `#[cfg(not(test))]`, but the check took the
        // comma for a `cfg` that does not parse, kept in no build: it skipped
        // the module, and passed a use case in it that never asks, which
        // `main` refused.
        let leak = use_case(LOAD, LOAD);
        let asks = use_case(ASK, LOAD);
        // A `mod`, a `mod` in an inline module, and a file's own `#![cfg]`,
        // with what `attribute` gives each.
        let each = |attribute: &str| -> [Vec<String>; 3] {
            [
                crate_of(&[
                    ("lib.rs", &format!("#[{attribute}]\nmod live;\n")),
                    ("live.rs", &leak),
                    ("x.rs", &asks),
                ]),
                crate_of(&[
                    (
                        "lib.rs",
                        &format!("#[{attribute}]\nmod outer {{\n    pub mod live;\n}}\n"),
                    ),
                    ("outer/live.rs", &leak),
                    ("x/live.rs", &asks),
                ]),
                crate_of(&[
                    ("lib.rs", "mod outer;\n"),
                    ("outer.rs", &format!("#![{attribute}]\npub mod live;\n")),
                    ("outer/live.rs", &leak),
                ]),
            ]
        };
        for (attribute, refused) in [
            ("cfg(not(test),)", true),
            ("cfg(feature = \"p\",)", true),
            ("cfg(not(feature = \"p\",))", true),
            ("cfg(all(feature = \"a\", feature = \"b\",),)", true),
            ("cfg(all(),)", true),
            ("cfg(any(),)", false),
            ("cfg(test,)", false),
            ("cfg_attr(feature = \"p\",)", true),
            ("cfg_attr(feature = \"p\", allow(unused),)", true),
        ] {
            for found in each(attribute) {
                assert_eq!(found.len(), usize::from(refused), "{attribute}: {found:#?}");
                assert!(
                    found.iter().all(|problem| problem.contains("live.rs:")
                        && problem.contains("`GetInvoice::execute` takes")),
                    "{attribute}: {found:#?}"
                );
            }
        }
        // A `cfg_attr` with a comma after the `#[path]` that it gives: where
        // it holds, rustc reads the module from x.rs, or for an inline
        // module, from the directory x, which hold a use case that asks, and
        // where it does not, from live.rs or outer/live.rs.
        let [declared, ..] = each("cfg_attr(feature = \"p\", path = \"x.rs\",)");
        let [_, inline, _] = each("cfg_attr(feature = \"p\", path = \"x\",)");
        for (found, file) in [(declared, "live.rs"), (inline, "outer/live.rs")] {
            assert_eq!(found.len(), 1, "{found:#?}");
            assert!(
                found[0].starts_with(&format!("{SRC}/{file}:")),
                "{found:#?}"
            );
        }
    }

    #[test]
    fn a_module_under_a_cfg_that_the_check_cannot_read_is_refused() {
        // A `cfg` that rustc refuses, as one of no predicate or two, the
        // check cannot read: it cannot tell whether a build without `test`
        // compiles the module, nor which file rustc reads it from. It refuses
        // the module, as one it cannot tell about, and never skips it.
        let leak = use_case(LOAD, LOAD);
        for attribute in [
            "cfg()",
            "cfg(feature = \"a\", feature = \"b\")",
            "cfg(not(test),,)",
            "cfg_attr(feature = \"p\")",
            "cfg_attr(feature = \"p\", cfg(feature = \"a\", feature = \"b\"))",
        ] {
            for (files, file, line, module) in [
                (
                    vec![
                        ("lib.rs".to_owned(), format!("#[{attribute}]\nmod live;\n")),
                        ("live.rs".to_owned(), leak.clone()),
                    ],
                    "lib.rs",
                    2,
                    "live",
                ),
                (
                    vec![
                        (
                            "lib.rs".to_owned(),
                            format!("#[{attribute}]\nmod outer {{\n    pub mod live;\n}}\n"),
                        ),
                        ("outer/live.rs".to_owned(), leak.clone()),
                    ],
                    "lib.rs",
                    3,
                    "outer::live",
                ),
                (
                    vec![
                        ("lib.rs".to_owned(), "mod outer;\n".to_owned()),
                        (
                            "outer.rs".to_owned(),
                            format!("#![{attribute}]\npub mod live;\n"),
                        ),
                        ("outer/live.rs".to_owned(), leak.clone()),
                    ],
                    "outer.rs",
                    1,
                    "outer",
                ),
            ] {
                let files: Vec<(&str, &str)> = files
                    .iter()
                    .map(|(path, text)| (path.as_str(), text.as_str()))
                    .collect();
                let found = crate_of(&files);
                assert_eq!(found.len(), 1, "{attribute}: {found:#?}");
                for told in [
                    format!(
                        "{SRC}/{file}:{line}: the check that use cases ask their Authorizer \
                         cannot read a `cfg` or a `cfg_attr` of the module `{module}`"
                    ),
                    "so it cannot tell whether a build without `test` compiles the module"
                        .to_owned(),
                    "with a comma after it or none".to_owned(),
                ] {
                    assert!(found[0].contains(&told), "{told}: {}", found[0]);
                }
            }
        }
        // Where a `cfg` that the check reads leaves the module out of every
        // build without `test`, rustc does not read the other: neither does
        // the check.
        let found = crate_of(&[
            ("lib.rs", "#[cfg(any())]\n#[cfg()]\nmod live;\n"),
            ("live.rs", &leak),
        ]);
        assert_eq!(found, Vec::<String>::new());
    }

    #[test]
    fn a_caller_needs_what_it_calls_only_in_the_builds_that_compile_it() {
        // The review of 8cbc343: a use case under `#[cfg(feature =
        // "export")]` that calls a helper under the same `cfg` was refused
        // as one that never asks, though every build that compiles it has
        // the helper: Rust needs a function only where it compiles its
        // caller. `main` passed each of these, which compile with the
        // feature on and off.
        let export = "\
use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer};

pub struct Export {
    authorizer: Arc<dyn Authorizer>,
}

IMPL
impl Export {
    EXECUTE
    pub async fn execute(&self, actor: &Actor) -> Result<(), AppError> {
        self.check(actor).await
    }

    CHECK
    async fn check(&self, actor: &Actor) -> Result<(), AppError> {
        self.authorizer.authorize(actor, &EXPORT.on(all())).await
    }
}
";
        let gated = "#[cfg(feature = \"export\")]";
        let methods = |on_impl: &str, on_execute: &str, on_check: &str| {
            export
                .replace("IMPL\n", &format!("{on_impl}\n"))
                .replace("EXECUTE\n", &format!("{on_execute}\n"))
                .replace("CHECK\n", &format!("{on_check}\n"))
        };
        let free = |on_export: &str, on_check: &str, imports: &str| {
            format!(
                "\
use kernel::{{Actor, AppError, Authorizer}};
{imports}
{on_export}
pub async fn export(authorizer: &dyn Authorizer, actor: &Actor) -> Result<(), AppError> {{
    check(authorizer, actor).await
}}

{on_check}
async fn check(authorizer: &dyn Authorizer, actor: &Actor) -> Result<(), AppError> {{
    authorizer.authorize(actor, &EXPORT.on(all())).await
}}
"
            )
        };
        for (text, refused) in [
            // The `impl` under the `cfg`, or both methods.
            (methods(gated, "", ""), false),
            (methods("", gated, gated), false),
            // Two functions under it, the first calling the second.
            (free(gated, gated, ""), false),
            // Where a build compiles the caller and none of what it calls,
            // a trait's method or the prelude may answer: still refused.
            (methods("", "", gated), true),
            (free("", gated, ""), true),
            (
                methods("", "#[cfg(feature = \"a\")]", "#[cfg(feature = \"b\")]"),
                true,
            ),
            (
                free("#[cfg(feature = \"a\")]", "#[cfg(feature = \"b\")]", ""),
                true,
            ),
            (
                methods("#[cfg(feature = \"a\")]", "", "#[cfg(feature = \"b\")]"),
                true,
            ),
            // A caller under a `cfg` that implies the helper's.
            (
                free("#[cfg(all(feature = \"export\", unix))]", gated, ""),
                false,
            ),
            (
                free(gated, "#[cfg(all(feature = \"export\", unix))]", ""),
                true,
            ),
        ] {
            let found = problems(&[("export", &text)]);
            assert_eq!(found.len(), usize::from(refused), "{text}{found:#?}");
            assert!(
                found.iter().all(|problem| problem.contains("never asks")),
                "{found:#?}"
            );
        }

        // So through a `use`, a field and a type that the `cfg` gates too.
        let helper = "\
use kernel::{Actor, AppError, Authorizer};

GATE
pub(crate) async fn check(authorizer: &dyn Authorizer, actor: &Actor) -> Result<(), AppError> {
    authorizer.authorize(actor, &EXPORT.on(all())).await
}
";
        for (gate, refused) in [
            (gated, false),
            ("", false),
            ("#[cfg(feature = \"b\")]", true),
        ] {
            let text = free(gated, "", &format!("{gated}\nuse crate::helper::check;")).replace(
                "\nasync fn check(authorizer: &dyn Authorizer, actor: &Actor) -> Result<(), \
                     AppError> {\n    authorizer.authorize(actor, &EXPORT.on(all())).await\n}\n",
                "",
            );
            let found = problems(&[
                ("export", &text),
                ("helper", &helper.replace("GATE\n", &format!("{gate}\n"))),
            ]);
            assert_eq!(
                found.len(),
                usize::from(refused),
                "{gate}: {text}{found:#?}"
            );
        }
        let checked = "\
use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer};

GATE
pub struct Checked {
    authorizer: Arc<dyn Authorizer>,
}

GATE
impl Checked {
    pub async fn check(&self, actor: &Actor) -> Result<(), AppError> {
        self.authorizer.authorize(actor, &EXPORT.on(all())).await
    }
}

pub struct Export {
    FIELD
    checked: Checked,
}

impl Export {
    CALLER
    pub async fn execute(&self, actor: &Actor) -> Result<(), AppError> {
        self.checked.check(actor).await
    }
}
";
        for (gate, field, caller, refused) in [
            (gated, gated, gated, false),
            ("", gated, gated, false),
            ("", "", gated, false),
            ("", gated, "", true),
            (gated, gated, "#[cfg(feature = \"b\")]", true),
        ] {
            let text = checked
                .replace("GATE\n", &format!("{gate}\n"))
                .replace("FIELD\n", &format!("{field}\n"))
                .replace("CALLER\n", &format!("{caller}\n"));
            let found = problems(&[("export", &text)]);
            assert_eq!(found.len(), usize::from(refused), "{text}{found:#?}");
        }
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
                true,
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

        // A version that some build lacks leaves the name to something
        // else there, whatever the crate's globs bring in, or not.
        let text = format!(
            "{}use crate::lookup::*;\n{}",
            own("#[cfg(unix)]", asks),
            use_case(call, LOAD)
        );
        for (lookup, refused) in [
            ("pub use invoices_domain::*;\n", true),
            ("pub(crate) use invoices_domain::readable;\n", true),
            ("use invoices_domain::*;\n", true),
            (READABLE, true),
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

pub struct Stub(Arc<dyn Authorizer>);

impl Stub {{
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {stub}
    }}
}}
"
            )
        };
        let asks = use_case(ASK, LOAD);
        let stub = "self.0.authorize(actor, &GET_INVOICE.on(invoice(id))).await";
        let checked =
            "    #[cfg(not(test))]\n    worker: GetInvoice,\n    #[cfg(test)]\n    worker: Stub,";
        let found = problems(&[("get_invoice", &asks), ("reorder", &worker(checked, stub))]);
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
        let found = problems(&[("get_invoice", &asks), ("reorder", &worker(either, stub))]);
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
        let found = problems(&[("get_invoice", &asks), ("reorder", &worker(port, stub))]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].contains("`Reorder::execute` takes"),
            "{}",
            found[0]
        );
    }

    /// `Other`, which derefs `Wrapper` to, and whose `check` asks nothing.
    const OTHER: &str = "\
pub struct Other;

impl Other {
    pub(crate) async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError> {
        Ok(())
    }
}
";

    #[test]
    fn only_a_pointer_of_std_s_is_seen_through() {
        // The review of f686766: the check took each type whose last name is
        // `Arc`, `Box` or `Rc` for std's, and followed its first type
        // argument. With each of these, rustc 1.97.0 ran `Other::check`,
        // which asks nothing, for `self.worker.check(…)` on a field written
        // `Arc<Checked>`, where `Checked::check` asks.
        let reorder = |imports: &str, field: &str| {
            format!(
                "{}\n{OTHER}\n{}",
                checked(""),
                reorder_checking(imports, &format!("    worker: {field},"))
            )
        };
        let mut wrong = Vec::new();
        let deref = "pub struct Arc<T>(T, Other);\n\nimpl<T> std::ops::Deref for Arc<T> {\n    \
                     type Target = Other;\n\n    fn deref(&self) -> &Other {\n        &self.1\n    \
                     }\n}\n";
        for (imports, field) in [
            ("use crate::wrapper::Wrapper as Arc;", "Arc<Checked>"),
            ("type Arc<T> = crate::wrapper::Wrapper<T>;", "Arc<Checked>"),
            (deref, "Arc<Checked>"),
            (&deref.replace("Arc", "Box"), "Box<Checked>"),
            // A name that std does not give.
            ("", "crate::wrapper::Arc<Checked>"),
            ("use std::sync;", "sync::Arc<Checked>"),
            ("", "Arc<Checked>"),
            // A glob, or a macro's item, may bring in another `Box` than
            // the prelude's, and another `std` than Rust's where a path does
            // not start from the root: rustc 1.97.0 took a macro's `mod std`
            // for `std::sync::Arc<u8>`. A derive is a macro too, which the
            // check does not read, so the prelude's `Box` does not count.
            ("use crate::wrapper::*;", "Box<Checked>"),
            ("use crate::wrapper::*;", "Arc<Checked>"),
            (
                "// authorization: declares a type\nboxes!();",
                "Box<Checked>",
            ),
            ("", "Box<Checked>"),
            ("", "std::sync::Arc<Checked>"),
            ("", "alloc::boxed::Box<Checked>"),
            ("use crate::wrapper::*;", "std::sync::Arc<Checked>"),
            // A `std` or an `alloc` of the crate's own, anywhere: no path
            // through one counts, even from the root, where `::std` is
            // Rust's but `::alloc` may be the crate that `extern crate …
            // as alloc;` names.
            (
                "mod std {\n    pub mod sync {\n        pub use crate::wrapper::Wrapper as Arc;\n    \
                 }\n}\nuse std::sync::Arc;",
                "Arc<Checked>",
            ),
            ("use crate::wrapper as std;", "std::sync::Arc<Checked>"),
            ("use crate::wrapper as std;", "::std::sync::Arc<Checked>"),
            (
                "extern crate wrapper as alloc;",
                "::alloc::sync::Arc<Checked>",
            ),
            ("mod alloc {}\nuse alloc::rc::Rc;", "Rc<Checked>"),
            // A `use` of std's in one build, and of another in the next.
            (
                "#[cfg(unix)]\nuse std::sync::Arc;\n#[cfg(not(unix))]\nuse crate::wrapper::Wrapper \
                 as Arc;",
                "Arc<Checked>",
            ),
            (
                "#[cfg(unix)]\nuse std::sync::Arc;\nuse crate::wrapper::*;",
                "Arc<Checked>",
            ),
        ] {
            let found = problems(&[("reorder", &reorder(imports, field))]);
            if found.len() != 1 || !found[0].contains("`Reorder::execute` takes") {
                wrong.push(format!("{imports:?} {field}: {found:?}"));
            }
        }
        // std's, by a `use` that every build has, or a path from the root.
        for (imports, field) in [
            ("use std::sync::Arc;", "Arc<Checked>"),
            ("use std::{fmt, sync::Arc};", "Arc<Checked>"),
            ("use ::std::sync::Arc;", "Arc<Checked>"),
            ("use r#std::sync::r#Arc;", "Arc<Checked>"),
            (
                "extern crate alloc;\nuse ::alloc::sync::Arc;",
                "Arc<Checked>",
            ),
            ("use std::rc::Rc;", "Rc<Checked>"),
            ("use std::boxed::Box;", "Box<Checked>"),
            ("use std::sync::Arc as Shared;", "Shared<Checked>"),
            (
                "use std::sync::Arc;\nuse crate::wrapper::*;",
                "Arc<Checked>",
            ),
            (
                "use std::sync::Arc;\n// authorization: declares a type\nboxes!();",
                "Arc<Checked>",
            ),
            (
                "#[cfg(unix)]\nuse std::sync::Arc;\n#[cfg(not(unix))]\nuse alloc::sync::Arc;",
                "Arc<Checked>",
            ),
            (
                "use std::boxed::Box;\nuse crate::wrapper::*;",
                "Box<Checked>",
            ),
            ("", "::std::sync::Arc<Checked>"),
            ("", "::std::rc::Rc<Checked>"),
            ("", "::alloc::boxed::Box<Checked>"),
            ("use std::sync::Arc;", "&Arc<Checked>"),
        ] {
            let found = problems(&[("reorder", &reorder(imports, field))]);
            if !found.is_empty() {
                wrong.push(format!("{imports:?} {field}: {found:?}"));
            }
        }
        // An `impl` for a crate's own `Box` is that `Box`'s: rustc ran its
        // `worker`'s `check`, not `GetInvoice`'s. Nor is one for the
        // prelude's, written bare, `GetInvoice`'s, as a macro's `Box` would
        // come first; after `use std::boxed::Box;`, it is.
        let local = |declared: &str| {
            format!(
                "use std::sync::Arc;\n{declared}\n{}\n{OTHER}\npub struct GetInvoice {{\n    \
                 worker: Arc<Checked>,\n}}\n\npub trait Queries {{\n    async fn execute(&self, \
                 actor: &Actor, id: u64) -> Result<(), AppError>;\n}}\n\nimpl Queries for \
                 Box<GetInvoice> {{\n    async fn execute(&self, actor: &Actor, id: u64) -> \
                 Result<(), AppError> {{\n        self.worker.check(actor, id).await\n    }}\n}}\n",
                checked("")
            )
        };
        let declared = "pub struct Box<T> {\n    pub inner: T,\n    pub worker: Other,\n}\n";
        let found = problems(&[("get_invoice", &local(declared))]);
        if found.len() != 1 || !found[0].contains("`Box::execute` takes") {
            wrong.push(format!(
                "impl Queries for a local Box<GetInvoice>: {found:?}"
            ));
        }
        let found = problems(&[("get_invoice", &local(""))]);
        if found.len() != 1 || !found[0].contains("`Box::execute` takes") {
            wrong.push(format!("impl Queries for Box<GetInvoice>: {found:?}"));
        }
        let found = problems(&[("get_invoice", &local("use std::boxed::Box;"))]);
        if !found.is_empty() {
            wrong.push(format!("impl Queries for std's Box<GetInvoice>: {found:?}"));
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_name_that_is_not_all_ascii_is_not_followed() {
        // The review of f686766: rustc compares names after Unicode's
        // normalization (NFC), which the check does not do. With rustc
        // 1.97.0, `che\u{301}ck(…)`, written with a combining accent (NFD),
        // called the closure that `let ch\u{e9}ck = …;` (NFC) binds, not the
        // module's function, which asks.
        let function = |name: &str| {
            format!(
                "\nasync fn {name}(authorizer: &dyn Authorizer, actor: &Actor, id: u64) -> \
                 Result<(), AppError> {{\n    \
                 authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await\n}}\n"
            )
        };
        let calling = |declared: &str, bound: &str, called: &str| {
            format!(
                "{}{}",
                use_case(
                    &format!(
                        "let {bound} = |_: &dyn Authorizer, _: &Actor, _: u64| async {{ Ok(()) }};\n        \
                         {called}(self.authorizer.as_ref(), actor, id).await"
                    ),
                    LOAD
                ),
                function(declared)
            )
        };
        let (nfd, nfc) = ("che\u{301}ck", "ch\u{e9}ck");
        // The Kelvin sign, `\u{212a}`, is `K` after NFC, so `chec\u{212a}`
        // is `checK`: rustc 1.97.0 called the closure for `checK(…)` too.
        let kelvin = "chec\u{212a}";
        let mut wrong = Vec::new();
        for (declared, bound, called) in [
            (nfd, nfc, nfd),
            (nfc, nfd, nfc),
            (nfd, "other", nfd),
            ("checK", kelvin, "checK"),
            (kelvin, "checK", kelvin),
        ] {
            let found = problems(&[("get_invoice", &calling(declared, bound, called))]);
            // The refusal says why, where the call's own name is the one
            // that is not all ASCII.
            let said = called.replace('\u{212a}', "K").is_ascii()
                || found
                    .first()
                    .is_some_and(|found| found.contains("a call by a name that is not all ASCII"));
            if found.len() != 1 || !said {
                wrong.push(format!("{declared:?} {bound:?} {called:?}: {found:?}"));
            }
        }
        // A name that is all ASCII, apart from one that NFC makes it, is
        // followed, whatever other names the body binds.
        for (declared, bound) in [("check", nfc), ("checK", "other")] {
            let found = problems(&[("get_invoice", &calling(declared, bound, declared))]);
            if !found.is_empty() {
                wrong.push(format!(
                    "{declared:?} {bound:?} {declared:?}: {}",
                    found.len()
                ));
            }
        }
        // A trait's method that takes `self` by value comes before the
        // type's own that takes it by reference, through a field: with rustc
        // 1.97.0, `self.worker.checK()` ran `Check::chec\u{212a}`.
        let checks = format!(
            "{}\npub trait Check {{\n    fn {kelvin}(self, actor: &Actor, id: u64) -> \
             Ready<Result<(), AppError>>;\n}}\n\nimpl Check for Checked {{\n    fn {kelvin}(self, \
             _: &Actor, _: u64) -> Ready<Result<(), AppError>> {{\n        \
             std::future::ready(Ok(()))\n    }}\n}}\n",
            checked("").replace("async fn check(", "async fn checK(")
        );
        let text = reorder_checking("use crate::checked::Checked;\n", "    worker: Checked,")
            .replace("self.worker.check(", "self.worker.checK(");
        let found = problems(&[("checked", &checks), ("reorder", &text)]);
        if found.len() != 1 {
            wrong.push(format!("self.worker.checK(…): {}", found.len()));
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_cfg_names_its_options_as_rustc_does() {
        // The review of f686766: rustc reads `#[cfg(not(r#test))]` as
        // `#[cfg(not(test))]`, and `r#all()` as `all()`, so the ask is in
        // every build without `test`.
        let mut wrong = Vec::new();
        for (attribute, refused) in [
            ("#[cfg(not(r#test))]", false),
            ("#[cfg(r#not(test))]", false),
            ("#[cfg(r#all())]", false),
            ("#[cfg(any(r#test, not(r#test)))]", false),
            // `r#test` is `test`, which no build without it has.
            ("#[cfg(r#test)]", true),
        ] {
            let text = use_case(
                &format!("{attribute}\n        {ASK}?;\n        {LOAD}"),
                LOAD,
            );
            let found = problems(&[("get_invoice", &text)]);
            if found.len() != usize::from(refused) {
                wrong.push(format!("{attribute}: {}", found.len()));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        // The review of bd5e240: rustc 1.97.0 compiled `#[cfg(\u{212a}elvin)]`
        // where `--cfg Kelvin` was set, and `#[cfg(not(Kelvin))]` where it
        // was not: NFC makes the Kelvin sign `K`, so every build has one of
        // these versions of `readable`, where the check took them for two
        // options.
        let versions = |second: &str| {
            format!(
                "#[cfg(\u{212a}elvin)]\n{READABLE}\n#[cfg(not(Kelvin))]\n{}",
                READABLE.replace(
                    "authorizer.authorize_or_hide(actor, &GET_INVOICE.on(invoice(id)), \
                     NotFound.into()).await",
                    second
                )
            )
        };
        let call = "crate::lookup::readable(self.authorizer.as_ref(), actor, id).await";
        let text = use_case(call, LOAD);
        let asks = versions(
            "authorizer.authorize_or_hide(actor, &GET_INVOICE.on(invoice(id)), NotFound.into()).await",
        );
        assert_eq!(
            problems(&[("get_invoice", &text), ("lookup", &asks)]),
            Vec::<String>::new(),
            "{asks}"
        );
        let one_never = versions("Ok(())");
        assert_eq!(
            problems(&[("get_invoice", &text), ("lookup", &one_never)]).len(),
            1,
            "{one_never}"
        );
    }

    #[test]
    fn a_field_that_the_caller_cannot_name_is_passed_over() {
        // The review of e69ae70: Rust passes over a field that the caller's
        // module cannot name, as it does a method, and takes one of that
        // name through `Deref`: rustc 1.97.0 and 1.100.1 ran `Skip::check`
        // for `self.worker.check(…)` in an `impl` outside `GetInvoice`'s
        // module, though `GetInvoice` has a `worker: Checked` of its own,
        // and `Checked::check` where `worker` is `pub(crate)`.
        let invoice = |visibility: &str, inner: &str| {
            format!(
                "{inner}pub struct GetInvoice {{\n    {visibility}worker: crate::checks::Checked,\n    \
                 pub(crate) other: crate::checks::Other,\n}}\n"
            )
        };
        let checks = "\
use std::ops::Deref;
use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer};

pub struct Checked {
    authorizer: Arc<dyn Authorizer>,
}

impl Checked {
    pub async fn check(&self, actor: &Actor) -> Result<(), AppError> {
        self.authorizer.authorize(actor, &GET_INVOICE.on(invoice(1))).await
    }
}

pub struct Skip;

impl Skip {
    pub(crate) async fn check(&self, _: &Actor) -> Result<(), AppError> {
        Ok(())
    }
}

pub struct Other {
    pub worker: Skip,
}

impl Deref for crate::invoices::GetInvoice {
    type Target = Other;

    fn deref(&self) -> &Other {
        &self.other
    }
}
";
        let execute = "\
use kernel::{Actor, AppError};

impl crate::invoices::GetInvoice {
    pub async fn execute(&self, actor: &Actor) -> Result<(), AppError> {
        self.worker.check(actor).await
    }
}
";
        let mut wrong = Vec::new();
        for (visibility, refused) in [
            ("", true),
            ("pub(self) ", true),
            ("pub(in crate::invoices) ", true),
            ("pub(crate) ", false),
            ("pub(super) ", false),
            ("pub(in crate) ", false),
            ("pub ", false),
        ] {
            // The `impl` in a module beside the struct's.
            let found = problems(&[
                ("invoices", &invoice(visibility, "")),
                ("checks", checks),
                ("execute", execute),
            ]);
            let told = found.len() == 1
                && found[0]
                    .starts_with(&format!("{SRC}/execute.rs:4: `GetInvoice::execute` takes"))
                && found[0].contains("a field that the caller cannot name");
            if (refused && !told) || (!refused && !found.is_empty()) {
                wrong.push(format!("{visibility:?}: {found:#?}"));
            }
            // In a module inside the struct's, which names each of them.
            let inside = format!("mod execute {{\n{execute}}}\n\n");
            let found = problems(&[
                ("invoices", &invoice(visibility, &inside)),
                ("checks", checks),
            ]);
            if !found.is_empty() {
                wrong.push(format!("{visibility:?}, inside: {found:#?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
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
    fn an_attribute_named_by_a_raw_identifier_is_that_attribute() {
        // The review of 0cbdeb2: rustc 1.97.0 reads `#[r#cfg(test)]`,
        // `#[r#cfg_attr(…)]` and `#[r#path = …]` as the attributes without
        // `r#`, so the issue's first case was open again through them.
        for body in [
            format!("#[r#cfg(test)]\n        {{\n            {ASK}?;\n        }}\n        {LOAD}"),
            format!("#[r#cfg(test)]\n        {ASK}?;\n        {LOAD}"),
            format!(
                "{{\n            #![r#cfg(test)]\n            {ASK}?;\n        }}\n        {LOAD}"
            ),
            format!("#[r#cfg_attr(unix, r#cfg(test))]\n        {ASK}?;\n        {LOAD}"),
            format!(
                "match id {{\n            #[r#cfg(test)]\n            0 => {ASK},\n            _ => \
                 {LOAD},\n        }}"
            ),
        ] {
            let text = use_case(&body, LOAD);
            assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");
        }
        // An item that only a build with `test` compiles answers no call:
        // without it, a glob may.
        let own = |attribute: &str| {
            format!(
                "{attribute}\nasync fn readable(authorizer: &dyn Authorizer, actor: &Actor, id: \
                 u64) -> Result<(), AppError> {{\n    \
                 authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await\n}}\n\
                 use invoices_domain::*;\n"
            )
        };
        let call = "readable(self.authorizer.as_ref(), actor, id).await";
        for (attribute, refused) in [
            ("#[r#cfg(test)]", true),
            ("#[r#cfg_attr(not(test), r#cfg(any()))]", true),
            ("#[r#cfg(not(test))]", false),
        ] {
            let imports = own(attribute);
            assert_eq!(
                with_lookup(&imports, call).len(),
                usize::from(refused),
                "{imports}"
            );
        }
        // A module that only a build with `test` compiles is not checked,
        // and a module is read from the file that its `#[r#path]` names.
        let fixture = crate::Fixture::new();
        let never = use_case(LOAD, LOAD);
        fixture.write(
            &format!("{SRC}/lib.rs"),
            "#[r#cfg(test)]\nmod testing;\n\n#[r#path = \"live.rs\"]\nmod get_invoice;\n",
        );
        fixture.write(&format!("{SRC}/testing.rs"), &never);
        fixture.write(&format!("{SRC}/get_invoice.rs"), &never);
        fixture.write(&format!("{SRC}/live.rs"), &use_case(ASK, LOAD));
        assert_eq!(check(&fixture.0), Ok(Vec::new()));
        fixture.write(&format!("{SRC}/live.rs"), &never);
        let found = check(&fixture.0).expect("the fixture can be read");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].starts_with(&format!("{SRC}/live.rs:")),
            "{}",
            found[0]
        );
    }

    #[test]
    fn a_test_is_in_no_build_without_tests() {
        // The review of 0cbdeb2: rustc compiles a function marked as a
        // test only where `test` holds, however the attribute is written,
        // so that in every other build a call of its name goes to what a
        // glob brings in. rustc 1.97.0 ran the glob's function, which asks
        // nothing, for each of the first nine of these.
        let own = |attribute: &str| {
            format!(
                "{attribute}\nasync fn readable(authorizer: &dyn Authorizer, actor: &Actor, id: \
                 u64) -> Result<(), AppError> {{\n    \
                 authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await\n}}\n\
                 use invoices_domain::*;\n"
            )
        };
        let call = "readable(self.authorizer.as_ref(), actor, id).await";
        for attribute in [
            "#[test]",
            "#[r#test]",
            "#[core::prelude::v1::test]",
            "#[::core::prelude::v1::test]",
            "#[std::prelude::rust_2024::test]",
            "#[cfg_attr(all(), test)]",
            "#[cfg_attr(not(test), test)]",
            "#[r#cfg_attr(not(test), r#test)]",
            "#[cfg_attr(all(), core::prelude::v1::test)]",
            // Another crate's, which puts `#[::core::prelude::v1::test]` on
            // the function it writes.
            "#[tokio::test]",
            "#[tokio::test(flavor = \"multi_thread\")]",
            // Some build without `test` has it, and another not.
            "#[cfg_attr(unix, test)]",
        ] {
            let imports = own(attribute);
            assert_eq!(with_lookup(&imports, call).len(), 1, "{imports}");
        }
        // A `cfg_attr` that marks it only where `test` holds leaves it in
        // every build without `test`.
        for attribute in [
            "#[cfg_attr(test, test)]",
            "#[cfg_attr(all(test, unix), tokio::test)]",
        ] {
            let imports = own(attribute);
            assert_eq!(
                with_lookup(&imports, call),
                Vec::<String>::new(),
                "{imports}"
            );
        }
        // An entry point marked as a test is in no build without `test`, so
        // it is not checked.
        let marked = "#[test]\npub async fn execute(actor: &Actor) -> Result<(), AppError> {\n    \
                      Ok(())\n}\n";
        assert_eq!(problems(&[("marked", marked)]), Vec::<String>::new());
    }

    /// A free entry point, `execute`, that asks nothing, under `attribute`.
    fn marked(attribute: &str) -> String {
        format!(
            "{attribute}\npub async fn execute(actor: &Actor) -> Result<(), AppError> {{\n    \
             Ok(())\n}}\n"
        )
    }

    #[test]
    fn only_the_built_in_test_attribute_leaves_an_item_out() {
        // The review of f686766: with `my_macros::test` an attribute that
        // gives back the item it is given, rustc 1.97.0 compiled each of
        // these in a build without `test`, and ran `execute`, which asks
        // nothing. Only the built-in `#[test]` leaves an item out of such a
        // build: another attribute of that name, whatever it does, leaves
        // the item read and checked.
        let never = use_case(LOAD, LOAD);
        let execute = "    /// The invoice.\n    pub async fn execute";
        for text in [
            never.replace(
                execute,
                "    /// The invoice.\n    #[my_macros::test]\n    pub async fn execute",
            ),
            never.replace("impl GetInvoice {", "#[my_macros::test]\nimpl GetInvoice {"),
            format!("#[my_macros::test]\nmod inner {{\n{never}}}\n"),
        ] {
            let found = problems(&[("get_invoice", &text)]);
            assert_eq!(found.len(), 1, "{text}");
            assert!(
                found[0].contains("`GetInvoice::execute` takes"),
                "{}",
                found[0]
            );
        }
        for attribute in [
            "#[my_macros::test]",
            "#[tokio::test]",
            "#[cfg_attr(all(), tokio::test)]",
            "#[cfg_attr(unix, my_macros::r#test)]",
        ] {
            assert_eq!(
                problems(&[("marked", &marked(attribute))]).len(),
                1,
                "{attribute}"
            );
        }
        // The built-in one, however a path names it, still leaves its
        // function out; a path that no prelude has does not name it.
        for attribute in [
            "#[test]",
            "#[r#test]",
            "#[core::prelude::v1::test]",
            "#[::std::prelude::rust_2021::test]",
            "#[std::prelude::rust_future::r#test]",
            "#[cfg_attr(all(), core::prelude::rust_2024::test)]",
        ] {
            assert_eq!(
                problems(&[("marked", &marked(attribute))]),
                Vec::<String>::new(),
                "{attribute}"
            );
        }
        for attribute in [
            "#[::test]",
            "#[core::test]",
            "#[core::prelude::rust_2027::test]",
        ] {
            assert_eq!(
                problems(&[("marked", &marked(attribute))]).len(),
                1,
                "{attribute}"
            );
        }
        // In a body, a function that such an attribute marks takes its name
        // there: rustc 1.97.0 ran it, not the module's `readable`.
        let nested = |attribute: &str| {
            format!(
                "{attribute}\n        async fn readable(_: &dyn Authorizer, _: &Actor, _: u64) -> \
                 Result<(), AppError> {{\n            Ok(())\n        }}\n        \
                 readable(self.authorizer.as_ref(), actor, id).await"
            )
        };
        assert_eq!(
            with_lookup(
                "use crate::lookup::readable;",
                &nested("#[my_macros::test]")
            )
            .len(),
            1
        );
        assert_eq!(
            with_lookup("use crate::lookup::readable;", &nested("#[test]")),
            Vec::<String>::new()
        );
    }

    /// `GetInvoice`, in a file that starts with `imports`, whose `execute`,
    /// under `on_execute` in an `impl` under `on_impl`, calls `check`: its
    /// own, which asks, under `#[cfg(feature = "audit")]`, and in a build
    /// without that feature the one that a trait gives every type, which
    /// asks nothing.
    fn beside_a_trait(imports: &str, on_impl: &str, on_execute: &str) -> String {
        format!(
            "\
{imports}
use std::{{future::Ready, sync::Arc}};

use kernel::{{Actor, AppError, Authorizer}};

/// Fetches an invoice.
pub struct GetInvoice {{
    authorizer: Arc<dyn Authorizer>,
}}

{on_impl}
impl GetInvoice {{
    /// The invoice.
    {on_execute}
    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        self.check(actor, id).await
    }}
}}

impl GetInvoice {{
    #[cfg(feature = \"audit\")]
    async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError> {{
        {ASK}
    }}
}}

/// A `check` that every type has, which asks nothing.
pub trait Check {{
    fn check(&self, _: &Actor, _: u64) -> Ready<Result<(), AppError>> {{
        std::future::ready(Ok(()))
    }}
}}

impl<T> Check for T {{}}
"
        )
    }

    /// A free `execute`, in a file that starts with `imports`, under
    /// `on_execute`, that calls `readable`: the module's own, which asks,
    /// under `#[cfg(feature = "audit")]`, and in a build without that
    /// feature the one that a glob brings in, which asks nothing.
    fn beside_a_glob(imports: &str, on_execute: &str) -> String {
        format!(
            "\
{imports}
use kernel::{{Actor, AppError, Authorizer}};

mod stubs {{
    use kernel::{{Actor, AppError, Authorizer}};

    pub(crate) async fn readable(_: &dyn Authorizer, _: &Actor, _: u64) -> Result<(), AppError> {{
        Ok(())
    }}
}}

use stubs::*;

#[cfg(feature = \"audit\")]
async fn readable(authorizer: &dyn Authorizer, actor: &Actor, id: u64) -> Result<(), AppError> {{
    authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await
}}

{on_execute}
pub async fn execute(authorizer: &dyn Authorizer, actor: &Actor, id: u64) -> Result<(), AppError> {{
    readable(authorizer, actor, id).await
}}
"
        )
    }

    /// The problems of a free `execute`, under `on_execute`, that calls
    /// `readable`: the one of lookup.rs, which asks, that a `use` under
    /// `#[cfg(feature = "audit")]` brings in, and in a build without that
    /// feature the one of noop.rs, which asks nothing, that a glob brings in.
    fn beside_a_used_glob(on_execute: &str) -> Vec<String> {
        let text = format!(
            "\
use kernel::{{Actor, AppError, Authorizer}};

use crate::noop::*;
#[cfg(feature = \"audit\")]
use crate::lookup::readable;

{on_execute}
pub async fn execute(authorizer: &dyn Authorizer, actor: &Actor, id: u64) -> Result<(), AppError> {{
    readable(authorizer, actor, id).await
}}
"
        );
        let noop = "pub(crate) async fn readable(_: &dyn Authorizer, _: &Actor, _: u64) -> \
                    Result<(), AppError> {\n    Ok(())\n}\n";
        problems(&[("get_invoice", &text), ("lookup", READABLE), ("noop", noop)])
    }

    #[test]
    fn a_caller_that_another_test_attribute_marks_needs_what_it_calls_in_every_build() {
        // The review of 1c9df1a: with `my_macros::test` an attribute that
        // gives back the item it is given, rustc 1.97.0 and 1.100.1
        // compiled each of these callers in a build without `test` and
        // without `audit`, where `execute` ran the `check` that the trait
        // gives every type, or the `readable` that the glob brings in, which
        // ask nothing. The check took the caller for one that only builds
        // with `test` have, and so needed what it calls in none: such an
        // attribute may leave its item in any build, so what the item calls
        // must be in each.
        let refused = |found: Vec<String>, name: &str, text: &str| {
            assert_eq!(found.len(), 1, "{text}{found:#?}");
            assert!(
                found[0].contains(&format!(
                    "`{name}` takes the caller's `Actor` but never asks"
                )),
                "{}",
                found[0]
            );
        };
        for (imports, attribute) in [
            ("", "#[my_macros::test]"),
            ("", "#[cfg_attr(not(feature = \"audit\"), my_macros::test)]"),
            ("", "#[tokio::test]"),
            // rustc 1.97.0 reads these as `my_macros::test`.
            ("use my_macros::test;", "#[test]"),
            ("use my_macros::test as only_in_tests;", "#[only_in_tests]"),
        ] {
            // On the method, on its `impl`, and on a free function.
            for text in [
                beside_a_trait(imports, "", attribute),
                beside_a_trait(imports, attribute, ""),
            ] {
                refused(
                    problems(&[("get_invoice", &text)]),
                    "GetInvoice::execute",
                    &text,
                );
            }
            let text = beside_a_glob(imports, attribute);
            refused(problems(&[("get_invoice", &text)]), "execute", &text);
        }
        let found = beside_a_used_glob("#[my_macros::test]");
        assert!(
            found.iter().any(|problem| problem.contains(
                "A caller that an attribute named `test` marks, other than the built-in \
                 `#[test]`, as `#[tokio::test]` does, or whose `impl` one marks, may be in any \
                 build without `test`, so what it calls must be in each."
            )),
            "{found:#?}"
        );
        refused(found, "execute", "beside_a_used_glob");

        // As without the attribute, and where it marks the item only in
        // builds that have the method, or around an inline module.
        let inline = |text: &str| format!("#[my_macros::test]\nmod inner {{\n{text}}}\n");
        for text in [
            beside_a_trait("", "", ""),
            beside_a_trait("", "", "#[cfg_attr(feature = \"x\", my_macros::test)]"),
            inline(&beside_a_trait("", "", "")),
        ] {
            refused(
                problems(&[("get_invoice", &text)]),
                "GetInvoice::execute",
                &text,
            );
        }
        for text in [
            beside_a_glob("", ""),
            beside_a_glob("", "#[cfg_attr(feature = \"x\", my_macros::test)]"),
            inline(&beside_a_glob("", "")),
        ] {
            refused(problems(&[("get_invoice", &text)]), "execute", &text);
        }
        refused(beside_a_used_glob(""), "execute", "beside_a_used_glob");

        // The built-in `#[test]` still leaves its item out of each build
        // without `test`, where it marks it: rustc 1.97.0 compiled the free
        // `execute` under `#[cfg_attr(not(feature = "audit"), test)]` only
        // with `audit`, where the module's `readable` is.
        for attribute in ["#[test]", "#[cfg_attr(not(feature = \"audit\"), test)]"] {
            let text = beside_a_glob("", attribute);
            assert_eq!(
                problems(&[("get_invoice", &text)]),
                Vec::<String>::new(),
                "{text}"
            );
        }
        assert_eq!(
            problems(&[("get_invoice", &beside_a_trait("", "", "#[test]"))]),
            Vec::<String>::new()
        );
        let text = beside_a_glob("", "#[cfg_attr(feature = \"audit\", test)]");
        refused(problems(&[("get_invoice", &text)]), "execute", &text);
    }

    #[test]
    fn a_test_attribute_that_the_crate_may_name_otherwise_leaves_its_item_checked() {
        // Further to the review of f686766: rustc 1.97.0 reads `#[test]` as
        // the `test` that a `use` brings into the module, or a block, or
        // that `#[macro_use] extern crate` loads, and a path from `core` or
        // `std` as one through a module of that name that the crate
        // declares or brings in. It compiled and ran `execute` with each.
        // The check does not follow names so far: where the crate brings in
        // a `test` anywhere, or loads macros so, no `#[test]` is the
        // built-in one, and where it takes `core` or `std`, no path from
        // them is.
        let shim = "mod shim {\n    pub mod prelude {\n        pub mod rust_2024 {\n            pub \
                    use my_macros::test;\n        }\n    }\n}\n";
        for (imports, attribute) in [
            ("use my_macros::test;\n", "#[test]"),
            ("use my_macros::test as r#test;\n", "#[r#test]"),
            ("use my_macros::{other, test};\n", "#[test]"),
            (
                "mod core {\n    pub mod prelude {\n        pub mod v1 {\n            pub use \
                 my_macros::test;\n        }\n    }\n}\n",
                "#[core::prelude::v1::test]",
            ),
            (
                &format!("use self::shim as std;\n{shim}"),
                "#[std::prelude::rust_2024::test]",
            ),
            (
                &format!("use self::shim as core;\n{shim}"),
                "#[::core::prelude::rust_2024::test]",
            ),
        ] {
            let text = format!("{imports}\n{}", marked(attribute));
            assert_eq!(problems(&[("marked", &text)]).len(), 1, "{text}");
        }
        // A `use` in a block, or in another module, counts as well.
        for other in [
            "fn other() {\n    use my_macros::test;\n}\n",
            "mod inner {\n    use my_macros::test;\n}\n",
        ] {
            let found = problems(&[("marked", &marked("#[test]")), ("other", other)]);
            assert_eq!(found.len(), 1, "{other}");
        }
        let fixture = crate::Fixture::new();
        fixture.write(&format!("{SRC}/marked.rs"), &marked("#[test]"));
        for lib in [
            "#[macro_use]\nextern crate my_macros;\n\nmod marked;\n",
            "#[cfg_attr(unix, macro_use)]\nextern crate my_macros;\n\nmod marked;\n",
        ] {
            fixture.write(&format!("{SRC}/lib.rs"), lib);
            let found = check(&fixture.0).expect("the fixture can be read");
            assert_eq!(found.len(), 1, "{lib}");
        }
        // Without them, the built-in one leaves its function out.
        fixture.write(
            &format!("{SRC}/lib.rs"),
            "extern crate my_macros;\nuse my_macros::other;\nmod marked;\n",
        );
        assert_eq!(check(&fixture.0), Ok(Vec::new()));
        // `extern crate … as core;` takes `core`, and `extern crate core;`
        // names Rust's own.
        fixture.write(
            &format!("{SRC}/marked.rs"),
            &marked("#[core::prelude::v1::test]"),
        );
        for (lib, refused) in [
            ("extern crate my_macros as core;\nmod marked;\n", true),
            ("extern crate core;\nmod marked;\n", false),
        ] {
            fixture.write(&format!("{SRC}/lib.rs"), lib);
            let found = check(&fixture.0).expect("the fixture can be read");
            assert_eq!(found.len(), usize::from(refused), "{lib}");
        }
    }

    #[test]
    fn a_macro_in_a_pattern_may_bind_any_name() {
        // The review of 0cbdeb2: rustc 1.97.0 binds the names that a macro
        // in a pattern expands to, in a `let`, a parameter, a closure's
        // parameter and a match arm: after `let bind!(readable) = skip;`,
        // `readable(…)` calls `skip`. The check does not expand the macro,
        // so after one it follows no name to the module's function, to the
        // end of the macro's scope.
        let call = "readable(self.authorizer.as_ref(), actor, id).await";
        for body in [
            format!("let bind!(readable) = skip;\n        {call}"),
            format!("let bind!(other) = skip;\n        {call}"),
            format!("let (bind!(readable), _) = (skip, 0);\n        {call}"),
            format!(
                "if let Some(bind!(readable)) = self.skip {{\n            return {call};\n        \
                 }}\n        {LOAD}"
            ),
            format!(
                "match self.skip {{\n            Some(bind!(readable)) => {call},\n            None \
                 => {LOAD},\n        }}"
            ),
            format!(
                "for bind!(readable) in self.skips.iter() {{\n            {call}?;\n        }}\n        \
                 {LOAD}"
            ),
            format!(
                "let check = |bind!(readable): Skip| async move {{ {call} }};\n        check(skip).await"
            ),
        ] {
            let found = with_lookup("use crate::lookup::readable;", &body);
            assert_eq!(found.len(), 1, "{body}");
        }
        // A parameter written with a macro.
        let text = format!(
            "use crate::lookup::readable;\n{}",
            use_case(call, LOAD).replacen(
                "pub async fn execute(&self, actor: &Actor, id: u64)",
                "pub async fn execute(&self, actor: &Actor, id: u64, bind!(readable): Skip)",
                1,
            )
        );
        assert_eq!(
            problems(&[("get_invoice", &text), ("lookup", READABLE)]).len(),
            1,
            "{text}"
        );
        // Before the macro, after its scope, and by the method's name, a
        // call still asks.
        for body in [
            format!("let found = {call}?;\n        let bind!(readable) = skip;\n        Ok(found)"),
            format!("{{\n            let bind!(readable) = skip;\n        }}\n        {call}"),
            format!(
                "if let Some(bind!(readable)) = self.skip {{\n            drop(readable);\n        \
                 }}\n        {call}"
            ),
            format!(
                "match self.skip {{\n            Some(bind!(readable)) => drop(readable),\n            \
                 None => {{}}\n        }}\n        {call}"
            ),
            format!("let check = |bind!(readable): Skip| drop(readable);\n        {call}"),
            format!("let bind!(authorizer) = skip;\n        {ASK}"),
        ] {
            assert_eq!(
                with_lookup("use crate::lookup::readable;", &body),
                Vec::<String>::new(),
                "{body}"
            );
        }
    }

    /// `GetInvoice`, whose `execute` calls `readable`, in a file that starts
    /// with `imports`, then a module `stubs` whose `readable` asks nothing,
    /// brought in by a glob, then the module's own `readable`, which asks,
    /// under `attribute`.
    fn beside_stubs(imports: &str, attribute: &str) -> String {
        format!(
            "{imports}\nmod stubs {{\n    pub(crate) async fn readable(_: &dyn Authorizer, _: &Actor, \
             _: u64) -> Result<(), AppError> {{\n        Ok(())\n    }}\n}}\n\nuse stubs::*;\n\n\
             {attribute}\nasync fn readable(authorizer: &dyn Authorizer, actor: &Actor, id: u64) \
             -> Result<(), AppError> {{\n    \
             authorizer.authorize(actor, &GET_INVOICE.on(invoice(id))).await\n}}\n\n{}",
            use_case("readable(self.authorizer.as_ref(), actor, id).await", LOAD)
        )
    }

    #[test]
    fn a_test_attribute_that_a_use_names_otherwise_is_a_test() {
        // The review of bd5e240: after `use std::prelude::rust_2024::test as
        // only_in_tests;`, rustc 1.97.0 and 1.100.1 read `#[only_in_tests]`
        // as the built-in `#[test]`, so that a build without `test` left out
        // the `readable` under `#[cfg_attr(not(test), only_in_tests)]`, and
        // ran the glob's, which asks nothing. rustc 1.97.0 did so for each of
        // these, the asking `readable` under the attribute alone.
        let shim = |used: &str| format!("mod shim {{\n    pub use {used};\n}}\n");
        let mut wrong = Vec::new();
        for (imports, attribute) in [
            (
                "use std::prelude::rust_2024::test as only_in_tests;".to_owned(),
                "#[cfg_attr(not(test), only_in_tests)]",
            ),
            (
                "use std::prelude::rust_2024::test as only_in_tests;".to_owned(),
                "#[only_in_tests]",
            ),
            (
                "use core::prelude::v1::{test as only};".to_owned(),
                "#[only]",
            ),
            (
                "use std::prelude::v1::r#test as r#only;".to_owned(),
                "#[r#only]",
            ),
            (
                "use std::prelude::v1::test as only;".to_owned(),
                "#[self::only]",
            ),
            // Through the crate's own modules: a `use` of a `use`, a glob,
            // and a path.
            (
                format!(
                    "{}use shim::t as only;",
                    shim("std::prelude::v1::test as t")
                ),
                "#[only]",
            ),
            (
                format!("{}use shim::*;", shim("std::prelude::v1::test as only")),
                "#[only]",
            ),
            (shim("std::prelude::v1::test as only"), "#[shim::only]"),
            // Names as rustc compares them, after NFC.
            (
                "use std::prelude::v1::test as \u{212a}eep;".to_owned(),
                "#[Keep]",
            ),
            (
                "use std::prelude::v1::test as Keep;".to_owned(),
                "#[\u{212a}eep]",
            ),
            (
                "use std::prelude::v1::test as caf\u{e9};".to_owned(),
                "#[cafe\u{301}]",
            ),
            (
                format!(
                    "{}use shim::cafe\u{301} as only;",
                    shim("std::prelude::v1::test as caf\u{e9}")
                ),
                "#[only]",
            ),
        ] {
            let text = beside_stubs(&imports, attribute);
            let found = problems(&[("get_invoice", &text)]);
            if found.len() != 1 || !found[0].contains("`GetInvoice::execute` takes") {
                wrong.push(format!("{imports} {attribute}: {}", found.len()));
            }
        }
        // Where every build without `test` keeps it, and for the attributes
        // of other names, the function asks as before: another crate's, as
        // `#[async_trait]` or `#[tracing::instrument]`, is read as written.
        for (imports, attribute) in [
            (
                "use std::prelude::v1::test as only;",
                "#[cfg_attr(test, only)]",
            ),
            ("use std::prelude::v1::test as only;", "#[inline]"),
            (
                "use std::prelude::v1::test as only;",
                "#[tracing::instrument]",
            ),
            ("use async_trait::async_trait;", "#[async_trait]"),
        ] {
            let text = beside_stubs(imports, attribute);
            let found = problems(&[("get_invoice", &text)]);
            if !found.is_empty() {
                wrong.push(format!("{imports} {attribute}: {}", found.len()));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_module_is_read_from_the_file_that_rustc_reads_for_its_name() {
        // The review of bd5e240: rustc compares names after NFC, which makes
        // the Kelvin sign `K`, so that rustc 1.97.0 read `mod \u{212a}elvin;`
        // from Kelvin.rs, and the `mod inner;` of `mod \u{212a} { … }` from
        // K/inner.rs, where the check looked for files named with the Kelvin
        // sign, found none, and checked none of their use cases.
        let never = use_case(LOAD, LOAD);
        let mut wrong = Vec::new();
        for (lib, file) in [
            ("mod \u{212a}elvin;\n", "Kelvin.rs"),
            ("mod \u{212a} {\n    mod inner;\n}\n", "K/inner.rs"),
            (
                "mod r#\u{212a}elvin {\n    mod inner;\n}\n",
                "Kelvin/inner.rs",
            ),
        ] {
            let fixture = crate::Fixture::new();
            fixture.write(&format!("{SRC}/lib.rs"), lib);
            fixture.write(&format!("{SRC}/{file}"), &never);
            let found = check(&fixture.0).expect("the fixture can be read");
            if found.len() != 1
                || !found[0].starts_with(&format!("{SRC}/{file}:"))
                || !found[0].contains("`GetInvoice::execute` takes")
            {
                wrong.push(format!("{lib:?}: {found:#?}"));
            }
            fixture.write(&format!("{SRC}/{file}"), &use_case(ASK, LOAD));
            let found = check(&fixture.0).expect("the fixture can be read");
            if !found.is_empty() {
                wrong.push(format!("{lib:?}, asking: {found:#?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_module_whose_file_is_not_there_is_refused() {
        // The review of bd5e240: the check skipped, without a word, a `mod x;`
        // whose file it did not find. rustc 1.97.0 fails a build that
        // compiles such a module (E0583), and reads it as each of these
        // `lib.rs` says in a build that compiles it, with the feature `x`
        // or without it.
        let asks = use_case(ASK, LOAD);
        let mut wrong = Vec::new();
        for (lib, files) in [
            ("mod missing;\n", &[][..]),
            ("#[cfg(feature = \"x\")]\nmod missing;\n", &[]),
            ("mod inline {\n    mod missing;\n}\n", &[]),
            // rustc reads the file that `#[path]` names, and no other.
            ("#[path = \"gone.rs\"]\nmod live;\n", &["live.rs"]),
            // Without the feature, rustc reads imp.rs.
            (
                "#[cfg_attr(feature = \"x\", path = \"x.rs\")]\nmod imp;\n",
                &["x.rs"],
            ),
            // With it, the first `#[path]`.
            (
                "#[cfg_attr(feature = \"x\", path = \"gone.rs\")]\n#[path = \"live.rs\"]\nmod imp;\n",
                &["live.rs"],
            ),
        ] {
            let fixture = crate::Fixture::new();
            fixture.write(&format!("{SRC}/lib.rs"), lib);
            for file in files {
                fixture.write(&format!("{SRC}/{file}"), &asks);
            }
            let found = check(&fixture.0).expect("the fixture can be read");
            if found.len() != 1
                || !found[0].starts_with(&format!("{SRC}/lib.rs:"))
                || !found[0].contains("E0583")
            {
                wrong.push(format!("{lib:?}: {found:#?}"));
            }
        }
        // A file that no build without `test` reads it from need not be
        // there: rustc 1.97.0 compiled each of these, with the feature `x`
        // and without it.
        for (lib, files) in [
            ("#[cfg(test)]\nmod missing;\n", &[][..]),
            (
                "#[cfg_attr(all(), path = \"live.rs\")]\nmod get_invoice;\n",
                &["live.rs"],
            ),
            (
                "#[cfg_attr(feature = \"x\", path = \"x.rs\")]\n#[cfg_attr(not(feature = \"x\"), \
                 path = \"other.rs\")]\nmod imp;\n",
                &["x.rs", "other.rs"],
            ),
            (
                "#[cfg(feature = \"x\")]\n#[cfg_attr(not(feature = \"x\"), path = \
                 \"gone.rs\")]\nmod imp;\n",
                &["imp.rs"],
            ),
            (
                "#[path = \"live.rs\"]\n#[cfg_attr(feature = \"x\", path = \"gone.rs\")]\nmod imp;\n",
                &["live.rs"],
            ),
        ] {
            let fixture = crate::Fixture::new();
            fixture.write(&format!("{SRC}/lib.rs"), lib);
            for file in files {
                fixture.write(&format!("{SRC}/{file}"), &asks);
            }
            let found = check(&fixture.0).expect("the fixture can be read");
            if !found.is_empty() {
                wrong.push(format!("{lib:?}: {found:#?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_module_whose_folder_rustc_names_after_nfc_is_refused() {
        // rustc 1.97.0 read the `mod inner;` of `mod cafe\u{301} { … }`,
        // written with a combining accent, from caf\u{e9}/inner.rs, the name
        // after NFC, though cafe\u{301}/inner.rs was there too. The check does
        // not do NFC, so it cannot tell which file a build reads.
        let fixture = crate::Fixture::new();
        fixture.write(
            &format!("{SRC}/lib.rs"),
            "mod cafe\u{301} {\n    mod inner;\n}\n",
        );
        fixture.write(&format!("{SRC}/cafe\u{301}/inner.rs"), &use_case(ASK, LOAD));
        let found = check(&fixture.0).expect("the fixture can be read");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].starts_with(&format!("{SRC}/lib.rs:")) && found[0].contains("not all ASCII"),
            "{}",
            found[0]
        );
        // A `#[path]` names the folder by itself.
        fixture.write(
            &format!("{SRC}/lib.rs"),
            "#[path = \"cafe\"]\nmod cafe\u{301} {\n    mod inner;\n}\n",
        );
        fixture.write(&format!("{SRC}/cafe/inner.rs"), &use_case(ASK, LOAD));
        assert_eq!(check(&fixture.0), Ok(Vec::new()));
    }

    #[cfg(unix)]
    #[test]
    fn a_module_whose_path_goes_up_out_of_a_symbolic_link_is_refused() {
        // The review of c729ea1: with src/link a symbolic link to
        // ../elsewhere/inner, rustc 1.97.0 and 1.100.1 read the module of
        // `#[path = "link/../real.rs"] mod m;` from elsewhere/real.rs, as the
        // OS goes up from where the link leads, and the check read
        // src/real.rs, as it dropped `link/..` as written. So it did where
        // the `..` goes up out of the link from the directory of the file
        // that declares the `mod`, read through the link, or from that of an
        // inline module's `#[path]`.
        let application = SRC.trim_end_matches("/src");
        for (files, refused, module) in [
            (
                &[("lib.rs", "#[path = \"link/../real.rs\"]\npub mod m;\n")][..],
                "lib.rs:2",
                "m",
            ),
            (
                &[
                    ("lib.rs", "pub mod link;\n"),
                    (
                        "../elsewhere/inner/mod.rs",
                        "#[path = \"../real.rs\"]\npub mod m;\n",
                    ),
                ][..],
                "link/mod.rs:2",
                "m",
            ),
            (
                &[(
                    "lib.rs",
                    "#[path = \"link/..\"]\npub mod inline {\n    pub mod real;\n}\n",
                )][..],
                "lib.rs:3",
                "inline::real",
            ),
        ] {
            let fixture = crate::Fixture::new();
            // What the check read, which asks, and what rustc reads, which
            // does not.
            fixture.write(&format!("{SRC}/real.rs"), &use_case(ASK, LOAD));
            fixture.write(
                &format!("{application}/elsewhere/real.rs"),
                &use_case(LOAD, LOAD),
            );
            fixture.write(&format!("{application}/elsewhere/inner/.keep"), "");
            for (path, text) in files {
                fixture.write(&format!("{SRC}/{path}"), text);
            }
            std::os::unix::fs::symlink("../elsewhere/inner", fixture.0.join(SRC).join("link"))
                .expect("a symbolic link");
            let found = check(&fixture.0).expect("the fixture can be read");
            assert!(
                found.len() == 1
                    && found[0].starts_with(&format!("{SRC}/{refused}: "))
                    && found[0].contains(&format!("module `{module}`"))
                    && found[0].contains("symbolic link"),
                "{found:#?}"
            );
            // Through a directory, the `..` goes up where it is written.
            fs::remove_file(fixture.0.join(SRC).join("link")).expect("remove the link");
            fixture.write(&format!("{SRC}/link/.keep"), "");
            for (path, text) in files {
                if path.starts_with("../") {
                    fixture.write(&format!("{SRC}/link/mod.rs"), text);
                }
            }
            assert_eq!(check(&fixture.0), Ok(Vec::new()), "{files:?}");
        }
    }

    #[test]
    fn an_inline_modules_path_is_beside_the_file_that_declares_it() {
        // The review of e69ae70: in a/b.rs, a file named after its module,
        // rustc reads the `mod inner;` of `#[path = "x"] mod inline { … }`
        // from a/x/inner.rs, where the check read a/b/x/inner.rs, and so
        // passed a use case that never asks. A `#[path]` on an inline module
        // is joined to the directory of the file that declares it: b/ goes
        // in only before the first inline module without one, or a `mod`
        // outside them. rustc 1.97.0 and 1.100.1 read each module here from
        // the files `read` names, and none of `decoys`, with the feature `x`
        // and without it.
        let never = use_case(LOAD, LOAD);
        let asks = use_case(ASK, LOAD);
        let deeper = "#[path = \"y\"]\nmod deep {\n    mod leaf;\n}\nmod plain;\n";
        let mut wrong = Vec::new();
        for (file, text, between, read, decoys) in [
            (
                "a/b.rs",
                "#[path = \"x\"]\nmod inline {\n    mod inner;\n}\n",
                None,
                &["a/x/inner.rs"][..],
                &["a/b/x/inner.rs"][..],
            ),
            (
                "a/b.rs",
                "#[path = \"x\"]\nmod outer {\n    mod inline {\n        mod inner;\n    }\n}\n",
                None,
                &["a/x/inline/inner.rs"],
                &["a/b/x/inline/inner.rs"],
            ),
            (
                "a/b.rs",
                "#[path = \"x\"]\nmod outer {\n    #[path = \"y\"]\n    mod inline {\n        mod \
                 inner;\n    }\n}\n",
                None,
                &["a/x/y/inner.rs"],
                &["a/b/x/y/inner.rs"],
            ),
            (
                "a/b.rs",
                "#[path = \"x\"]\nmod inline {\n    #[path = \"p.rs\"]\n    mod inner;\n}\n",
                None,
                &["a/x/p.rs"],
                &["a/b/x/p.rs"],
            ),
            (
                "a/b.rs",
                "#[cfg_attr(feature = \"x\", path = \"x\")]\n#[cfg_attr(not(feature = \"x\"), \
                 path = \"z\")]\nmod inline {\n    mod inner;\n}\n",
                None,
                &["a/x/inner.rs", "a/z/inner.rs"],
                &["a/b/x/inner.rs", "a/b/z/inner.rs"],
            ),
            // The modules of a file that such an inline module holds.
            (
                "a/b.rs",
                "#[path = \"x\"]\nmod inline {\n    mod inner;\n}\n",
                Some(("a/x/inner.rs", deeper)),
                &["a/x/y/leaf.rs", "a/x/inner/plain.rs"],
                &["a/x/inner/y/leaf.rs", "a/x/plain.rs", "a/b/x/inner.rs"],
            ),
            // An inline module without a `#[path]` goes into b/ first.
            (
                "a/b.rs",
                "mod outer {\n    #[path = \"x\"]\n    mod inline {\n        mod inner;\n    \
                 }\n}\n",
                None,
                &["a/b/outer/x/inner.rs"],
                &["a/outer/x/inner.rs"],
            ),
            (
                "a/b.rs",
                "mod inline {\n    #[path = \"p.rs\"]\n    mod inner;\n}\n",
                None,
                &["a/b/inline/p.rs"],
                &["a/inline/p.rs"],
            ),
            (
                "a/b.rs",
                "#[path = \"p.rs\"]\nmod inner;\n",
                None,
                &["a/p.rs"],
                &["a/b/p.rs"],
            ),
            (
                "a/b.rs",
                "mod inner;\n",
                None,
                &["a/b/inner.rs"],
                &["a/inner.rs"],
            ),
            // In a `mod.rs`, b/ is the file's own directory.
            (
                "a/b/mod.rs",
                "#[path = \"x\"]\nmod inline {\n    mod inner;\n}\n",
                None,
                &["a/b/x/inner.rs"],
                &["a/x/inner.rs"],
            ),
        ] {
            let fixture = crate::Fixture::new();
            fixture.write(&format!("{SRC}/lib.rs"), "mod a;\n");
            fixture.write(&format!("{SRC}/a.rs"), "mod b;\n");
            fixture.write(&format!("{SRC}/{file}"), text);
            if let Some((path, text)) = between {
                fixture.write(&format!("{SRC}/{path}"), text);
            }
            for decoy in decoys {
                fixture.write(&format!("{SRC}/{decoy}"), &asks);
            }
            for path in read {
                fixture.write(&format!("{SRC}/{path}"), &never);
            }
            let found = check(&fixture.0).expect("the fixture can be read");
            let each = read.iter().all(|path| {
                found.iter().any(|problem| {
                    problem.starts_with(&format!("{SRC}/{path}:"))
                        && problem.contains("`GetInvoice::execute` takes")
                })
            });
            if found.len() != read.len() || !each {
                wrong.push(format!("{file}: {text:?}: {found:#?}"));
            }
            for path in read {
                fixture.write(&format!("{SRC}/{path}"), &asks);
            }
            let found = check(&fixture.0).expect("the fixture can be read");
            if !found.is_empty() {
                wrong.push(format!("{file}: {text:?}, asking: {found:#?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_file_that_only_builds_with_test_read_is_not_checked() {
        // The review of e69ae70: builds without `test` read `m` from
        // real.rs, and only those with it from m.rs, a stub for tests, which
        // the check read and refused, and which made `m` a module read from
        // two files, through which no call asks.
        let lib = "#[cfg_attr(not(test), path = \"real.rs\")]\nmod m;\nmod get_invoice;\n";
        let stub = use_case(LOAD, LOAD);
        let found = crate_of(&[
            ("lib.rs", lib),
            ("real.rs", &format!("{}{READABLE}", use_case(ASK, LOAD))),
            ("m.rs", &stub),
            ("get_invoice.rs", &calling("", "crate::m::readable")),
        ]);
        assert_eq!(found, Vec::<String>::new());
        // A file that some build without `test` reads is checked.
        let lib = "#[cfg_attr(feature = \"x\", path = \"real.rs\")]\nmod m;\nmod get_invoice;\n";
        let found = crate_of(&[
            ("lib.rs", lib),
            ("real.rs", &format!("{}{READABLE}", use_case(ASK, LOAD))),
            ("m.rs", &stub),
            ("get_invoice.rs", &calling("", "crate::m::readable")),
        ]);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found[0].starts_with(&format!("{SRC}/m.rs:"))
                && found[1].starts_with(&format!("{SRC}/get_invoice.rs:")),
            "{found:#?}"
        );
    }

    /// A crate whose `lib.rs` reads `mod next;` from l1a.rs or l1b.rs, as
    /// the feature `f1` chooses, each of which its own from l2a.rs or l2b.rs,
    /// as `f2` does, and so on to l`depth`a.rs and l`depth`b.rs, which hold
    /// `last`: each `mod next;` may be read from three places, the usual one
    /// too, which no build reads it from.
    fn chain(depth: usize, last: &str) -> Vec<(String, String)> {
        let next = |level: usize| {
            format!(
                "#[cfg_attr(feature = \"f{level}\", path = \"l{level}a.rs\")]\n\
                 #[cfg_attr(not(feature = \"f{level}\"), path = \"l{level}b.rs\")]\nmod next;\n"
            )
        };
        let mut files = vec![("lib.rs".to_owned(), next(1))];
        for level in 1..=depth {
            let text = if level == depth {
                last.to_owned()
            } else {
                next(level + 1)
            };
            files.push((format!("l{level}a.rs"), text.clone()));
            files.push((format!("l{level}b.rs"), text));
        }
        files
    }

    #[test]
    fn a_module_that_the_files_on_its_way_give_too_many_places_is_refused_at_once() {
        // The review of e69ae70: the check read each file of a chain once for
        // each way to it, 2^depth times, which took 90 s at depth 16, though
        // rustc reads it at once, and from depth 12 refused `next` as not in
        // next.rs, which no build reads it from. Each `mod` on the way to a
        // module multiplies its places, as an inline module around it does.
        let of = |files: &[(String, String)]| {
            let files: Vec<(&str, &str)> = files
                .iter()
                .map(|(path, text)| (path.as_str(), text.as_str()))
                .collect();
            crate_of(&files)
        };
        let started = std::time::Instant::now();
        let found = of(&chain(16, &use_case(LOAD, LOAD)));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        // 3^7 places are past the bound, 3^6 are not.
        assert_eq!(found.len(), 2, "{found:#?}");
        for (problem, file) in found.iter().zip(["l6a.rs", "l6b.rs"]) {
            for told in [
                format!(
                    "{SRC}/{file}:3: the check that use cases ask their Authorizer cannot tell \
                     which file rustc reads the module `next` from"
                ),
                format!(
                    "may give it more than {} places, of which the check tries none",
                    integrations::PLACES
                ),
                "and of the `mod`s on its way from the crate's root".to_owned(),
            ] {
                assert!(problem.contains(&told), "{told}: {problem}");
            }
        }
        // Within the bound, it reads each file, as some build does.
        let found = of(&chain(6, &use_case(LOAD, LOAD)));
        assert_eq!(found.len(), 2, "{found:#?}");
        for (problem, file) in found.iter().zip(["l6a.rs", "l6b.rs"]) {
            assert!(
                problem.starts_with(&format!("{SRC}/{file}:"))
                    && problem.contains("`GetInvoice::execute` takes"),
                "{problem}"
            );
        }
        assert_eq!(of(&chain(6, &use_case(ASK, LOAD))), Vec::<String>::new());
    }

    /// A `lib.rs` whose `mod leaf;` is in `depth` inline modules, each of
    /// which a `cfg_attr` on its own feature may give a `#[path]`: `2^depth`
    /// places that rustc may read it from.
    fn nested(depth: usize) -> String {
        let mut lib = String::new();
        for level in 0..depth {
            let indent = "    ".repeat(level);
            lib.push_str(&format!(
                "{indent}#[cfg_attr(feature = \"f{level}\", path = \"d{level}\")]\n{indent}mod \
                 m{level} {{\n"
            ));
        }
        lib.push_str(&format!("{}mod leaf;\n", "    ".repeat(depth)));
        for level in (0..depth).rev() {
            lib.push_str(&format!("{}}}\n", "    ".repeat(level)));
        }
        lib
    }

    #[test]
    fn a_crate_whose_modules_the_check_would_read_too_often_is_refused_at_once() {
        // The review of 8cbc343: the check took 65 s on a crate of 17 files,
        // whose modules each `cfg_attr` reads from one of two files, which
        // the modules beside it share, 8 deep, as it read each file once for
        // each way down to it, 4^8 ways. Here it took 124 s on 8cbc343's
        // walk. The use cases at the bottom ask: it refuses the crate for
        // the modules that it does not read.
        let declare = |level: usize| -> String {
            (0..2)
                .map(|module| {
                    format!(
                        "#[cfg_attr(feature = \"a{level}\", path = \"A{level}.rs\")]\n\
                         #[path = \"B{level}.rs\"]\nmod m{module};\n"
                    )
                })
                .collect()
        };
        let shared = |depth: usize| {
            let fixture = crate::Fixture::new();
            fixture.write(&format!("{SRC}/lib.rs"), &declare(1));
            for level in 1..=depth {
                let text = if level < depth {
                    declare(level + 1)
                } else {
                    use_case(ASK, LOAD)
                };
                fixture.write(&format!("{SRC}/A{level}.rs"), &text);
                fixture.write(&format!("{SRC}/B{level}.rs"), &text);
            }
            check(&fixture.0).expect("the fixture can be read")
        };
        // Below the bound, it reads each module, and passes.
        assert_eq!(shared(4), Vec::<String>::new());
        let started = std::time::Instant::now();
        let found = shared(8);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        // Each module that it stops at is refused, and nothing else is.
        assert!(!found.is_empty());
        for problem in &found {
            assert!(
                problem.starts_with(&format!("{SRC}/"))
                    && problem.contains(
                        "the check that use cases ask their Authorizer does not read the module `"
                    )
                    && problem.contains(&format!(
                        "stops past {} files and `mod`s read again",
                        integrations::READS
                    ))
                    && problem.ends_with("or modules that do not share their files."),
                "{problem}"
            );
        }
    }

    #[test]
    fn a_module_with_more_places_than_the_check_tries_is_refused_at_once() {
        // The review of 6cbe054: the check took 112 s on this `lib.rs` at
        // depth 14, with or without the module's files, though rustc reads
        // it at once, from one of 2^14 places.
        let fixture = crate::Fixture::new();
        fixture.write(&format!("{SRC}/lib.rs"), &nested(14));
        let mut leaf = String::from(SRC);
        for level in 0..14 {
            leaf.push_str(&format!("/m{level}"));
        }
        fixture.write(&format!("{leaf}/leaf.rs"), &use_case(LOAD, LOAD));
        let started = std::time::Instant::now();
        let found = check(&fixture.0).expect("the fixture can be read");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(found.len(), 1, "{found:#?}");
        let line = line_of(&nested(14), "mod leaf;");
        for told in [
            format!(
                "{SRC}/lib.rs:{line}: the check that use cases ask their Authorizer cannot tell \
                 which file rustc reads the module `m0::m1::m2::m3::m4::m5::m6::m7::m8::m9::m10::\
                 m11::m12::m13::leaf` from"
            ),
            format!(
                "may give it more than {} places, of which the check tries none",
                integrations::PLACES
            ),
        ] {
            assert!(found[0].contains(&told), "{told}: {}", found[0]);
        }
        // At the bound, it tries each, as rustc reads the one there.
        fixture.write(&format!("{SRC}/lib.rs"), &nested(10));
        let mut leaf = String::from(SRC);
        for level in 0..10 {
            leaf.push_str(&format!("/m{level}"));
        }
        fixture.write(&format!("{leaf}/leaf.rs"), &use_case(LOAD, LOAD));
        assert_eq!(1 << 10, integrations::PLACES);
        let found = check(&fixture.0).expect("the fixture can be read");
        assert!(
            !found.is_empty()
                && found
                    .iter()
                    .all(|problem| problem.contains("E0583") || problem.contains("leaf.rs:")),
            "{found:#?}"
        );
        assert!(
            found
                .iter()
                .any(|problem| problem.contains("`GetInvoice::execute` takes")),
            "{found:#?}"
        );
    }

    /// A `lib.rs` that holds `root`, whose modules `m0` to `m{depth - 1}`
    /// each bring in `name` from the next by four `use`s, of which the
    /// `cfg`s on the features `a` and `b` give each build one, and whose
    /// `m0` also holds `first`, and `m{depth}` holds `last`.
    fn used_along(depth: usize, name: &str, root: &str, first: &str, last: &str) -> String {
        let each = [
            "all(feature = \"a\", feature = \"b\")",
            "all(feature = \"a\", not(feature = \"b\"))",
            "all(not(feature = \"a\"), feature = \"b\")",
            "not(any(feature = \"a\", feature = \"b\"))",
        ];
        let mut lib = String::from(root);
        for level in 0..depth {
            lib.push_str(&format!("pub mod m{level} {{\n"));
            for condition in each {
                lib.push_str(&format!(
                    "    #[cfg({condition})]\n    pub use crate::m{next}::{name};\n",
                    next = level + 1,
                ));
            }
            if level == 0 {
                lib.push_str(first);
            }
            lib.push_str("}\n");
        }
        lib.push_str(&format!("pub mod m{depth} {{\n{last}}}\n"));
        lib
    }

    /// The crate's root that [`used_along`] starts from, which brings in the
    /// kernel's `Actor` and its `Authorizer`.
    const ROOT: &str = "\
use kernel::{Actor, Authorizer};
";

    #[test]
    fn a_chain_of_uses_that_cfgs_choose_between_leads_to_a_function_at_once() {
        // The review of c729ea1: the check followed each `use` of a name into
        // the module that it names, once for each way to that module, and
        // kept each function that it found there once for each way too,
        // which took it two minutes on this chain of 12 modules, 4^12 ways,
        // and four times as long with each module more, though rustc
        // compiles it at once, in each build.
        let execute = "    pub async fn execute(actor: &crate::Actor, authorizer: &dyn \
                       crate::Authorizer) -> Result<(), ()> {\n        f(authorizer, actor)\n    \
                       }\n";
        let f = |body: &str| {
            format!(
                "    pub fn f(authorizer: &dyn crate::Authorizer, actor: &crate::Actor) -> \
                 Result<(), ()> {{\n        {body}\n    }}\n"
            )
        };
        let started = std::time::Instant::now();
        let functions = used_along(12, "f", ROOT, execute, &f("authorizer.authorize(actor)"));
        assert_eq!(
            crate_of(&[("lib.rs", &functions)]),
            Vec::<String>::new(),
            "{functions}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        // What each way finds counts as it does on its own.
        let skips = f("let _ = (authorizer, actor);\n        Ok(())");
        let functions = used_along(12, "f", ROOT, execute, &skips);
        let found = crate_of(&[("lib.rs", &functions)]);
        let line = line_of(&functions, "pub async fn execute");
        assert!(
            found.len() == 1
                && found[0].starts_with(&format!(
                    "{SRC}/lib.rs:{line}: `execute` takes the caller's `Actor` but never asks"
                )),
            "{found:#?}"
        );
    }

    #[test]
    fn a_chain_of_uses_that_cfgs_choose_between_leads_to_a_type_at_once() {
        // The review of c729ea1: as for a function, the check found the type
        // that this `impl` names, through a chain of 12 modules, once for
        // each of 4^12 ways, for each method of the `impl`, which took it four
        // minutes, and so did not take it for one type, as it is in each
        // build, and refused `T::execute`, which asks through `T`'s own
        // `check`.
        let methods = |check: &str| {
            format!(
                "{ROOT}
impl crate::m0::T {{
    pub async fn execute(&self, actor: &Actor) -> Result<(), ()> {{
        self.check(actor)
    }}

    fn check(&self, actor: &Actor) -> Result<(), ()> {{
        {check}
    }}
}}
"
            )
        };
        let structure = "    pub struct T {\n        pub authorizer: Box<dyn \
                         crate::Authorizer>,\n    }\n";
        let started = std::time::Instant::now();
        let asks = methods("self.authorizer.authorize(actor)");
        let types = used_along(12, "T", &asks, "", structure);
        assert_eq!(
            crate_of(&[("lib.rs", &types)]),
            Vec::<String>::new(),
            "{types}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        let types = used_along(12, "T", &methods("Ok(())"), "", structure);
        let found = crate_of(&[("lib.rs", &types)]);
        let line = line_of(&types, "pub async fn execute");
        assert!(
            found.len() == 1
                && found[0].starts_with(&format!(
                    "{SRC}/lib.rs:{line}: `T::execute` takes the caller's `Actor` but never asks"
                )),
            "{found:#?}"
        );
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
}
