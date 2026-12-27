# The image that ClusterFuzzLite builds the fuzz targets in (ADR 0062):
# OSS-Fuzz's builder for Rust, with cargo-fuzz and the sanitizers. Pinned
# by digest (ADR 0030); Dependabot proposes the next one.
FROM gcr.io/oss-fuzz-base/base-builder-rust:v1@sha256:8a0bf96cbd755ae274d9841aa27c7d2f6fa18e5362e50c9cf304e9d6bc0ca92c

# The image's nightly, 1.91, is older than the workspace's rust-version, so
# this one builds instead: RUSTUP_TOOLCHAIN wins over rust-toolchain.toml.
# A date, so that it never changes under the build. Move it on by hand when
# rust-version passes it, or the build fails. The image's `compile` copies
# the default toolchain's library sources, hence rust-src and the default.
ENV RUSTUP_TOOLCHAIN=nightly-2026-12-10
RUN rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal --component rust-src \
    && rustup default "$RUSTUP_TOOLCHAIN"

COPY . $SRC/bento-rs
WORKDIR $SRC/bento-rs
COPY .clusterfuzzlite/build.sh $SRC/
