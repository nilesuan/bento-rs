# 0203. Show a project what an upgrade of Bento asks of it, and fail its checks until it was shown

- Status: accepted
- Date: 2026-12-29
- Amends [0117](0117-ship-bento-as-packages.md): the upgrade guide is in `bento-framework` alone, in a form that a program can read, and names the oldest release that one deploy can replace
- Amends [0121](0121-let-no-package-upgrade-lose-anything-in-silence.md): which part holds each line of its table, and how. The last release that asked for something is read from the guide, and named nowhere else

## Context

[ADR 0121](0121-let-no-package-upgrade-lose-anything-in-silence.md) lists what must hold in every upgrade of Bento's packages, whoever or whatever raised them. The checks hold part of it, and `cargo bento update` the rest. Cargo holds none of it: it knows no guide, no deploy and no record of what a project was shown.

What Cargo 1.100.1 does, tried on 2026-12-29 with a repository and a folder of packages in the place of crates.io, each with three releases of four small packages:

- **From git, with packages that name each other by path as Bento's do, a copy under `[patch]` stays in use whatever its version is.** `Cargo.lock` has it alone, without a source, and Cargo says nothing. So the version of the copy is all that tells that it is behind.
- **From crates.io, where each package asks for `=0.5.1` of the others, Cargo puts Bento's own in the copy's place.** `Cargo.lock` then has both, or, where the copy is no crate of the workspace, names it under `[[patch.unused]]`. Only the second comes with a warning.
- **`cargo update -p bento-framework`, what Dependabot does for an advisory, raises all that the framework pins, and leaves `bento-checks` where it was**, since neither depends on the other.

## Decision

**The guide is [`framework/UPGRADE.md`](../../framework/UPGRADE.md), a file of the package `bento-framework`.** So a project has the guide of the very release that it uses, wherever Cargo takes that from, and nothing has to be copied or published besides. It has a section for each release, the newest first, and `## Unreleased` for what none has yet. A section holds:

- the line `One deploy takes a project here from <release> or later.`;
- then `Nothing to do.`, or a `###` heading for each thing that the release asks of a project, with three lines: how likely it is to matter, what to search for, and what to do.

[`upgrade.rs`](../../xtask/src/upgrade.rs) reads that form for the checks and for `cargo bento update`, and refuses what it could misread: a heading that it does not know, and HTML or a block of code that may hide a release.

**What counts as asking** is what a project that did nothing would pay for: it would fail to build or fail its checks, work differently from what its owner chose, or miss what it needs. [framework/AGENTS.md](../../framework/AGENTS.md#rules) lists it, for the pull request that makes the change. A newer digest in the `Dockerfile` does not count.

**A project records the release that its files were last updated to**, as `release` in `[workspace.metadata.bento]`, with `rev` where it takes a commit. `cargo bento new` writes it. After that, only `cargo bento update` has a reason to, once it has shown the sections on the way.

**`checks::architecture::check` compares that record, `Cargo.lock` and the guide of the framework in use** ([`project.rs`](../../xtask/src/upgrade/project.rs)). A project's `cargo test` and `cargo xtask architecture` call it already, so no project needs an edit to be told. A workspace is a project, and no copy of this repository, where it records a release, or where one of its crates needs a package of Bento's that is none of them. It fails, and says what to run, where:

| It fails where | So that |
|---|---|
| Bento's packages are of more than one release | half an upgrade is not taken for one |
| a package that the project took over has another version than the Bento in use, or the program is built from Bento's own instead | no copy is dropped, or left without a fix |
| a release after the recorded one, up to the one in use, asks for something | an edit is not missed |
| the recorded release is not the one in use, in a project that took a package over | raising the version in a copy by hand hides nothing |
| the commit in use is not the recorded one | an upgrade between releases, which no number shows, is not missed |
| the Bento in use is older than the recorded one, or was made without it | nobody goes back by accident |
| `bento-checks` is of another minor release than the framework | the checks know what the release in use asks |
| nothing readable is recorded | none of the above passes for want of a record |

`bento-checks` may be a patch behind the others or ahead. Held to the same release, the pull request that Dependabot opens for a security fix would fail in every project, for a package that has no part in the program.

**`cargo xtask migrations` with `--base` refuses an upgrade that one deploy cannot make.** A project's CI calls it so for each pull request and push already, and only there is the Bento of the base known, in its `Cargo.lock`. A newer Bento than the base's is refused where its section names an oldest release above that one. The message names the newest release that one deploy can go to first.

**It refuses the way back too**: to an older Bento than the base's, or to one that was made without the commit that the base is on. A commit has the version of the last release before it, so no version tells which of the two came first. Git does, in the checkout that Cargo keeps. Where it cannot, the checks go by the versions.

**What is merged counts as deployed**, here as for every migration. So the check refuses the revert of an update that nothing ran, too. Nothing here sees a deploy, and only a person can say that there was none. The message tells them how: compare with the last commit that was deployed, `cargo xtask migrations --base <commit>`, and where that passes, merge in spite of the check.

**Migrations that come and go with a copy of one of Bento's packages are not the project's.** The check knows them by their module's name:

- Those that a copy brings are merged here already. So the exceptions that this repository made for some of them hold there too.
- Those that go with a copy have to be, to the byte, in the package that takes its place. Else a database that ran them would stop the server.

**This repository's own architecture check reads the guide too** ([`releases.rs`](../../xtask/src/upgrade/releases.rs)): from 0.5.0 on, the version in `Cargo.toml` has its section as the newest release's, and each folder in `cargo-bento/codemods/` is for a section. A copy of the repository, whose version is its own, is held to neither.

### Which part holds each line of ADR 0121's table

| What must hold | Held by |
|---|---|
| No package that a project took over is replaced, or left without what an upgrade changed | The checks, by the first two comparisons of a copy above, and by the record where someone raised the copy's version by hand |
| No upgrade asks for something that the project was not shown | The checks, by the record and the guide |
| `bento-checks` is of the minor release of Bento | The checks, by their own version |
| A patch that asks for nothing passes with `cargo update` alone, where nothing was taken over | The checks compare the record with the last release that asks for something, not with the last release |
| `cargo bento update` finishes what something else began, and shows the guide even when the project does not compile | The command, which has a record of its own. Until it ran, the checks fail |
| An upgrade goes no further than one deploy safely can, and never back past what is deployed | `cargo xtask migrations` in CI, by the guide and by what the base has; the checks, for going back by accident; and the command, which stops there by itself |
| A project that is behind reaches a security fix with its checks green at each deploy on the way | Each release on the way has a section and checks of its own, and passes them. The guide says how to have `cargo deny` let the advisory through until the release that fixes it |

### Alternatives

- **The last release that asked for something, as a key in the package's metadata**, which ADR 0121 expected. It would say again what the guide says, and could say it wrongly.
- **The changelog.** It tells people how to change a copy of this repository, in prose. No program can tell from it what a project on packages has to do.
- **The guide in `bento-checks`**, which reads it. Dependabot may raise the framework and leave the checks behind, with a guide that ends too early.
- **Fail at each release that is not recorded.** No patch could then pass with `cargo update` alone.
- **A file in the project that lists what someone has done.** Only a person can tick it off, and one who skips the guide would tick it too.
- **A warning from a build script of `bento-framework`.** Cargo hides those of a package from outside the workspace, and none fails anything.
- **A setting that says which update was merged and never deployed**, so that its revert passes. It was built, and each review found a way in which it let through what would stop a server. From the name of a release, the check had to find where the project was before it, in a history with merges, reverts, moved folders and clones that lack their past. A second update that was taken back hid the first, and a slip in the name was the same as no name. What a person overrules once, for one pull request, leaves nothing behind that can be wrong later.
- **Read `Cargo.lock` with a TOML crate.** The checks compile in each project, and Cargo writes the file one key a line.

## Consequences

- **The checks see that a project was shown the guide, not that someone did what it says.** Nor do they see a deploy: two upgrades that are merged one after the other each pass, and the second is safe only once the first runs everywhere. The guide says so.
- **They are as right as the guide is.** Nothing derives the oldest release that one deploy can replace from the migrations. The release's pull request does, from the reasons that the migrations give ([how](../product/build-and-deployment.md#make-a-release)), and its review checks it.
- **Between two commits after one release, nothing says how far one deploy goes.** `## Unreleased` names a release, and both commits have its version. A project that takes commits reads that section itself. Of a checkout on this machine, only the packages that the project took over are compared: its owner moves it whenever they like.
- **Someone overrules a check to take back an update that was merged**, even where nothing ran it. Where a repository lets nobody do that, the way on is the next release.
- **A pull request that raises Bento by a release that asks for something fails, until someone runs `cargo bento update` on its branch**, and in a project that took a package over, so does each patch. That is what ADR 0121 wanted.
- **The guide's form is a promise.** A project's older checks read the guide of a newer framework. Where they cannot, they fail and say to run the command, and so never pass what they did not understand.
- **Each release has a section, if only to say that it asks for nothing**, and a pull request that asks something of projects writes it, not the one that makes the release.
