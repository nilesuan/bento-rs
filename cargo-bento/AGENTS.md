# cargo-bento

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too. This is the command `cargo bento`, whose `new` starts a project that takes Bento as packages ([ADR 0202](../docs/adr/0202-start-a-project-from-a-recipe-that-each-release-holds.md)). The [guide](../docs/guides/new-project.md) says how to use it.

| File | What it holds |
| --- | --- |
| `template/recipe.toml` | Which files of this repository a project gets, and what is different in them |
| The rest of `template/` | The project's other files, each at the path that it has there, but for a `.tmpl` at the end of its name |
| `src/release.rs`, `src/source.rs` | The release that a project takes: has Cargo fetch it, by tag, commit, path or version, and reads it where Cargo keeps it |
| `src/recipe.rs`, `src/template.rs`, `src/project.rs` | The recipe; blocks and placeholders; and what they make of a project's answers |
| `src/addresses.rs` | Turns the path of a file that a project lacks into its address on GitHub |
| `src/lock.rs` | The project's lockfile, which starts as Bento's |
| `src/new.rs` | The command itself |
| `src/pack.rs`, `examples/pack.rs` | Packs every package as crates.io would have it, into a folder that stands in for it: how CI tries what a release would publish |
| `tests/new.rs`, `tests/files.txt` | Projects made from this checkout, and the list of their files |

- **Nothing that a project gets is compiled into the command.** It reads all of it from the release that the project takes, which may be older or newer than itself. A text for projects goes in `template/`, never in the code.
- **The same release and answers make the same files**, byte for byte, but for `Cargo.lock`, which Cargo writes. Nothing in them may come from the clock, the machine or the network: `cargo bento update` is to make a project again, and to take what differs for what a release changed.

## The recipe

| Key | What it lists |
| --- | --- |
| `taken` | Files of this repository, and folders, which a project gets as they are, with its name in place of Bento's |
| `example` | Which of the project's files come with the example alone |
| `later` | Files that a project has once its tools ran. What names one means the project's own, never Bento's |
| `read` | The other files here that placeholders read |
| `[[leave-out]]` | A section of a Markdown file, by its heading, that says nothing to a project |
| `[[replace]]` | A `text` that a file holds once, and what a project has in its place, `with` |

`format` says how the recipe and the template are written. Raise it, and `FORMAT` in `src/recipe.rs`, with a change that an older command would refuse or read wrongly: a new key, placeholder or condition, or another meaning of one. That command then names the one to install. A new file or another entry is no such change. From the second format on, the command has to read the older ones as well, since the project that it updates was made from one.

## The template

- **A block** stands between two lines that hold a comment and nothing else, `# example:start` and `# example:end`, with `//` or `<!-- … -->` where the file asks for it. The project gets what is between them if it has the example. `no-example` is the other condition. The two lines never reach a project, and neither does a file that holds nothing but blocks which it does not get.
- **A placeholder** is `{{word}}` or `{{word argument}}`, with no space after the braces, so GitHub's `${{ … }}` is none. `Writer::value`, in `src/project.rs`, lists them: the project's `name`; `source`, the Bento that it takes; `package bento-kernel`, `crate axum` and `tables profile`, as the root `Cargo.toml` has them; `action actions/checkout` and `tool cargo-deny`, as the workflows pin them; `address <path>`, on GitHub. A line that holds one alone goes when there is nothing to put there.
- **What this repository says already is a placeholder**, never written again: a version, a pin, the lints. Dependabot raises it here, and a project gets what its release was tested with.
- **`.tmpl` ends the name of a file** that a tool here would take for this repository's own, such as an `AGENTS.md`, or could not read for its placeholders, such as a `Cargo.toml`. The command takes it off.
- **Name a file of Bento's by its path from the root**, in a link or a comment. Where the project lacks the file, the path becomes its address on GitHub.

## When a file changes

- **One that `taken` names reaches projects as you write it.** Is it true there too? A project has no `docs/`, no `framework/` and none of Bento's modules but the example. `bento` in lower case becomes the project's name, but in what is Bento's in every project, such as `bento-kernel` and `urn:bento:`: write Bento with a capital where you mean the framework. What is about this repository alone goes in a section that `[[leave-out]]` names.
- **One that is here and in `template/`**, each in its own words, changes in both: the root's `AGENTS.md`, whose rules keep their numbers and titles; `server/src/lib.rs`; `server/Cargo.toml`; and the end-to-end tests that call `testing`. A crate that modules may need goes in the template's `Cargo.toml` too, as `{{crate …}}`, and what a project's CI must check in `template/.github/workflows/ci.yml.tmpl`.
- **A new file for projects** goes in `taken` if the one here will do, and in `template/` if it will not. One that comes with the example goes in `example` too. One that `taken` names goes in `PROJECT_FILES` as well, in `xtask/src/affected.rs`, so that CI makes a project again when it changes.
- **A file that the command comes to read of a release** besides these goes in `Release::inputs`, in `src/release.rs`: the package holds those alone, so on crates.io any other is not there.
- **One that is moved or deleted** changes the recipe with it: a `taken` path that is not there, or a `[[replace]]` text that the file does not hold once, fails the tests, and would fail each `cargo bento new` of the release.

Then run `cargo test -p cargo-bento`. It makes projects from this checkout, and checks their list of files, each link and address, anchors included, the names, the rules and the versions. `UPDATE_SNAPSHOTS=1 cargo test -p cargo-bento` writes `tests/files.txt` again: read its diff, since a file there is one that every new project gets. No test here compiles a project. CI's job New project does, and so do you, by hand, when you change what a project is built from.

## Try a project by hand

In a folder outside this checkout, which would otherwise hold the project as a part of itself:

```sh
cargo run --manifest-path <checkout>/Cargo.toml -p cargo-bento -- new shop --path <checkout>
cd shop && cargo test --workspace
```

`--path` takes Bento as the checkout is, uncommitted changes and new files included, and builds against it, so a change to Bento shows in the project at its next build.

To try a release before its tag is there, have git find the tag in a mirror. It holds commits alone, so commit first, and it needs the whole history, so make it from a clone that is not shallow:

```sh
git clone --bare <checkout> /tmp/mirror.git && git -C /tmp/mirror.git tag v0.5.0 <commit>
git config --file /tmp/mirror.gitconfig url."file:///tmp/mirror.git".insteadOf https://github.com/nilesuan/bento-rs
export GIT_CONFIG_GLOBAL=/tmp/mirror.gitconfig CARGO_NET_GIT_FETCH_WITH_CLI=true CARGO_HOME=/tmp/mirror-home
cargo run --manifest-path <checkout>/Cargo.toml -p cargo-bento -- new shop --tag v0.5.0
```

Each `cargo` of the project needs those variables too. The `CARGO_HOME` of its own keeps the tag that you made up out of yours.
