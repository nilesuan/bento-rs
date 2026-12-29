# 0204. Update a project by a three-way merge, and copy a package into the project that takes it over

- Status: accepted
- Date: 2026-12-29
- Amends [0117](0117-ship-bento-as-packages.md): `cargo bento update` applies a release's rules before it merges, writes the API's snapshots last, and stops at the newest release that one deploy can reach; and `cargo bento take` copies a package into a project, which ADR 0117 left to whoever needs it

## Context

A project takes Bento as packages, and starts with files that go on changing here, such as its `Dockerfile` and its workflow ([ADR 0202](0202-start-a-project-from-a-recipe-that-each-release-holds.md)). It may also own a copy of one of the packages. So a new release has three things for a project: newer packages, what changed in the files that it started with, and what changed in the packages that it copied. [ADR 0121](0121-let-no-package-upgrade-lose-anything-in-silence.md) says what must hold when it takes them. The guide and the project's checks hold the part that a check can see ([ADR 0203](0203-show-a-project-what-an-upgrade-asks.md)). The rest is this command's.

What makes it hard is that the project has changed since. It has added crates to its `Cargo.toml`, steps to its workflow and lines to its `AGENTS.md`, and it may have deleted the example. And something else may have moved Bento already, such as Dependabot, with the project's files left behind.

## Decision

### `cargo bento update`

**It makes the project twice again, and merges the difference.** The project's record says which release its files are from, and what `new` was asked. From that it makes those files as the older release did, and as the newer one does. `git merge-file` then merges the two and the project's own, file by file. A file that the project deleted stays deleted, and one that Bento has no more goes only if the project never changed it. So the project stores nothing but the record.

- **It starts from the record, and never from `Cargo.toml` or `Cargo.lock`.** That is how it finishes an upgrade that something else began. The record changes with the merge, in the same commit.
- **It goes as far as one deploy safely can.** The release that is deployed is the one that `Cargo.lock` has where the branch left `main`. From there, the guide of the newest release says how far one deploy goes. Where a newer one waits, the command says so, and prints the line for `deny.toml` that lets `cargo deny` pass until then. `--tag` and `--rev` name another release or a commit, but not one that is too far, or older, or that was made without the commit that the project is on: no option gets around that. In a clone without the commits from before the branch, it cannot tell what is deployed, so it says how to fetch them, and stops.
- **It raises first, then merges.** Every line that names the release would conflict with whatever the project has next to it. So it puts the newer release into the project's files and into the older release's, before it compares them: the packages' lines in each `Cargo.toml`, the record, the sentences that name the release, and the addresses of Bento's files. It reads each manifest as TOML for that, and changes nothing else in it. Where it cannot, since the project wrote a table in a way that no edit of the text fits, it names the file, and stops before it changes any.
- **A release's rules run before the merge, on the project and on the older release's files.** They are [ast-grep](https://ast-grep.github.io) rules with a `fix`, in `cargo-bento/codemods/<release>/`, and make an edit that the release asks for. Run after the merge, they could not read a file with git's marks in it. ast-grep stays a program of its own, which a project needs only once it passes a release that has a rule. Without it, the command prints what to run.
- **The lockfile and the API's snapshots are not merged as text.** In the lockfile, each crate that came from Bento's moves to the version that the newer release has, where that is a compatible one. What the project chose itself stays, and Cargo settles the rest. The snapshots are written by the project's own tests, last, since the project has to compile for that.
- **It prints the guide's sections for the releases that it passes, whatever failed on the way**, then what is left to do, with a command for each step. It exits with 1 while a conflict is left, or a step that failed.
- **It wants nothing uncommitted, and commits nothing.** So git shows what it did, and takes it back. It writes no file before each one is merged.

### `cargo bento take <package>`

**It copies one of Bento's packages into the project, in the folder that it has here**, as the release that the project is on has it. The root `Cargo.toml` names the copy twice: as a member of the workspace, so that its tests run with the project's, and under `[patch]`, so that the rest of Bento uses it.

- **The copy's `Cargo.toml` says everything itself.** Here, a package takes its version, its edition and its dependencies from the workspace. In a project, the same words would mean the project's own. So the command writes each one out, on the line where it stood, and leaves every other line as it was, comments included. Only the lints stay the workspace's, which are the project's.
- **The copy's files follow from the release alone**, not from the project. So an update makes them again for both releases, and merges the copy as it merges every other file.
- **The rest is the package, byte for byte**, but for a link in its documents to a file that it does not hold, which becomes an address on GitHub. Bento's licence goes with it, as it asks to.
- **It undoes what it did if a step fails**, and refuses a project with something uncommitted, one whose lockfile has another Bento than its record names, and one that takes Bento from a checkout, which is the place to change.

### Alternatives

- **Keep the older release's files in the project**, as [Copier](https://copier.readthedocs.io/en/latest/updating/) keeps its answers and [cruft](https://cruft.github.io/cruft/) the commit of its template. Both fetch the older template again too. A copy of the files, or a branch that nobody may touch, would be one more thing to get lost.
- **Have each release bring patches.** One for each release that a project may be on, and for each answer. A merge needs neither, and shows a conflict where a patch only fails.
- **Merge without raising first.** It conflicts wherever the project added a crate beside one of Bento's, which is where a project adds crates.
- **Put the newer version in place of the older one wherever it stands.** `0.5.0` may be the version of something else.
- **Compile the rules into the command**, with a parser for Rust. The command would take minutes more to install, for an edit that most releases do not ask for.
- **Ask which release is deployed**, or read the tip of `main`. An agent could not answer the first. The second is wrong while another upgrade waits there to be deployed, and wrong in the direction that breaks a server.
- **Pull the changes of `take` into the project's root manifest**, and let the copy inherit them. Then an update would have to change the project's own dependencies to change the copy's.
- **`git subtree` or a submodule for a package.** Both bring all of this repository, and its history, for one folder of it.

## What was tried

[ADR 0121](0121-let-no-package-upgrade-lose-anything-in-silence.md) asks for a trial before anything is published. It was made on 2026-12-29, by hand, on one machine, with releases made up for it from this change, each packed as crates.io would have it: 0.5.0; 0.5.1, a patch that asks for nothing; 0.6.0, which calls a method by another name, has a rule for that, and a migration; 0.7.0, which one deploy reaches from 0.6.0 on alone; and 0.7.1, the fix of a made-up vulnerability, with an advisory in a copy of RustSec's database.

The project was made on 0.5.0, with a module of its own and edits in the files that it started with. It took `bento-notifications-domain` over, and changed how often an email is tried again. `cargo bento update` took it to 0.5.1, to 0.6.0 and to 0.7.1. It kept its change, got each fix in that package, and passed at each stop the format, clippy, its 136 tests with Postgres, the checks of the migrations and the architecture, and `cargo deny`. Two conflicts at 0.6.0 were where both had changed the same lines of the package, and one at 0.5.1 where the project's lines were next to a pin in the `Dockerfile`. The program on 0.6.0 migrated, and served, the database that the one on 0.5.1 had filled. The way to 0.6.0 was also taken by git, from a mirror of this repository.

| What must hold | What was done | What came of it |
|---|---|---|
| No package that was taken over is replaced, or left behind | `cargo update` to 0.5.1; then the same, with the version in the copy raised by hand | `cargo check --locked` passed, and the project's checks failed both times, and said to run `cargo bento update` |
| No upgrade asks in silence | Every package raised to 0.6.0 by hand | The checks failed, with what 0.6.0 asks for |
| `bento-checks` is of Bento's minor release | That package alone raised to 0.6.0 | The checks failed |
| A patch that asks for nothing takes `cargo update` alone | In the project from before it took a package over, `cargo update` to 0.5.1 | It changed `Cargo.lock` alone, and every check passed |
| The command finishes what something else began | `bento-framework` alone raised to 0.6.0, as Dependabot does for a security fix, which gave 13 compile errors | The command finished it, and printed the sections of 0.5.1 and 0.6.0. The checks passed then. It left the same files after `cargo update` had begun the patch as without |
| No further than one deploy can, and never back | On 0.5.1, with 0.7.1 out: the command, the command asked for 0.7.1, and 0.7.1 by hand. On 0.6.0: 0.5.1, both ways | The command went to 0.6.0, and said that 0.7.1 waits. It refused both others, and so did `cargo xtask migrations` what was done by hand |
| A project that is behind reaches a security fix with its checks green | The advisory names each release before 0.7.1 | `cargo deny` failed on 0.5.1 and 0.6.0. With the line that the command prints, all of 0.6.0's checks passed, and all of 0.7.1's without it |

The package was then given back as the project's README says, and the checks passed.

A review then found cases that this trial had not met, and once they were fixed they were tried too, on the same day, by git from the mirror:

- A project on 0.5.0 took over `bento-notifications-infrastructure`, which brings ten migrations, and gave it back. `cargo xtask migrations` passed both changes. It refused to let a copy go that had an eleventh, the project's own.
- An upgrade to 0.6.0 was merged, then reverted as if nothing had run it. `cargo xtask migrations` refused that against `main`, and passed it against the last commit from before the upgrade. With the revert merged, the next `cargo bento update` went to 0.6.0 again, and left the same files as the first had.
- In a clone with only the last commit of each branch, the command changed nothing, and said to fetch the others. After that it did its work.
- On a commit that came after 0.7.1, a project was refused 0.7.1, and a commit from before it.

NOT RUN: crates.io itself and releases on GitHub, which are not there yet; macOS and Windows; a release that asks for a newer Rust; and the project's image.

## Consequences

- **A conflict is the person's or the agent's to settle.** The project's skill, `upgrading-bento`, says how. A merge without a conflict can still be wrong, so the project's checks run after it.
- **The more of a package a project changes, the more it settles** at each release. The project's README sends people to settings, policies and hooks first.
- **A record that is wrong gives a wrong merge.** Nothing but this command has a reason to change it, except for `example = false`, once the example is deleted. Without that, each update tells of the example's files again.
- **A copy with a migration of the project's own cannot be given back** once a database has run it: Bento's package has none like it, and the server would stop. `cargo xtask migrations` refuses that.
- **It needs the network**, and git: it lists the releases by the tags of this repository, and has Cargo fetch the two that it compares.
- **What it does not do yet:**
  - A project that takes Bento from a checkout (`--path`) can use neither command. It is for trying a change to Bento.
  - `bento-checks` cannot be taken over, since a project has an `xtask` of its own in that folder.
  - It takes back no update. Git does, by the commit that made it. Once that is merged, the check of the migrations refuses the way back, and [a person overrules it](0203-show-a-project-what-an-upgrade-asks.md#decision) who knows that nothing ran the update.
  - It does not move a copy's line from `[patch."https://github.com/nilesuan/bento-rs"]` to `[patch.crates-io]`, or back, with a project that goes from the one to the other. Under the wrong one, Cargo leaves the copy out of the program and only warns. So the command says which lines to move, and stops until they are.
  - Two upgrades that are merged one after the other each pass, though the first may not be deployed yet. The guide and the skill say to wait.
