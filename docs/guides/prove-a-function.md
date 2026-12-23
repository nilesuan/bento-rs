# Prove a function

A test tries some inputs. A proof covers every one. [Verus](https://github.com/verus-lang/verus) checks proofs of Rust code: a function states what it promises, as a contract beside its code, and Verus accepts it only if the promise holds for every input. An ordinary build drops the contract and the proof, so nothing of them runs ([ADR 0091](../adr/0091-prove-what-tests-cannot-cover-with-verus.md)).

The worked example is `glob`, in [`modules/access/domain/src/glob.rs`](../../modules/access/domain/src/glob.rs), which decides which policies apply to a request. This guide shows each step on a smaller one.

## What to prove

Prove pure code, in a `domain` crate or `kernel`, where one wrong answer lets someone in or loses data, and where the inputs are too many to test: code that decides who may do what, that matches or reads what a caller sent, or that computes a limit.

Leave the rest to [tests and fuzzing](../testing.md): code that calls I/O, code whose rule is no shorter than the code, such as the mapping of fields, and code that needs what Verus does not know, such as most methods of `str`.

## 1. Set the crate up

Once for each crate, in its `Cargo.toml`:

```toml
[dependencies]
vstd.workspace = true

[package.metadata.verus]
verify = true
```

`vstd` is Verus's library. `cargo xtask prove` fails when a crate has the first and not the second, since Verus would skip it and pass.

## 2. State the contract

Put the function in a file of its own, in a `verus!` block. `first` finds where a character first is in a text, as the `:` that ends the first part of a URN:

```rust
//! Where a character is in a text, proved (docs/guides/prove-a-function.md).

use vstd::prelude::*;

verus! {

/// Where the first `wanted` is, if there is one.
pub(crate) fn first(text: &[char], wanted: char) -> (found: Option<usize>)
    ensures
        match found {
            Some(at) => {
                &&& at < text.len()
                &&& text[at as int] == wanted
                &&& forall|earlier: int| 0 <= earlier < at ==> text[earlier] != wanted
            },
            None => forall|any: int| 0 <= any < text.len() ==> text[any] != wanted,
        },
{
    // Step 3.
}

} // verus!
```

- **Promise all that matters.** Without its `None` line, this contract would accept a function that never finds anything.
- **Say what, not how.** A contract is read by a person, who checks it against the rule it stands for. `glob`'s is `pattern_matches`, which says in 15 lines what `*` and `?` mean, and nothing of how `glob` goes back to the last `*`.
- **Ask for nothing of ordinary callers.** Verus checks a `requires` only in the callers that it proves. A function that other code calls has none: it returns an `Option`, or an error.
- **Say in the pull request, in plain words, what each new contract promises.** That is what the maintainer reviews. The proof needs no review: Verus checks it.

## 3. Write the code and its proof

A loop is where Verus needs help. It forgets what happened in the turns before, except what the loop's `invariant` says:

```rust
{
    let mut at = 0;
    while let Some(here) = text.get(at)
        invariant
            at <= text.len(),
            forall|earlier: int| 0 <= earlier < at ==> text[earlier] != wanted,
        ensures
            at == text.len(),
        decreases text.len() - at,
    {
        if *here == wanted {
            return Some(at);
        }
        at += 1;
    }
    None
}
```

`invariant` holds before each turn and after it. `ensures` holds once the loop has ended. `decreases` is what gets smaller each turn, so that the loop ends.

Then run both, after each change:

```sh
cargo xtask prove -p orders-domain && cargo test -p orders-domain
```

The first run takes about a minute: it fetches Verus, installs the version of Rust that Verus needs, and builds its library. Each later one takes a few seconds. Never run the first command alone: Verus accepts some code that ordinary Rust cannot build.

What Verus says, and what to do:

| Message | What to do |
| --- | --- |
| `postcondition not satisfied` | It cannot see why the contract holds where the function returns. Put an `assert(…)` of what is missing there, and move it up, line by line, until it holds: the gap is just below it. After a loop, add what you need to its `invariant` or its `ensures`. If the code is wrong, this is where the bug shows |
| `invariant not satisfied` | The message says whether it fails before the loop or at the end of a turn. Often another line is missing from the `invariant`, such as a bound |
| ``loop must have a `decreases` clause`` | Say what gets smaller. Never use the attribute that the message suggests: the loop could then run for ever, and `cargo xtask prove` refuses it |
| `possible arithmetic underflow/overflow` | Give the values bounds in the `invariant`, or use `checked_add` and the like |
| `precondition not met: index in bounds` | Use `get`, as elsewhere here: clippy refuses `[]` outside a proof |
| `is not supported` | Verus does not know that function of the standard library. Write it as a loop, or leave the function to tests |
| `could not automatically infer triggers` | Put `#[trigger]` on the part of the `forall` or `exists` that names the case, such as `text[i]`. In a recursive `spec fn`, choose a part that is not the recursive call |

And what it does not say:

- **`==` on an enum of yours proves nothing** until the enum derives `Structural`, beside `PartialEq` and `Eq`.
- **A closure needs a contract of its own**, `|a: char| -> (same: bool) ensures same == (a == wanted), { … }`, and a loop that calls it needs what it promises in its `invariant`. `glob` has both.
- **Two sequences are equal when you say why:** `assert(a =~= b)` compares them item by item.
- **Never import `vstd::std_specs`:** only Verus has it. Write the whole path, inside a `spec fn` or a clause, as `same_char` does.
- **Never link to a `spec fn` or a `proof fn` in a doc comment**, as in ``[`same_char`]``: the ordinary build has dropped it, so the link breaks CI's Doc warnings. Write its name in backquotes alone.
- **A long proof is split into lemmas**, `proof fn`, each with a contract of its own. Prove the pieces first, and call them in a `proof { … }` block where the code needs them.

## 4. Test the contract

A proof is worth what its contract is worth, and Verus cannot tell you that it is the wrong one.

- Break the code on purpose, one place at a time: change a bound, skip a branch, return early. Verus must refuse each. What it accepts, the contract does not cover.
- Keep the examples as tests. They are what a reader checks the contract against.
- For code that fuzzing or a property test already compares with a simple reference, keep that too: it runs what ships, and checks what Verus takes as given, such as what it says of the standard library.

## 5. Change code that has a contract

Change the code and its proof together, until `cargo xtask prove` passes. The contract is the maintainer's: an agent that cannot make a proof pass stops, and says what fails. It never makes the contract promise less, moves code out of `verus!`, or adds a `requires`. A change to a contract that is on `main` needs the maintainer's agreement, in the pull request.

`cargo xtask prove` refuses `assume`, `admit` and `external_body`, and every attribute that would let them, or the function, pass unproved. It does not notice a contract that promises less: look for that in the diff, in the `requires`, `ensures`, `returns` and `spec fn` lines.

## Move to a new Verus release

Verus publishes a release each week. Each works with one version of `vstd` and one of Rust, so the root `Cargo.toml` names them together. Move when a proof needs what a new release fixes, or when its Rust gets too old to build the workspace.

1. Pick a [release](https://github.com/verus-lang/verus/releases) whose name starts with `release/`, and download it for each platform, in a folder of its own:

   ```sh
   version=0.2026.12.20.7c69201
   for platform in arm64-linux arm64-macos x86-linux x86-macos; do
     curl --fail --silent --show-error --location --remote-name \
       "https://github.com/verus-lang/verus/releases/download/release%2F$version/verus-$version-$platform.zip"
   done
   sha256sum ./*.zip
   unzip -p "verus-$version-x86-linux.zip" '*/version.json'
   ```

2. In the root `Cargo.toml`, set `verus` to the version, `rust` to the version that `toolchain` starts with in `version.json`, and each platform's SHA-256, in lowercase, as `sha256sum` prints it (`shasum -a 256` on an older macOS).
3. Run `cargo xtask prove`. It stops at `vstd`, which is still the old one, and leaves the release in `target/verus/`. `target/verus/<version>/cargo-verus verus toolchain list` starts with the version of `vstd` to set. Then run `cargo update -p vstd`.
4. Run `cargo xtask prove` again, and mend the proofs that the new release no longer accepts. The contracts stay as they are.
