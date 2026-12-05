# 0035. Run the image on distroless without OpenSSL, with libgcc from the build stage

- Status: accepted
- Date: 2026-12-06
- Amends [0030](0030-pin-scan-and-sign-the-image.md)

## Context

[ADR 0030](0030-pin-scan-and-sign-the-image.md) pinned the image's bases by digest and made CI fail on a high or critical vulnerability that has a fix. From #28 on, every image build failed that scan:

- the runtime base, `gcr.io/distroless/cc-debian13:nonroot`, holds `libssl3t64` 3.5.9-1~deb13u1;
- Debian fixed seven high vulnerabilities in it in 3.5.10-1~deb13u1;
- distroless's newest image, uploaded on 2026-11-25, still held 3.5.9, and nothing said when the next would come.

bento does not use OpenSSL. It speaks TLS with rustls: `cargo tree -i openssl-sys` finds no crate that links it. OpenSSL was in the image only because `cc` is built on distroless's `base`, which carries it.

The options were to:

1. wait for distroless, with every image build failing until then;
2. tell the scan to ignore those vulnerabilities. That weakens the check, which AGENTS.md forbids;
3. move to another vendor's minimal image, or to `debian:trixie-slim`, which has a shell and a package manager;
4. run on `gcr.io/distroless/base-nossl-debian13`, the same base without OpenSSL, and add the one library from `cc` that the binary needs, libgcc, from the build stage.

## Decision

- **The runtime base is `gcr.io/distroless/base-nossl-debian13:nonroot`**, pinned by digest. It holds glibc, CA certificates, time zones and the non-root user, and no OpenSSL.
- **libgcc comes from the build stage.** The binary needs `libgcc_s.so.1` to unwind a panic. The build stage copies the files of its `libgcc-s1` package, and the package's record into `/var/lib/dpkg/status.d/`, where distroless keeps its own. Scanners and the SBOM see it as one of the image's packages.
- The scan is unchanged.

## Consequences

- The image holds no OpenSSL, so OpenSSL's fixes no longer wait on distroless, and the image has one less library to attack.
- libgcc is updated with the build stage's digest, which Dependabot proposes like the base's.
- A dependency that links OpenSSL, libstdc++ or another library `base-nossl` lacks would stop the binary before it runs. CI's image job now starts the binary once, so such a change fails there, and a release starts the very image it built before it scans, signs or tags it. Copy that library in the same way, or return to `cc`, with an ADR.
- glibc's fixes still wait on distroless.
