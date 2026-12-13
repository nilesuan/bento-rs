#!/bin/bash -eu
# Builds every fuzz target into $OUT, for ClusterFuzzLite (ADR 0062). The
# image's `compile` runs it, with the sanitizer's flags set.
#
# A crate's fuzz targets are in its fuzz/ directory, a cargo-fuzz project
# and a workspace of its own. Each is built with the root's Cargo.lock, so
# that the code under test has the dependencies it ships with.

# Set by the image: where the source is, a directory to build in, and where
# the targets go.
: "${SRC:?}" "${WORK:?}" "${OUT:?}"

cd "$SRC/bento-rs"

# Shared by the crates' builds, so that what they share is built once.
export CARGO_TARGET_DIR="$WORK/target"
release="$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release"

shopt -s nullglob
for fuzz in shared/*/fuzz modules/*/*/fuzz; do
  cp Cargo.lock "$fuzz/Cargo.lock"
  # Debug assertions and overflow checks on, so that a broken one is a
  # crash.
  (cd "$fuzz/.." && cargo fuzz build -O --debug-assertions)
  for target in "$fuzz"/fuzz_targets/*.rs; do
    cp "$release/$(basename "$target" .rs)" "$OUT/"
  done
  # A target's dictionary, named after it: the words its input is made of.
  for dictionary in "$fuzz"/*.dict; do
    cp "$dictionary" "$OUT/"
  done
done

# The built-in policies, as the first inputs of the policy document's
# target: real documents, with conditions and variables.
zip -j -q "$OUT/access_policy_document_seed_corpus.zip" modules/*/domain/policies/*.json
