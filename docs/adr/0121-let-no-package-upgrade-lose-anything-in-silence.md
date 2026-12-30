# 0121. Let no upgrade of Bento's packages lose anything in silence, and try it before publishing

- Status: accepted
- Date: 2026-12-23
- Amends [0117](0117-ship-bento-as-packages.md)
- Amended by [0134](0134-plug-modules-in-through-one-trait.md): a project's name is written in the `Service` that `server/src/lib.rs` gives to `Bento`, and `new` writes it there
- Amended by [0203](0203-show-a-project-what-an-upgrade-asks.md): which part holds each line of the table, and how; the last release that asked for something is read from the upgrade guide

## Context

A review made after [ADR 0117](0117-ship-bento-as-packages.md) merged found that it claims more than its trial showed, and that an upgrade could cost a project something without a word. Nothing is built yet, so both are settled here.

**What the trial showed of an upgrade.** It took a project from 0.2.0 to `fc2e384`, 11 fixes later:

- Seven of the 11 are in the packages, and reached the project. The other four (`97b2a71`, `59cc32c`, `cecf00e` and `fc2e384`) are in the checks and the workflows, which the trial did not pack.
- The trial numbered `fc2e384` as a patch, 0.2.1, so that `cargo update` would take it. By ADR 0117's own rules it is a minor release, since the changelog marks five of its changes as breaking. The project needed no edit to take it. But a minor release comes with `cargo bento update`, which is not built, so nobody has tried that upgrade.

**What an upgrade could lose.** ADR 0117 relies on `cargo bento update` to carry over what is a project's, and to show the upgrade guide. But `cargo update` and Dependabot raise the version too, and neither knows of that command. Then the project never hears of an edit that the guide asks for, of a codemod, or of a fix in a file that `new` wrote, such as the `Dockerfile`. A package that it took over fares worse. On 2026-12-23, we gave the trial's project its own copy of one, and then a patch:

- Cargo put Bento's package back in the copy's place, with only a warning, and `cargo check --locked` passed. CI would have been green, unless a test of the project's own covered its change.
- With the version in the copy raised by hand, cargo took the copy again, with none of the patch in it, and warned of nothing. Had the patch fixed a vulnerability, the project would still have it, and no advisory would say so.

## Decision

### What must hold in every upgrade

Each line below holds whatever raised the version: `cargo bento update`, `cargo update`, Dependabot or a person. Step 2 builds the checks and step 3 the command, and a trial at the end of step 3 shows each line.

| What must hold | Why |
|---|---|
| **The project's checks fail when an upgrade puts Bento's package in the place of one that the project took over, or when that copy lacks what the upgrade changed.** They say to run `cargo bento update` | Cargo does both without failing anything, as above |
| **They fail in the same way when an upgrade asks for something that the project was not shown**: an edit, a codemod, or a change that it must take in a file that `new` wrote | A project can take the packages of a release, and never open its guide |
| **They fail when `bento-checks` is of another minor release than Bento** | It is a fifth package that a project names, where ADR 0117 has Dependabot raise four together. It joins their group |
| **In a project that took no package over, a patch that asks for nothing passes with `cargo update` alone.** A patch asks for something only to fix a vulnerability. A newer digest in the `Dockerfile` waits for the next `cargo bento update`, and fails nothing | This repository's own pins move every week. If each counted, hardly any fix could be a patch |
| **`cargo bento update` finishes an upgrade that something else began, and shows the guide even when the project does not compile** | ADR 0117 had it write the API's snapshots first, for which the project must compile. And [for a security fix](https://docs.github.com/en/code-security/concepts/supply-chain-security/dependabot-security-updates) Dependabot raises only what the advisory names, `bento-framework`, and so what that pins. In a project a minor release behind, that does not compile |
| **It takes a project no further than one deploy safely can, and never back past the release that is deployed** | [ADR 0117](0117-ship-bento-as-packages.md#4-migrations)'s rule on migrations, which neither cargo nor Dependabot knows |
| **A project that is behind can reach a security fix with its checks green at each deploy on the way** | The advisory covers the releases in between too, so cargo-deny fails on each of them |

**How, as we expect it:** the project records the release that it last updated to, beside the answers it gave to `new`. Each release names, inside `bento-framework`, the last one that asked for something. The checks compare the two, and the command starts from the first. None of this is tried, so a better way may replace it. A line of the table goes only by another decision record.

### A project's name comes from its `main.rs`

`cargo xtask rename` also writes the project's name into two defaults: the RabbitMQ queue, `bento-jobs`, and the issuer of access tokens, `bento`. In a package, every project would have the same two. Two projects on one broker would then take each other's jobs, and [the erasure of a user](../../modules/users/application/src/erase_user_data.rs) ends as done where that user does not exist.

So both defaults take the name in `Service`, as do the title of the OpenAPI document, the realm of the token endpoint and a connection's name at the broker. `new` writes that name out in `main.rs`, with a comment on what it names. The trial took it from `Cargo.toml`, where a later rename of the package would have changed the queue too, and left behind the jobs in the old one. A message that names a command to run takes the name that the program was started by.

Two things keep `bento` in every project: resource names, as ADR 0117 decided, and two labels in identity's hashes, which nobody reads.

### Only the latest release gets a security fix

So it is today, in [ADR 0036](0036-version-numbers-say-what-porting-costs.md) and [SECURITY.md](../../SECURITY.md). A project that is behind takes the releases in between as well.

**One question stays open until step 4:** how to release a patch while `main` already holds changes that a patch may not carry. Releases come from `main` alone today. A branch of the release would need its own answers on migrations, which are safe only once they are on `main` ([ADR 0027](0027-merged-means-on-the-default-branch.md)), and on the checks that the release workflow asks of a commit ([ADR 0045](0045-test-in-tiers.md)). A record of its own decides, before anything is published.

### Publishing comes after the command

ADR 0117 put the first version on crates.io, the one step that cannot be undone, before `cargo bento update`. The two swap places:

| Step | What | Can it be undone? | Done when |
|---|---|---|---|
| 3 | `UPGRADE.md`, `cargo bento update`, its codemods and the skill | Yes | The demo project, with a package taken over, has gone through a patch and a minor release from packed files, and each line of the table above held |
| 4 | The two checks of the promise, and the first version on crates.io | **No** | A project installs Bento from crates.io |

So the maintainer decides on publishing with a full upgrade tried. What ADR 0117 ties to its step 3, such as the end of ADR 0036, moves to step 4 with the publishing. Steps 1, 2 and 5 keep their places.

## Consequences

- Dependabot's pull request for a patch fails in a project that took a package over, until someone runs `cargo bento update` on it. That is the price of a copy, and it is now visible.
- The checks can tell that a project was shown the guide, not that someone made the edits that it asks for.
- A project that stays behind pays for it when a security fix comes: it takes the releases in between, with a deploy wherever their migrations need one. In return, one maintainer keeps one release patched, not several.
- Bento reaches crates.io later than ADR 0117 planned. No project is waiting for it.
