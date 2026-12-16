# 0072. Pin BuildKit and the SBOM generator by digest, and give the release's scan its own settings

- Status: accepted
- Date: 2026-12-15
- Amends [0030](0030-pin-scan-and-sign-the-image.md)

## Context

[ADR 0030](0030-pin-scan-and-sign-the-image.md) pins what builds the image by content, the Dockerfile's base images and frontend by digest and the actions by commit, but left out BuildKit, "which setup-buildx-action chooses". The security review that #132 asked for found two more gaps in the job that signs a release, its S-1 and S-2, which #150 checked at `1804b53`, and this change again at `ea8ee47`:

- **BuildKit and the SBOM generator came from tags that move.** `setup-buildx-action` was given no `driver-opts`, in `release.yml` or in `pull-request.yml`, so buildx pulled its default, `moby/buildkit:buildx-stable-1`, and ran it in the privileged container that builds the image. `sbom: true` let the Dockerfile frontend choose the image that writes the SBOM, `docker/buildkit-syft-scanner:stable-1`, resolved as the build started, and the signature of the image's index covers that SBOM. Whoever moved either tag would have had a release sign a tampered image or a false SBOM, and the documented check would have passed it. Nothing suggests that either has moved: on 2026-12-15, `buildx-stable-1` named the index of BuildKit v0.35.2, `sha256:806a47f6…`, and `stable-1` that of the generator 1.13.0, `sha256:a1903793…`, the two that `v0.1.0`'s release ran. buildx can check `moby/buildkit`'s tags against Docker's signatures, but only when `BUILDX_DEFAULT_POLICY` asks it to, which no workflow does.
- **The release's scan named no settings, so Grype looked for its own.** Given no file, Grype 0.122.1 reads `.grype.yaml`, `.grype.json` or another of its names from the working directory, which is the tag's checkout, from `.grype/` there, from the home directory and from the XDG folders. A file with `ignore:` rules, once merged into `main`, would have let a release sign an image with a fixable high or critical vulnerability: one that `.github/grype.yaml` ignores for CI, or one that Grype learned of after CI's scan. `anchore/scan-action` passes a file named in its `config:` as `-c`, which turns that search off.

The options were:
1. leave both as they were;
2. pin both images by version and digest, as the Dockerfile's frontend is, and give the release's scan settings that `release.yml` writes;
3. also move the scan into a job of its own, with `packages: read` and no `id-token: write`, so that Grype and its database reach no token that can sign. It would amend [ADR 0057](0057-keep-the-signing-key-to-version-tags.md), which runs the whole `image` job in the `release` environment, and only a release would test it.

buildx's own check would keep updates coming without a pin, but it is opt-in, rests on the runner's buildx, which nothing pins, and does not check the generator's tag. The second option was taken, as #150 proposed, since the maintainer had asked for each such choice to take the proposed option. So was #150's proposed answer to its open question: the scan stays in the `image` job for now, while scan-action installs a release of Grype that GitHub keeps immutable.

## Decision

- **BuildKit is pinned by version and digest, the same in both workflows.** `setup-buildx-action` takes `driver-opts: image=moby/buildkit:v0.35.2@sha256:806a47f6…` in [`release.yml`](../../.github/workflows/release.yml) and in [`pull-request.yml`](../../.github/workflows/pull-request.yml), so a pull request's Docker image job builds with the BuildKit that a release runs. A change to the pin, like any change to a workflow, builds the image.
- **The SBOM generator is pinned by version and digest.** `release.yml` names it in `attests: type=sbom,generator=docker/buildkit-syft-scanner:1.13.0@sha256:a1903793…`, and sets no `sbom:`, which `docker/build-push-action` would take in its place. The provenance stays at `mode=max`, and records the generator by that version and digest.
- **Each digest is the index's**, the one that `docker buildx imagetools inspect <image>:<version>` prints first, not a platform's, with the version beside it for people.
- **Both are moved by hand.** Dependabot reads the Dockerfile's `FROM` lines and the actions, not these. The [maintenance plan](../product/maintenance-plan.md) moves them to the newest release at each dependency review, BuildKit in both workflows together.
- **The release's scan reads only the settings that `release.yml` writes.** The step before it writes `ignore: []` to `$RUNNER_TEMP/grype.yaml`, outside the checkout, and the scan passes that file as `config:`. A release never ignores a finding, whatever the repository holds.
- **The scan stays in the `image` job**, while scan-action installs a release of Grype that GitHub keeps immutable, as `v0.122.1` is.

## Consequences

- A release's build, its SBOM and its scan use what was reviewed, until a pull request changes it. Of what builds the image, only the runner's image and its buildx still float, as ADR 0030 accepts.
- A pinned image gets no fixes until its pin moves, and nothing proposes the move: the maintenance plan's review does, and its frequencies are still proposals.
- A digest that the registry lacks fails before anything is pushed, at setup-buildx's pull or as the build starts. The Docker image job and a release log the BuildKit version that runs, and the generator logs its own, which shows a digest that names the wrong image.
- The generator's pin runs only in a release: a pull request's build loads its image into Docker, which keeps no attestation. It was checked by hand on 2026-12-15, with a build on the pinned BuildKit.
- A Grype settings file merged into the repository no longer changes what a release accepts. `.github/grype.yaml` still holds what CI's scan ignores, with the maintainer's agreement, and `rescan.yml`'s scan, which checks nothing out, still reads none ([ADR 0066](0066-rescan-the-released-image-and-mains-crates-every-week.md)).
- Grype and its database still run in the job that can push and sign, with the variables that ask for its OIDC token. Should scan-action install a release of Grype that is not immutable, option 3 comes back.
