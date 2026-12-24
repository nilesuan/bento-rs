# 0120. Count an ask only when its answer is heeded

- Status: accepted
- Date: 2026-12-24
- Amends [0067](0067-check-the-code-for-forbidden-patterns-with-ast-grep.md), [0080](0080-check-that-use-cases-authorize.md) and [0092](0092-count-only-the-asks-that-every-build-without-tests-makes.md)

## Context

[ADR 0080](0080-check-that-use-cases-authorize.md)'s check refuses a use case that takes the caller's `Actor` and never asks its `Authorizer`. It does not see what the use case does with the answer: `let _ = self.authorizer.authorize(…).await;` asks, passes clippy with `-D warnings`, and goes on for every caller (#264). The reviews of #275 found more that it missed, which [ADR 0092](0092-count-only-the-asks-that-every-build-without-tests-makes.md) left to #264. On `main` at `9d3e3d3`, on 2026-12-24, 23 changes to `PlaceOrder`, after each of which a use case answered, in some build, a caller whom no policy allows it, passed `cargo xtask architecture`. They were of four kinds:

1. **The answer is dropped**, by `let _ = …`, `let _answer = …`, `_ = …`, `drop(…)`, `….ok();` or `….unwrap_or_default();`, as a part of a tuple, or as the answer of the use case's own method that asks.
2. **The check does not see that the entry point takes an `Actor`**: it is `Option<&Actor>`, `impl AsRef<Actor>`, a type alias, `use kernel::Actor as Caller`, or a field of a struct; or the entry point is a `fn` that returns a future.
3. **The entry point is where the check does not read**: in an `impl` in a `const`'s block or a function's body, or written by a macro.
4. **What the check counted does not ask, or not in every build**: a method of the use case's own named `authorize`, an ask in `if cfg!(…)`, in `debug_assert!`, which a release build skips, or in a closure that nothing calls, and a call that a trait of the kernel that every type has answers first.

#264 weighed an ast-grep rule against clippy's `let_underscore_must_use`, which would refuse every dropped `Result`, and needs a `[lints]` table in each application crate. It asked, for the items of a block or a macro, that the check read them as their module's or refuse them. Reading them so would be wrong: a path in a block leads first to what the block declares, and a macro's expansion is not in the source.

## Decision

- **A tenth ast-grep rule, [`no-dropped-authorization`](../../ast-grep/rules/no-dropped-authorization.yml)**, refuses an answer of `authorize`, `authorize_each`, `authorize_or_hide` or `authorize_or_hide_unless_readable` that an application crate drops, outside tests, even one that it first gives to a function whose own answer it drops, with a message that says to use `?`. #264 proposed this option, and the maintainer had asked for each such choice to take the proposed one. #264 would have let `.ok()` pass with a comment. The rule refuses it: it drops the refusal as `let _` does, and an exception has a comment of its own, `// authorization: <reason>`.
- **`cargo xtask architecture` counts an ask only when its answer is heeded.** It sees the same forms, and those that ast-grep cannot: a part of a tuple or of a `join!`, what `?` gives an `async` block whose own answer is dropped, and the answer of a function that the check follows. A function that returns nothing has no refusal to give, so a call of one counts only where nothing comes after it. One that ends with the refusal, as `?` does, is heeded by a `?` in turn, whatever else it answers. One that does something else with it, as `Ok(….is_ok())`, may answer a refusal that is no error, such as the `false` which `self.may_read(id).await?;` drops, so a call of one counts only where the use case does something with all that it gives, but where that can hold no more than an error, as `Result<(), AppError>`.
- **An ask is one of the kernel's `Authorizer`'s.** Its receiver is typed so where it is declared, as `Arc<dyn Authorizer>`: a parameter, a `let`, what a method of the type's own returns, or a field that the types of the crate lead to from `self`, as `self.authorizer` and `self.ports.authorizer`; or it calls a function of the trait, `Authorizer::authorize(…)`. A method of the crate's own named `authorize` is followed as any other is.
- **An entry point takes the `Actor` where the type of a parameter, or of `self`, names it, holds it in a field, or gives it** by a method of its own or of a trait, as `trait Caller { fn actor(&self) -> &Actor; }` does, by any name that the crate, its `domain`, its `contracts` or the kernel has for it. It does its work later, as an `async fn` and one that returns a type named as a future or a stream do.
- **What may hold an entry point that the check does not read is refused**, unless a comment above it gives the reason, as an exception's does: such a method of an `impl` or a trait in a block, a module there that has a file of its own, and a call of a macro in a module, an `impl` or a trait, or as a statement of what a constant is made with. So is an application crate whose library file is not there, which the check passed over in silence.
- **Only what runs in every build without `test` counts.** An ask in a closure does not, nor one in what a `cfg!(…)` chooses, nor one whose answer only some builds heed, as in `….is_err() && cfg!(…)` or in a `match` whose arm for it is under a `cfg`, nor one in a macro's arguments, unless the macro has the name of one of std's or the futures crates' that runs them, such as `assert!` and `try_join!` (`RUNS`), and is none of the crate's own. Nor does a method call that a trait of the kernel, of the module's `domain` or `contracts`, or of a block may answer first, `self.authorizer.authorize(…)` too: with `impl<T> Quiet for T` in scope, whose trait has an `authorize`, Rust takes that one on an `Arc<dyn Authorizer>`.

## Consequences

- **No use case of the template changes.** A project's that asks in one of these ways fails `cargo test`, and so CI, and the refusal says how to ask plainly.
- **It refuses some code that is fine**, since it cannot tell: an ask in a closure that something runs, or whose answer a function keeps, as `answers.push(…)`; an authorizer of a generic type that only an `impl` bounds, not the struct that holds it, in a field of a type that another crate declares, or that only another trait's method gives; one of an enum's variant that a pattern names without its enum; a field alone of what a function gives that asks and tests the answer itself; and any macro that writes items, until a comment says that it writes no entry point.
- **It compares names across the whole crate, by their last name.** A type of the crate's own that is named `Actor`, or that shares a name with one that holds an `Actor`, is taken for one that does.
- **It still does not see**:
  - whether each caller reaches the ask: one in a branch, in a loop that may not run, or after a `return`, even a `return` that only some builds have;
  - what becomes of an answer that is not dropped at once: one with a name that nothing reads, that a `match` or an `if let` ignores, as `if let Err(refused) = self.may_read(id).await { … }` does a `false`, or that a function or a method turns into another, as `….or(Ok(()))?` does;
  - what is asked: about which resource, for which actor, and of which `Authorizer`, as one that the use case makes itself and that allows everything;
  - an entry point that is a closure, which a function returns or a `static` holds, or a hand-written `Future` whose name does not say so, and one that takes what only a function of another type turns into an `Actor`, as `impl From<Session> for Actor` does;
  - what a derive or an attribute writes, or a macro called in a function's body or as an expression, or anywhere in the module's `domain`, its `contracts` or the kernel, as a struct that holds an `Actor`; and a macro of another crate that has one of those names and drops its arguments;
  - a `cfg!(…)` behind a name, as `let strict = cfg!(…);` and a `const` give one;
  - the traits of a crate outside the workspace, and one of the workspace's that an `impl` names by what a `use … as` calls it.

  Reviews, and the tests of what each action refuses ([ADR 0080](0080-check-that-use-cases-authorize.md)'s option 3, #263), look for those.
- **A new method of `Authorizer` that refuses** goes in `ASKS`, in [`xtask/src/authorization.rs`](../../xtask/src/authorization.rs), and in the rule's two lists.
