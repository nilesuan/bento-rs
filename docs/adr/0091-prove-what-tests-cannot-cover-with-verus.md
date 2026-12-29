# 0091. Prove what tests cannot cover, with Verus

- Status: accepted
- Date: 2026-12-22
- Amended by [0107](0107-refuse-stds-own-io-in-inner-layers.md): the rule that it adds, which refuses std's own I/O in inner layers, reads a `verus!` block too, so one of ast-grep's rules does read `glob`

## Context

Some code here decides, alone, whether a caller gets in. Access's wildcard matcher, `glob`, says which policies apply to a request: a pattern that matches what it should not opens a resource, or ignores a `Deny`. Its tests try examples, the 256 cases that proptest makes for each property (#160), and what fuzzing reaches in five minutes ([ADR 0062](0062-fuzz-the-parsers-of-untrusted-text.md)). All of them can pass, and leave out the one input that goes wrong.

A proof leaves none out. [Verus](https://github.com/verus-lang/verus), under the MIT licence, checks one for Rust. A function states its contract in a `verus!` block, as `requires`, `ensures` and `returns`, and Verus, with the Z3 solver, accepts it only if it meets them for every input. An ordinary build drops the contract and the proof. Agents write most changes here, and a checker that answers in seconds is what lets an agent write a proof: it tries, reads what failed, and tries again. A person reads the contract, and has no need to read the proof.

On 2026-12-22, `glob` was proved with Verus 0.2026.12.20.7c69201:

- the contract takes 25 lines, and the proof about 190, beside 44 of code;
- Verus refused each of 12 deliberate bugs. The crate's tests noticed each of them too, so what the proof adds here is the inputs that no test tries;
- the contract agreed with Python's wildcards on each of 2,983,890 pairs of a pattern and a text;
- rustc 1.97.0 makes the same code (MIR, in release) of `glob` before and after;
- a check takes about 3 seconds after an edit, and about a minute the first time, on 4 cores.

A pass is not always a proof, which matters when an agent writes it. With `--no-cheating`, Verus refuses `assume`, `admit` and a specification taken on trust. The same day, with that flag, it accepted a function that breaks its contract:

- marked `#[verifier::external]`, which Verus skips;
- with `assume(false)` in it, marked `#[verus::trusted]`;
- which never returns, marked `#[verifier::exec_allows_no_decreases_clause]`. Verus's message about a loop with no `decreases` suggests that attribute.

What else could do it:

- **Kani** checks real Rust too, for every input up to a size that the check sets. `glob` takes patterns and texts of any length.
- **hax** turns Rust into F*, so that the proof is in another language, and hax 0.5.1 could not prove a loop that returns early, as `glob`'s does.
- **An AI tool that writes Verus proofs**, such as KVerus or AutoVerus. KVerus proved `glob`, but it never ran the ordinary build, which failed on its result. An agent that runs Verus itself needs none of them.
- **Tests and fuzzing alone** remain the choice for all other code.

## Decision

- **Pure code that tests cannot cover states a contract, and Verus proves it**: code that decides who may do what, that matches or reads what a caller sent, or that computes a limit. The [guide](../guides/prove-a-function.md) says when and how. `glob`, in [`glob.rs`](../../modules/access/domain/src/glob.rs), is the first.
- **`cargo xtask prove` checks it, here and in CI.** The root `Cargo.toml` names the Verus release, the version of Rust that it runs on, and the SHA-256 of its archive for each platform. The command fetches that archive into the target folder the first time, and refuses any other. It proves each crate that depends on `vstd`, Verus's library, with `--no-cheating`.
- **The command, and the architecture check, refuse what a pass would hide**: a crate that has contracts and does not ask Verus to read it; and every attribute of Verus's but those on a short list, `ATTRIBUTES` in [`prove.rs`](../../xtask/src/prove.rs), which leave as much to prove. A new one joins the list in the pull request that needs it.
- **Only `kernel` and the modules' domains have contracts.** The checks that read code, such as the one that each use case asks its authorizer ([ADR 0080](0080-check-that-use-cases-authorize.md)), do not see inside `verus!`, so the architecture check refuses `vstd` in any other crate.
- **A new job of [`commit.yml`](../../.github/workflows/commit.yml), Proofs, runs the command** on the packages that a change can affect. Moving to another Verus release changes the root `Cargo.toml`, which affects them all.
- **The contract is the maintainer's, and the proof is anyone's.** An agent writes the contracts of new code, and says in the pull request, in plain words, what each one promises. It changes a contract that is on `main` only with the maintainer's agreement: the easy way to make a proof pass is to promise less, and no check here notices.
- **Proofs becomes a required check of the `main` ruleset** once it has passed on `main`. From then on, a release also needs it ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)).

## Consequences

- **What is proved holds for every input**, as long as the contract says what we want, and Verus, Z3, and what `vstd` says of the standard library are right. Nothing here checks those, so the tests stay: they run what ships.
- **Reviews look at the contract**: one that promises less, code that left its `verus!` block, and a `requires` on a function that ordinary code calls, which Verus checks only in the callers that it proves.
- **Code with a contract is longer, and harder to change.** A change to it changes its proof too, and a proof can fail for want of a hint where the code is right. That is why only code that decides something on its own has one.
- **Two checks no longer see `glob`.** cargo-mutants makes no mutant of what is inside `verus!`, where it made 22 of `glob` before, and rustfmt leaves it as it is. ast-grep's rules do not read it either. clippy does, `unwrap()` and `[]` included.
- **Seven crates join the build**: `vstd`, `verus_builtin`, and what their macros need. A first build takes about 16 seconds longer, on 4 cores. They are in `Cargo.lock`, so the Dependencies job checks their advisories and licences.
- **Verus is moved by hand.** It publishes a release each week, and a new one can refuse a proof that the last accepted. The release and `vstd` move together, and Dependabot, which reads the actions and the images here, proposes neither. The [guide](../guides/prove-a-function.md#move-to-a-new-verus-release) has the steps.
- **The command runs on Linux and macOS, on x86-64 and arm64.** It was run on Linux x86-64 alone: the other archives' hashes come from their downloads.
- **A project made from the template gets `glob`'s proof and the job**, and adds Proofs to its required checks.
