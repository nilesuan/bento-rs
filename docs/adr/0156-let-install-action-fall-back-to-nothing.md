# 0156. Let `taiki-e/install-action` fall back to nothing, in every step, and check it

- Status: accepted
- Date: 2026-12-26
- Amends [0045](0045-test-in-tiers.md)

## Context

Four steps of the workflows install a tool with `taiki-e/install-action`, pinned by commit: cargo-machete in the Unused dependencies job, cargo-deny in the Dependencies job and in `rescan.yml`, and cargo-mutants in `mutants.yml`. The action downloads the tool's release, and checks it against the hash that its manifest, at that commit, holds for the version ([ADR 0045](0045-test-in-tiers.md), [ADR 0056](0056-check-every-crates-advisories-and-licences.md), [ADR 0069](0069-report-the-mutants-no-test-catches.md)).

Where the manifest holds no hash for the version, the action falls back to cargo-binstall, unless the step sets `fallback: none`. cargo-binstall then fetches or builds the tool, which no hash of the manifest checks, and the job passes. That happens once a move of the action drops the version from the manifest, or a move of the tool names one that the manifest does not hold yet. The action's `checksum` input, `true` unless a step sets it, can also turn its check of the hash off.

The steps for cargo-deny and cargo-mutants set `fallback: none`. The one for cargo-machete set nothing, so it took the default, cargo-binstall, as its job's log shows, while its comment, ADR 0045 and the [build and verification table](../product/build-and-deployment.md#build-and-verification) said that the action checks the release's hash. The review of Dependabot's #374 found it on 2026-12-24 (#386). No job has installed it otherwise: the manifest at the pinned commit holds cargo-machete 0.10.1, and the log shows its hash checked, as in [run 51921988785](https://github.com/nilesuan/bento-rs/actions/runs/51921988785/job/160531362725) of `main`, on 2026-12-26.

The same review found that the cooldown of seven days that `.github/dependabot.yml` gives ClusterFuzzLite's build image never applies. gcr.io gives Dependabot no publication date, and Dependabot says so on each of its pull requests for the image: #198, #256 and #373 all carried the warning. So it proposes the newest digest at once, which may be hours old: OSS-Fuzz builds the image often, and #198 and #256 came a day apart.

## Decision

- **Every step that runs `taiki-e/install-action` sets `fallback: none`, and gives `checksum` no value but `true`, its default.** The step installs the release that the manifest holds a hash for, checked against that hash, or the job fails. A tool moves only to a version that the manifest at the pinned commit holds, as ADR 0069 says of cargo-mutants, or with the action moved to a commit whose manifest does.
- **`cargo xtask architecture` checks it**, in [`xtask/src/tools.rs`](../../xtask/src/tools.rs), and so `cargo test` does too. It reads the workflows line by line, as the checks of [ADR 0075](0075-check-that-workflows-pin-what-they-run.md) and [ADR 0095](0095-end-clusterfuzzlites-listing-of-artifacts-at-the-last-page.md) do, and skips the lines of block scalars, such as `run: |` scripts, which are text, whatever anchors and tags come before their `|` or `>`. It reads a key after its anchors, plain or in quotes, and `uses:` and `with:` in any case, and looks at each step whose `uses:` names the action, in any case. It refuses one whose `with:` leaves out `fallback: none`, gives `fallback` another value, or gives `checksum` one but `true`. It refuses too what it does not read, rather than guess: another line that names the action, a `uses:` whose value it cannot read, such as an alias; in a step that runs the action, a line that is not such a key, a second `with:`, a `with:` that is not a block mapping of one input a line, such as one in flow style; and a `fallback` or a `checksum` whose value goes on to the next line, or whose name is not in lower case, since the check does not rely on how GitHub matches the names of inputs. What an `env:` gives the action is left to review.
- **ClusterFuzzLite's build image keeps its cooldown in `dependabot.yml`**, with a comment that says why it does not apply, and what stands in for it: the review of each of its pull requests, which reads the new image's build steps and environment against the old digest's, and the pull request's Fuzzing job. The key would apply if gcr.io gave a date, and without it zizmor 1.33.1 reports the entry, as `dependabot-cooldown`, and fails the Workflow security job ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)).

## Consequences

- Nothing that runs changes today: the manifest holds each version that a step names. Where it does not, the job fails with the action's error, where it passed before.
- A pull request that moves the action to a commit whose manifest lacks a version that a step names fails that job, and moves the tool in the same pull request, to a version that the manifest holds.
- A step that installs a new tool with the action passes the check only with `fallback: none`. A tool that the manifest does not hold can no longer come through the action: it is installed another way, such as from an image pinned by digest ([ADR 0030](0030-pin-scan-and-sign-the-image.md)).
- A wait for ClusterFuzzLite's build image, if one is wanted, would have to be kept by hand, by merging its pull request a week after it opens. Nothing ships from that image, so the review stands in for the wait.
