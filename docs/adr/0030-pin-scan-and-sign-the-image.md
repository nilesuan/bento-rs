# 0030. Pin what builds the image, scan it, describe it and sign it

- Status: accepted
- Date: 2026-12-05
- Amended by [0035](0035-image-without-openssl.md): the runtime base is `distroless/base-nossl`, with libgcc from the build stage
- Amended by [0045](0045-test-in-tiers.md): a pull request scans the image when the dependencies, the toolchain or the image's recipe change, and every push to `main` scans it
- Amended by [0056](0056-check-every-crates-advisories-and-licences.md): CI checks every crate, those outside the binary too, for RustSec's advisories of any severity, and its licence and source
- Amended by [0057](0057-keep-the-signing-key-to-version-tags.md): only a version tag's run publishes and signs, in the `release` environment, which only `v*` tags may use, and a signing key is kept in its secrets alone
- Amended by [0060](0060-score-the-supply-chain-with-openssf-scorecard.md): Scorecard's job may ask for an OIDC token too, to sign the results it publishes, and so do the two Claude jobs ([0070](0070-leave-harden-runner-out-of-the-jobs-that-can-ask-for-an-oidc-token.md))
- Amended by [0066](0066-rescan-the-released-image-and-mains-crates-every-week.md): the newest release's image is scanned again every week, as its release scanned it, and each vulnerability in it with a fix is an alert in code scanning
- Amended by [0072](0072-pin-buildkit-and-the-sbom-generator-and-give-the-releases-scan-its-own-settings.md): BuildKit, the same in CI and a release, and the SBOM generator are pinned by version and digest, and moved by hand, and a release's scan reads only the settings that `release.yml` writes, which ignore nothing
- Amended by [0073](0073-pin-dtolnay-rust-toolchain-by-commit-in-every-job.md): `dtolnay/rust-toolchain` is named by commit too, in every job: by a commit of its master branch, with the toolchain as its `toolchain` input
- Amended by [0075](0075-check-that-workflows-pin-what-they-run.md): `cargo test` refuses a workflow's `uses:` that names an action or a reusable workflow of another repository by anything but a full commit, or an image without its digest
- Amended by [0145](0145-run-one-release-at-a-time.md): one release runs at a time, whatever its tag, so that no other moves a line's tag between a run's reading of the repository's tags and its own move

## Context

The image was built from tags that move: `rust:1-slim-trixie`, `gcr.io/distroless/cc-debian13:nonroot`, and the `docker/dockerfile:1` frontend that reads the Dockerfile. CI named its actions by major version. Nothing scanned the image, described what was in it, or said who built it. Nothing published or signed it. The [build and deployment guide](../product/build-and-deployment.md) listed these as findings.

A tag is a pointer that anyone who can write to its repository can move. On 19 March 2026, 76 of trivy-action's 77 version tags were moved to code that stole CI secrets, for about 12 hours. Workflows that named the action by commit were not affected ([Aqua](https://www.aquasec.com/blog/trivy-supply-chain-attack/), [GHSA-69fq-xp46-6x23](https://github.com/aquasecurity/trivy/security/advisories/GHSA-69fq-xp46-6x23)).

A Rust binary is static. A scanner that reads only the image's package database sees Debian's packages, and none of the crates compiled into the binary.

## Decision

- **Pin by content, and let a bot propose updates.**
  - The Dockerfile names its base images and its frontend by digest, with the tag beside each digest for people. Workflows name actions by commit, with the version in a comment.
  - Dependabot proposes updates weekly ([`.github/dependabot.yml`](../../.github/dependabot.yml)), each one a pull request that CI builds and scans. Base images wait 3 days after a release, so that fixes to Debian arrive soon. Actions wait 7 days, enough for a compromised release to be caught, and come grouped in one pull request.
  - Dependabot reads only `FROM` lines, so the frontend's digest is updated by hand.
  - dtolnay/rust-toolchain publishes branches, not versions, so it stays named by branch. It runs only in jobs that build nothing that ships, with a read-only token.
- **Give each job the token it needs.** CI's jobs get `contents: read`. The release job alone may push packages and ask for an OIDC token. Checkouts in the image jobs do not keep the token.
- **The binary lists its crates.** It is built with `cargo auditable`, which writes the list of crates compiled into it into the binary: about 8 KB for 509 packages. Scanners and SBOM generators read it.
- **Scan with Grype**, through anchore/scan-action, wherever the image is built.
  - CI scans on every change that can change the image, and a release scans the very image it publishes, before any tag names it.
  - A scan fails on a high or critical vulnerability that has a fix, in Debian's packages or in the binary's crates. A vulnerability without a fix is reported and does not fail: nothing in a pull request could remove it.
  - Trivy reads the same list, and would serve as well, pinned by commit.
- **A version tag publishes a signed image.** A tag `v*` runs [`release.yml`](../../.github/workflows/release.yml).
  - The build starts from nothing, without CI's cache, so nothing a CI run left behind reaches the image it signs. It is built once, and pushed to `ghcr.io/<owner>/<repo>` by digest, with no tag.
  - The push carries BuildKit's SBOM (SPDX) and provenance (SLSA, at max mode) as attestations in the image's index.
  - The job scans that digest in the registry, so the image that passed the scan is the one published.
  - cosign signs the index's digest, so one signature covers the image, its SBOM and its provenance.
    - A public repository signs without a key: Sigstore certifies the workflow's GitHub identity, the ref included.
    - A private repository signs with a key kept in its secrets, since a keyless certificate would put its name and workflow in Sigstore's public logs. A private repository without a key publishes nothing. The key signs branch runs too, so its signature records the ref (`ref=refs/tags/v0.1.0`), which a check asks for.
  - The job then verifies the signature as someone who pulls the image would.
  - Only then is the digest tagged, and the job checks that each tag names it. An image that fails the scan, the signature or its check is left untagged. The tags are the version, its major and minor, and `sha-<commit>`. There is no `latest`. The major and minor tag moves only to the newest patch of its line, read from the repository's tags when the job tags, so a patch to an older line published late does not take it back.
- **Run it with as few rights as it needs**, as [run the image](../guides/run-the-image.md) says: a read-only root, no capabilities, no new privileges, the non-root user, and the runtime's default seccomp profile. In Kubernetes, that meets the `restricted` Pod Security Standard.

## Consequences

- A build uses the same base images and actions every time, until a reviewed pull request changes them.
- A fixable high or critical vulnerability, in a base image or a crate, fails CI for every change that can change the image until its fix merges. The fix is Dependabot's pull request, or `cargo update -p <crate>`. Lowering the cutoff is not the fix.
- Updates arrive as pull requests to review: a few a week, after their cooldown.
- A signature proves which workflow built an image from which commit. It does not prove that the code is safe.
- A public repository's signatures are public: Sigstore's logs record the repository, the workflow and the tag of each release.
- Not pinned or not covered:
  - the runner's image, and BuildKit, which setup-buildx-action chooses;
  - the service images that CI and docker-compose use ([RISK-10](../product/risks.md));
  - the Rust toolchain of CI's checks;
  - images for anything but linux/amd64;
  - a rule that refuses unsigned images, which each cluster sets for itself (Sigstore's policy-controller, Kyverno);
  - crates outside the binary, licences, and vulnerabilities below high ([RISK-05](../product/risks.md)).
- The release workflow has not run, since nothing is tagged yet. Its first run is the first test of the registry login, the signing and the verification.
