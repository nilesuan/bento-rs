# 0066. Rescan the released image and `main`'s crates every week

- Status: accepted
- Date: 2026-12-13
- Amends [0030](0030-pin-scan-and-sign-the-image.md) and [0056](0056-check-every-crates-advisories-and-licences.md)
- Amended by [0073](0073-pin-dtolnay-rust-toolchain-by-commit-in-every-job.md): the Advisories job pins `dtolnay/rust-toolchain` by a commit of its master branch, as every job does, where it named `@stable`

## Context

[ADR 0030](0030-pin-scan-and-sign-the-image.md) scans the image wherever it is built, and a release scans the image it publishes: the scan fails on a high or critical vulnerability that has a fix, in Debian's packages or in the crates compiled into the binary. [ADR 0056](0056-check-every-crates-advisories-and-licences.md) checks every crate against RustSec's advisories on each push that can affect a package, and chose no schedule, since one on `ci.yml` would rerun every job to learn what the next push learns. So both learn only at a push of what was published since: an unchanged `main` learns of a new advisory at its next push, and nothing scans a published image again.

What they check changes without a push:
- On 2026-12-10, the Dependencies job failed on `main` at the next merge: five advisories dated 2026-12-09 named a crate in `Cargo.lock`, and another crate had been yanked, both after the job had passed at 18:50Z on 2026-12-09. They then held an unrelated pull request until another updated both crates ([RISK-05](../product/risks.md)).
- On 2026-12-11, Grype 0.122.1 matched 24 vulnerabilities in `0.1.0`'s image, none with a fix ([status](../product/status.md#boundary-decision-and-updates)). On 2026-12-13, with its database built at 06:22:24Z, it matched 25 in the same image: one more of low severity, which Debian will not fix. None had a fix. Were Debian to fix one of the six of high severity, CI would learn of it at the next push to `main`, which builds and scans the image again, and nothing would scan `0.1.0`'s image, which anyone may pull.

## Decision

- **A workflow of its own, [`rescan.yml`](../../.github/workflows/rescan.yml), runs every Monday at 05:41Z, and from Run workflow.** It does not run on a push, which already checks what it changes. It is no required check, and neither of its jobs has a required check's name, so a run by hand on a branch stands in for none.
- **Its Released image job scans the newest release's image as its release did.** It takes the newest version tag, `vX.Y.Z`, but no pre-release, and finds the digest that the image's tag `X.Y.Z` names in the registry, at `ghcr.io/<owner>/<repository>`, as `release.yml` names it. It scans that digest with Grype 0.122.1, through `anchore/scan-action` 7.4.3, pinned as in `release.yml`, and fails on a high or critical vulnerability with a fix. It checks nothing out, so Grype reads no settings and ignores nothing, as a release ignores nothing ([`.github/AGENTS.md`](../../.github/AGENTS.md)). Before the first version tag, it passes with nothing to scan. A version tag with no image fails it.
- **It uploads its report to code scanning, under the category `released-image`.** Each vulnerability with a fix, whatever its severity, is an alert until a run no longer finds it. The `main` ruleset's code scanning rule names CodeQL alone, so these alerts hold no pull request.
- **Its Advisories job runs `cargo deny --locked check advisories` on `main`**, with cargo-deny 0.22.3, installed as the Dependencies job installs it, and with `deny.toml`, whose ignores apply until they end. Licences, bans and sources change only with a push, which checks them.
- **A failure reaches the maintainer as GitHub's notice of a failed scheduled run.** GitHub sends it to the user who created the workflow, or who last changed its schedule, or who last enabled it again, as that user's notification settings say. So once the workflow is on `main`, the maintainer disables it and enables it again, whoever merged it: `gh workflow disable rescan.yml && gh workflow enable rescan.yml`. The image's findings are alerts as well. The workflow opens no issue: that would need a token that can write issues, and a way not to open another each week while a finding stays.

## Consequences

- An advisory against `main`'s crates, or a fix for a vulnerability in the newest release's image, fails a run within a week of being published. Before, the advisory waited for a push, and the image's fix went unseen.
- The image's job fails until a release ships the fix, since it scans the release, not `main`. The fix is a patch release, built from a `main` whose image scan passes, and the alerts close at the first run after it.
- Only the newest version's image is rescanned: not an older line's, nor a pre-release's.
- A version tag whose release failed, or is still publishing, fails the image's job until its image is published or the tag is deleted ([build and deployment](../product/build-and-deployment.md#deployment-procedure)).
- GitHub may delay a scheduled run while Actions is busy, most at the start of an hour, and drop it under heavy load: so the run starts at 05:41Z. In a public repository, GitHub disables a schedule after 60 days without activity in the repository. Whoever enables it again then receives its notices.
- The image's job signs in to the registry with a token that may read packages, so that it can pull a private image. In a private repository, the upload also needs `actions: read` and a GitHub Code Security licence. A project without one removes the upload, and relies on the notice.
- The Advisories job names `dtolnay/rust-toolchain@stable`, as the Dependencies job does, which [ADR 0030](0030-pin-scan-and-sign-the-image.md) allows in a job that ships nothing. CodeQL reports each such line as an `actions/unpinned-tag` alert, of medium security severity, which holds nothing: 8 were open on `main` on 2026-12-13, and this line adds a ninth.
- A project made from the template keeps both jobs as they are: the image is named after its own repository, as `release.yml` names it. A project that publishes its image elsewhere changes both workflows.
