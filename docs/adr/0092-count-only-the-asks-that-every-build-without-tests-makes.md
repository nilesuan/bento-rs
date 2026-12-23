# 0092. Count only the asks that every build without tests makes

- Status: accepted
- Date: 2026-12-22
- Amends [0080](0080-check-that-use-cases-authorize.md)

## Context

[ADR 0080](0080-check-that-use-cases-authorize.md)'s check reads each application crate as any build without `test` compiles it, and says that a use case that asks only in a way it does not follow "is refused, never let through". CodeRabbit's review of its pull request, PR 273, found that it read what a build selects without the selection (#275). On `main` at `96ab2b9`, on 2026-12-22, `cargo xtask architecture` passed each of these, though no build without `test` asks:

1. a use case whose only ask is in a `#[cfg(test)] { … }` block, or under a `cfg` on a feature or the target;
2. one whose only ask is in a function declared inside it, called or not;
3. one that calls a local closure named as a function of its module that asks: the name was followed to the module's function;
4. one whose `// authorization: <reason>` is text in a string, such as a `#[doc = r#"…"#]`;
5. a module under `#[cfg_attr(unix, cfg(test))]`, read as test code though a build that is not Unix compiles it; and a call to a helper with a version for each target, of which only one asks.

It refused a use case that asks through a field whose type a `cfg` chooses, `#[cfg(not(test))] worker: Checked` then `#[cfg(test)] worker: Stub`: the later field replaced the earlier one. And a file that two `mod`s bring in, as a `#[path]` can, was read only as the first, where a path in it may lead elsewhere.

Its pull request's review, on 2026-12-23, found that the rule that each version must ask made the check refuse a valid call, because it knew a type by its last name only: `invoices::UseCase::execute` calling `self.check(…)`, whose `check` asks, was refused when `metrics::UseCase` had a `check` that does not. And it credited calls that may lead out of the crate in one build: `lookup::readable(…)`, where `lookup` defines `readable` under one `cfg` and re-exports another crate's under the other, and a call through a glob of a module that a `cfg` chooses between two files, of which only one has the function.

#275 weighed evaluating the selection, and refusing where the check cannot tell, against refusing every `cfg`, nested item and shadowed name in a use case, which refuses code that is fine.

## Decision

The check counts only the asks that every build without `test` makes, and refuses where it cannot tell ([`xtask/src/authorization.rs`](../../xtask/src/authorization.rs)).

- **What some build leaves out is absent.** In a function's body, a statement, an expression, a match arm or a field of a struct expression whose `cfg` or `cfg_attr` may leave it out of a build without `test`, as one on a feature or the target may, holds no ask. One that holds in all of them, such as `cfg(not(test))`, counts, and so does one whose `cfg_attr` gives no `cfg`, such as `#[cfg_attr(feature = "x", allow(unused))]`. Where a `cfg` does not parse, the check cannot tell.
- **An item's calls are its own.** An item declared in a body, such as a nested `fn` or an `impl`, holds no ask of the body's, whether or not the body calls it.
- **A name that the body takes is not the module's.** `f(…)` is not followed where a parameter, a `let`, a pattern of a `match`, `if let`, `while let` or `for`, a closure's parameter, or an item or a `use` of a block around it takes `f`, or may, as a function, a constant, a static or a tuple or unit struct does, but not a struct with named fields, which is only a type; nor is a path whose first name an item or a `use` of a block, or a generic type parameter, takes. A `let` takes its names from the next statement, and a block's items from its start.
- **Each version asks.** A call that may lead to more than one function asks only if each of them asks: the versions of a method or a function, the type of each declaration of a field that a build without `test` may compile, and both a module's own function and the one that a `use` brings in by that name, or that the module a path names brings in. A glob's function is one of them unless one of those is in every build. A call that may lead out of the crate in some build does not ask: one through a `use` of another crate's; a glob of another crate where no glob of the crate certainly brings the name in; a glob of a module that re-exports what it brings in, as the module around does, to a glob of it, with its private `use`s too; a first name that two `use`s, or a `use` that only some builds compile, may bring in; or a module that a path names and that may bring in another crate's function of that name, by a `use` or a glob, in some build.
- **A module that a build may leave out or move is not certain.** A path goes through a module only where it cannot be another crate's: by its first name, only to a module that one `mod` declares in every build, since another crate may have that name; by a later name, unless a `use` or a glob of the module around may bring the name in. What a module holds is there in every build only where one `mod` declares it and one file holds it: where a `cfg` chooses between two `mod`s or two files, what one of them holds may not be in the other.
- **A type is known by its module as well as its name.** A method is one of its own type's or trait's, found by the names of its module and its own, as a path, a `use`, a glob or a type alias names it where the `impl` is, and so is the type of a field, where its struct is: `metrics::UseCase::check` is no version of `invoices::UseCase::check`, wherever their `impl`s are. Where the check cannot follow the type of an `impl`, as one that a macro declares, its methods count as versions of those of every type of its last name.
- **What a `cfg_attr` may not apply to is compiled.** `#[cfg_attr(P, cfg(Q))]` leaves its item out of builds without `test` only where `P` holds in all of them, so a module under `#[cfg_attr(unix, cfg(test))]` is checked.
- **Only a comment names an exception:** a line comment as rustc reads one, not text in a string, a character or a block comment.
- **A file that two `mod`s bring in is read as each**, and a use case that fails as both is named once.
- **The refusal says so:** a call under a `cfg` or `cfg_attr` that a feature or the target decides, in a function declared inside the use case, through a name that a local binding takes, or that may lead to a version that does not ask, or out of the crate, as through a glob, a `use`, a re-export or a module that some builds leave out, does not count. Write the call plainly: call the function by its path from `crate`, where it is defined.

The other option, refusing those forms, is not taken.

## Consequences

- **Every use case of the template still passes.** A project's use case that asks only in one of these ways fails `cargo test`, and so CI, and asks plainly.
- **Where it cannot prove an ask, it refuses code that may be fine.** It reads a `cfg` in a body for every build without `test`, not for those that compile the use case: an ask under `cfg(feature = "x")` in a use case under the same `cfg` is refused. Versions whose conditions cover every build, such as `cfg(unix)` and `cfg(not(unix))`, pass when each asks, but a function under `cfg(unix)` alone, beside a glob of another crate, does not. A name that a pattern may bind is taken, though it may name a constant. A module that a `cfg` chooses between two `mod`s or two files holds nothing that counts as there in every build, so a call that a glob or another crate may answer in its place is refused, even where each of them has the function; and a call whose path starts with the name of a module that a build may leave out is refused, since another crate may have that name: `crate::lookup::readable(…)` names it plainly.
- **It still reads syntax, and not what runs.** An ask in a closure that is never called, in a future that is never awaited, in a branch such as `if cfg!(test) { … }`, or in the arguments of a macro that drops them, or runs them only in some builds, as `debug_assert!` does, counts where it is written. It does not read a macro's expansion: a name that a macro's statement declares in a body is not taken. A method is followed to its type's methods of that name, not to a trait's default method. Tests and review hold those.
