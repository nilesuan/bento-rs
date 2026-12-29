# 0202. Start a project from a recipe that each release holds

- Status: accepted
- Date: 2026-12-29
- Amends [0117](0117-ship-bento-as-packages.md): while nothing of Bento is on crates.io, a project takes it from this repository, by a release's tag, and whoever starts one takes the command from there too; and `cargo bento new` has no `--no-files`
- Amends [0143](0143-start-a-project-from-a-clone.md): a project starts with `cargo bento new`, and with a clone only where it is to own Bento's code and change it

## Context

[ADR 0117](0117-ship-bento-as-packages.md) has `cargo bento new` write a project that takes Bento as packages. The packages are ready for one: a project's modules plug into a program ([ADR 0134](0134-plug-modules-in-through-one-trait.md)), its `xtask` calls the checks ([ADR 0200](0200-give-a-project-the-checks-as-a-package.md)), and its tests call the helpers ([ADR 0201](0201-share-the-tests-helpers-as-a-package.md)). Two questions were left.

One is where a project takes Bento from. Nothing of it is on crates.io, which waits for `cargo bento update`, and then for the maintainer ([ADR 0121](0121-let-no-package-upgrade-lose-anything-in-silence.md)).

The other is where the files come from that a project starts with. Most of them are here, and change here with the code that they go with: the `Dockerfile` and the services to develop with, the settings, the lints, the rules, the example with its wiring and its tests. The ways to give them to a project:

1. **Templates compiled into the command**, as those of `cargo xtask new-module` are. The command would know the projects of its own release alone. `cargo bento update` has to know two: what the project's release gave it, and what a newer one would, since the difference is what an update brings.
2. **A template repository, or [cargo-generate](https://github.com/cargo-generate/cargo-generate) with one.** It would hold a second copy of files that live here, for someone to change in both places at each release.
3. **A copy of this repository**, as [ADR 0143](0143-start-a-project-from-a-clone.md) has it. There is nothing to build. But the project owns all of Bento's code from its first day, and no fix reaches it by itself, which is what ADR 0117 is to end.
4. **A recipe, here**, of the files that a project gets, and of what is different in them.

## Decision

- **A project takes Bento from this repository, by the tag of a release**, until Bento is on crates.io: `framework = { package = "bento-framework", git = "https://github.com/nilesuan/bento-rs", tag = "v0.5.0" }`, and so each package that it names. The command comes the same way, `cargo install --locked --git … --tag v0.5.0 cargo-bento`, and takes the release that it is from. `--tag` names another release, `--rev` a commit, and `--path` a checkout on the same machine, to try a change to Bento itself. 0.5.0 is the first release that a project can take.
- **The files come from that same release, and not from the command.** The command has Cargo fetch the release, as the project will, and reads it where Cargo keeps it: `cargo-bento/template/recipe.toml`, and what that names. The same release and the same answers make the same files, whichever command makes them. So a later command can make a project again as it was, and as a newer release would make it. That is how `cargo bento update` is to see what a release changes, where ADR 0117 had it read the old one from crates.io.
- **A project has this repository's layout, less what is Bento's.** `server/`, `modules/`, `xtask/`, `.github/` and the files of the root are where they are here, with the same commands, so Bento's rules, checks, generators and guides hold there as they are. It has no `framework/`, `shared/` or `testing/`, none of Bento's own modules, and no `docs/`.
- **The recipe names the files that a project gets as they are here**, with its name in place of Bento's, as `cargo xtask rename` puts it. The others are written by hand beside the recipe, such as the root `Cargo.toml`, the README and CI's workflow. There, a block between two marker lines reaches only the projects that it is for, such as those with the example, and a placeholder stands for what this repository says already, such as the version of a crate or the commit of an action. In all of them, the path of a file that a project lacks becomes its address on GitHub, as the release has it.
- **`format`, in the recipe, says how it is written.** Any change that an older command would read wrongly raises it. A command refuses a format that it does not know, and says which command to install.
- **The lockfile starts as Bento's**, less what the project does not need, so each crate that both use has the version that Bento was tested with.
- **The project notes how it was made**, in `[workspace.metadata.bento]` of its root `Cargo.toml`: the `release`; the `rev` or the `path`, where Bento comes from one; and the `answers`, its name and whether it has the example. It takes no more to make it again.
- **`new` asks for nothing else.** `--no-files`, which ADR 0117 planned, would say what the project's `app.toml` says: uploads are off in a new project, and so is GraphQL, until a line there turns them on ([ADR 0170](0170-turn-apis-and-modules-on-with-switches.md)). Its `.env.example` turns both on, as Bento's does, to develop with.
- **CI makes a project both ways**, in New project, a job of `pull-request.yml`: without the example from git, at the commit that it checks, and with it from the packages, as crates.io would give them. For that, the package `cargo-bento` holds the files that the recipe names, in `repository/`, with each `Cargo.toml` as `Cargo.toml.packed`, since `cargo package` leaves out a folder that has a manifest, and `repository.txt`, the list of all that the repository has. A folder of packages stands in for crates.io, and `--crates-io <version>`, which the help leaves out, takes Bento from there. The job is a required check once the `main` ruleset names it.

The first two ways are rejected for the reasons above. The third stays, for whoever wants to own Bento's code and change it, for as long as `cargo xtask rename` does, which step 5 of ADR 0117 is to remove: it is second in the [guide](../guides/new-project.md#or-copy-the-whole-repository).

## Consequences

- **Until Bento is on crates.io, a project lacks what crates from there have**, and its README says so:
  - Nothing warns it of a flaw in Bento. The advisories that cargo-deny and Dependabot read, RustSec's and GitHub's, name crates of crates.io, so its people watch Bento's releases and advisories.
  - `cargo update` never moves a tag. Even a patch takes an edit of `Cargo.toml`, or `cargo bento update` once that is there.
  - Its `deny.toml` allows one git repository, Bento's. The one here still allows none ([ADR 0056](0056-check-every-crates-advisories-and-licences.md)).
  - The first build on a machine fetches the whole repository, about 30 MB on its disk.
- **A file that `taken` names is part of what a project gets.** A change to it reaches each new project with the next release, and the others with `cargo bento update`, so what it says has to hold in a project too. [cargo-bento/AGENTS.md](../../cargo-bento/AGENTS.md) says how.
- **Some files are written twice**, once for this repository and once for projects, such as `AGENTS.md`. The tests of `cargo-bento` compare the rules' numbers and titles, and the program. Review compares the rest.
- What a release gives a project is fixed once its tag is there, its mistakes included.
- On 2026-12-29, what New project does was done by hand, on one machine. The project made of the packages passed the format, clippy with `-D warnings`, its 89 tests with Postgres, the checks of the proofs and the migrations, and `cargo deny`. With a module written in it, the tests of the two passed, and the server answered over REST and GraphQL. The project without the example, taken by git from a mirror of this repository, passed its 8 tests. They have 76 and 35 files.
