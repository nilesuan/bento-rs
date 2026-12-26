# 0114. Give each checkout its own build folder, and copy compiled dependencies between them

- Status: accepted
- Date: 2026-12-23
- Amended by [0161](0161-count-only-the-versions-left-out-that-cargo-fetch-brings-back.md): the command counts only the versions that it left out and that `cargo fetch` brings back, those that `Cargo.lock` names from a registry or from git, so that the line goes once its advice is followed

## Context

[#246](https://github.com/nilesuan/bento-rs/issues/246) asks that a second checkout, such as a git worktree or a second project made from the template, reuse the dependencies that the first compiled, and that a checkout take less disk. With Cargo 1.100.1 on Linux and 4 cores, a new worktree's first `cargo build --workspace` took 173 seconds, and 440 of the 483 crates that it compiled were dependencies. With every test built, a checkout took 19.8 GB. Each time here is of one run, on a machine whose speed varied by about 15% through the day.

The issue proposed one `build-dir` for every checkout, in Cargo's home. Cargo does not tell checkouts apart there: it names the workspace's own crates by their place in the workspace, and compiles one again only when a file of it is newer than its build. In a trial on two worktrees, `cargo test` in the second passed a test that had to fail, since it ran what the first had compiled. [#325](https://github.com/nilesuan/bento-rs/issues/325) has the same cause.

The other ways to share were:

- **One folder where each checkout's own crates have other names**, by a `build.rustc-workspace-wrapper` at a path of its own. `cargo test` then ran the right code. But `cargo clippy` puts its own driver in place of that wrapper, the same in every checkout, and passed an `unwrap()` that it refuses in a folder of its own. Two checkouts' builds would also wait for each other, and `cargo clean` in one would empty both.
- **A compile cache**, sccache 0.17.0. It is safe, but the second checkout's first build took 141 seconds with it and 148 without: it served 326 crates, missed 144, and cannot cache what is linked, such as build scripts and procedural macros. Each developer would have to install it, too.
- **Links to the first checkout's files.** Cargo writes a build's fingerprint in place, so a build in one checkout would change what the other takes for its own.
- **Cargo's own store of compiled crates**, `-Zshared-object-storage`, which only nightly has ([rust-lang/cargo#17453](https://github.com/rust-lang/cargo/issues/17453)).

A first build of every test, at the commit that this change began from, by the debug info that the dependencies carry:

| Debug info of the dependencies | Time | Disk |
| --- | --- | --- |
| Full, as before | 247 s | 19.8 GB |
| Line tables | 219 s | 12.5 GB |
| Line tables, in files of their own (`split-debuginfo = "unpacked"`) | 225 s | 9.1 GB |
| None | 208 s | 9.9 GB |

## Decision

- **Each checkout builds in a folder of its own**, `target/`, as Cargo does by default. The repository sets none for checkouts to share, and [CONTRIBUTING.md](../../CONTRIBUTING.md#work-in-more-than-one-checkout) says never to set one.
- **`cargo xtask copy-dependencies <checkout>`** ([`xtask/src/dependencies.rs`](../../xtask/src/dependencies.rs)) copies the dependencies that the current checkout has compiled into the other's folder. Cargo knows each by its version and where it comes from, such as crates.io, and both find its files in Cargo's home. Where the other would have compiled it with another version, feature, compiler or setting, its name or fingerprint differs, and Cargo compiles it.
  - It leaves out what was compiled from a file of the checkout, as rustc and the build scripts say what they read. Cargo knows a package in a folder of the workspace by its path from the root, the same in both, and would take the one's build for the other's. That is so for the workspace's own crates, and for a folder that stands in for a dependency, by a `[patch]` or a `paths` override. A dependency can also look for a file of the workspace that uses it. `Cargo.lock` does not tell: it never names an override, nor a patch that is gone since the build. A dependency that was compiled from such a file once is left out whole, until a `cargo clean` in the first.
  - It leaves out a build whose source is gone, and that one alone. Cargo deletes the source of a version that nothing has used for a month, and keeps what it compiled of it beside the version in use. After a month without a build, nearly every source is gone: in a trial, 33 of 417 packages were copied. So the command says how many it left out, and that `cargo fetch` brings their sources back.
  - A file is the checkout's when its path goes through the repository, its build folder or Git's, also where a link or a `..` leads out again, since that link may lead elsewhere in the other. So is every file of a package that Cargo knows by its path from the workspace's root, wherever that leads. Any other file above the workspace counts as shared, also one of another checkout that holds this one.
  - It leaves out a dependency whose build script wrote where the checkout is, as Swagger UI's does. The other would look for its files in the first.
  - Rustc and the build scripts note where they wrote and read. In the copy, those notes name its own folder in place of the first's. So a checkout that was filled this way fills the next as well as the first would, also once the first is gone. From one that has moved since it was built, where they lead nowhere, nothing is copied before a `cargo clean`.
  - It copies only where nothing is compiled yet, and asks for a `cargo clean` otherwise. Two builds of one crate can differ by the checkout's path, as when the crate includes a file that its build script wrote. In a trial, Cargo took what had been compiled with the one as built with the other, and rustc stopped with E0460.
  - Cargo compiles again what depends on something left out, since what it was compiled with is missing, or newer. So it does with a dependency whose build script has it watch a file that the script wrote, since that file has another path there. No dependency here has such a script.
  - It takes the locks that Cargo's builds take, so it stops while either checkout builds. It stops when both build in one folder.
- **Dependencies carry line tables alone in the dev profile**, which tests use too: the file and line of each call, which is what a stack trace shows. The workspace's own crates keep full debug info. The dependencies that only build scripts and procedural macros use had none, and now carry line tables too. Files of their own would save 3.4 GB more on Linux, but a copied dependency would look for its own in the checkout that compiled it, by their full path.

## Consequences

- With the copy, a second checkout's first build takes 50 seconds, and compiles only the workspace's 43 crates. The copy itself took from 2 to 82 seconds, by how much of it had to be read from the disk. It takes 2.5 GB, or 3.6 once the first has compiled its tests and run clippy too, but almost nothing where the file system clones files, as APFS, Btrfs and XFS do: on XFS, a copy of 3.1 GB took 5 MB.
- Nothing is copied by itself. Each new checkout takes one command, in a checkout that is built, before anything compiles in the new one. What the first compiles later, the other compiles too, or takes with a `cargo clean` and another copy.
- It copies all that the checkout has compiled of its dependencies in the dev profile, for this machine, also what the other has no use for, such as a version that `Cargo.lock` no longer names, while Cargo keeps its source. A `cargo clean` in the first, now and then, keeps that small. What was compiled for a `--target`, or in another profile, is not copied.
- A dependency that reads a file of the workspace and does not tell Cargo is copied with what it read. It is wrong in one checkout too, once that file changes.
- What a build script puts outside the folder that Cargo gives it, such as a library beside the binary, and does not tell Cargo of, is not copied, and Cargo does not run the script again. No dependency here does so. `cargo clean -p <crate>` in the other checkout cures it.
- A crate that uses its build script's folder when it runs, by `env!("OUT_DIR")`, still goes to the one in the checkout that compiled the crate. It finds the same files there until that checkout is gone, and a procedural macro that writes there as it expands writes into that checkout's build folder. `cargo clean -p <crate>` in the other cures both. No dependency here does either: every test passes in a copy while the first's build folder is away, and nothing creates that folder again.
- A debugger shows no variable inside a dependency. To see them, add `--config 'profile.dev.package."*".debug="full"'` to the build, which compiles the dependencies again.
- The command reads the layout of Cargo 1.100's build folder and takes the lock that Cargo has there while it builds. Any release of Cargo may change either. The tests build real checkouts with the Cargo that runs them, so CI, which takes each new stable release, fails when that happens. Adapt the paths then, or drop the command. On 2026-12-23 the tests also passed with the betas of 1.101 and 1.102 and the nightly of 1.103.
- It is dropped once stable Cargo shares compiled dependencies between checkouts by itself.
- On macOS, Cargo leaves a build folder that it creates out of Time Machine and iCloud Drive. One that the command creates has only `CACHEDIR.TAG`, the mark that other backup programs read.
