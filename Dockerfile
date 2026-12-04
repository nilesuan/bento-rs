# syntax=docker/dockerfile:1

# ---- build ----
# Debian 13 (trixie), like the run stage: the binary needs the glibc it was
# linked against.
FROM rust:1-slim-trixie AS build
WORKDIR /app
COPY . .
# Cache mounts keep the cargo registry and the compiled dependencies between
# builds. Cargo skips a crate whose files are older than its last build, and
# every build on this machine shares the cache: a checkout with older files,
# such as another worktree or another project made from this template, would
# get the code of whichever build came before. So every file is touched
# first. The workspace's own crates are rebuilt each time, and dependencies
# stay compiled. `sharing=locked` makes a second build wait for the cache
# rather than build from files touched before the first one finished. The
# binary is copied out of the cache within the same step.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target,sharing=locked \
    find . -path ./target -prune -o -type f -exec touch {} + \
    && cargo build --release --locked --package server \
    && cp target/release/bento /usr/local/bin/bento
# Where file contents go with FILES_STORAGE=local. The runtime image has no
# shell to make it, so it is made here and copied with its owner set.
RUN mkdir -p /data/files

# ---- run ----
# distroless/cc: glibc and libgcc only, no shell, runs as a non-root user.
# Distroless updates only its Debian 13 images.
FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /usr/local/bin/bento /usr/local/bin/bento
# Owned by the nonroot user (65532), so a volume mounted on /data/files
# starts out writable: `docker run -v bento-files:/data/files …`.
COPY --from=build --chown=65532:65532 /data /data
ENV APP_HOST=0.0.0.0 \
    APP_PORT=8080 \
    LOG_FORMAT=json \
    FILES_LOCAL_DIR=/data/files
EXPOSE 8080
# `bento` serves the API; `bento migrate` applies migrations and exits.
ENTRYPOINT ["/usr/local/bin/bento"]
