---
name: upgrading-bento
description: Takes this project to a newer release of Bento with `cargo bento update`, settles what that leaves, and opens a pull request. Use it when asked to upgrade or update Bento, when Dependabot, `cargo update` or a person moved one of Bento's packages, or when a check says to run `cargo bento update`.
---

# Upgrade Bento

`cargo bento update` does what takes no judgement: it moves the packages, merges what Bento changed in the files that this project started with, and prints what each release on the way asks for. The rest is yours: the conflicts, the edits, the checks and the pull request.

## 1. Run it

Work on a branch of its own, from the default branch as it is now: the command reads there which release is deployed. It wants nothing uncommitted.

```sh
git fetch origin && git switch --create upgrade origin/main
cargo bento update
```

If Cargo knows no such command, install it: `cargo install --locked --git https://github.com/nilesuan/bento-rs --tag v0.5.0 cargo-bento`.

Read all that it prints. Where it ends with an `error:`, it changed nothing, and says what to do first. Else it did its part, and lists what is left: its exit code is 1 while that holds a conflict or a step that failed.

## 2. Do what is left, in its order

- **A conflict** shows three texts: what this project has, what Bento had (below `|||||||`), and what it has now. Find what Bento changed between the last two, and make that change in the project's own. Drop neither side to be rid of the marks. Where the two cannot both hold, ask the person you work for.
- **A file that it kept**, since Bento has it no more: find out what took its place, and whether anything here still needs it.
- **A file that is still deleted**, though Bento changed it: leave it so, and name it in the pull request.
- **The rules that it could not apply** make edits that a release asks for. Install `ast-grep`, then run the commands that it prints.
- **Each edit that a release asks for**, below a `###` heading: search as it says, in every module of this project and in `server/`, then do it wherever it applies. Do it even where the code compiles without it.
- **The lockfile and the API's descriptions** are never edited by hand: run the commands that it prints. Then read what changed in `server/openapi.json`, `server/schema.graphql` and `server/built-ins.json`. What went from there breaks whoever calls this API, or gives someone more or fewer rights: say so in the pull request.

`git diff --check` finds a mark that you forgot.

## 3. Check it

Run what the "Definition of done" in [AGENTS.md](../../../AGENTS.md#definition-of-done) lists, with the tests that need a database. A check that fails now shows a change that a release asks for, or one that Bento forgot to name. Fix the code: never weaken a check, or delete a test, to get past an upgrade.

## 4. Open a pull request

Commit all of it together, as `build: upgrade Bento to <release>`. Say in the pull request:

- from which release to which;
- each edit that the releases ask for, and where you made it, or that nothing here needed it;
- how you settled each conflict, and which files were kept or are still deleted;
- what changed in this project's own API;
- what someone has to do before or after the deploy, where a release asks for that, such as a new setting.

## When it stops before the newest release

One deploy can take a project only so far: a migration may take away what an older release still reads, and the older one serves until the new one has started. So the command goes as far as is safe from the release on `main`, and says which newer one waits.

- **Finish this upgrade first**: merge it, and have it deployed. Then start again, for the next.
- **Never put two such releases into one deploy.** Do not get around the command, with another tag in `Cargo.toml` or another `release` in its record.
- **Until then, `cargo deny` may name a flaw that the newer release fixes.** The command prints the line for `deny.toml` that passes over it for that long. Whether to is the maintainer's choice: propose it, with the date, and take it out with the next upgrade.

## When an upgrade has to go back

Before it is merged, leave its branch. After that, ask the person you work for whether it was deployed anywhere: nothing here tells, and a database that the newer release has migrated stops a server on the older one.

- **Deployed nowhere**: revert the commit that made the upgrade, all of it. CI refuses that, since it takes what is merged for deployed. Run `cargo xtask migrations --base <commit>`, with the last commit that was deployed, and say in the pull request whether it passes. Only the person can say that nothing ran the newer release, so leave it to them to merge in spite of the check.
- **Deployed**: do not go back. A release that fixes the trouble is the way on.
