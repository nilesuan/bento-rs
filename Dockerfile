# syntax=docker/dockerfile:1@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183

# Every image this file pulls is pinned by digest, so that a build gets the
# images that were reviewed, and the same ones each time (ADR 0030). The tag
# beside a digest says where it came from, for people; the digest decides.
# Dependabot proposes new digests for the `FROM` lines
# (.github/dependabot.yml), in pull requests whose image CI builds. It does
# not read the `# syntax` line above, the BuildKit frontend that reads this
# file: update that digest by hand
# (`docker buildx imagetools inspect docker/dockerfile:1`).

# ---- build ----
# Debian 13 (trixie), like the run stage: the binary needs the glibc it was
# linked against.
FROM rust:1-slim-trixie@sha256:bdf548b9314415469f081d13981d641e7720fb716ca288af2006993cdf8fd819 AS build
# cargo-auditable writes the list of crates compiled into the binary inside
# it, so that a scanner and the image's SBOM see them, not only Debian's
# packages. It has its own layer, before the source, so builds reuse it.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install cargo-auditable --locked --version 0.7.8
WORKDIR /app
COPY . .
# Cache mounts keep what cargo fetches and the compiled dependencies between
# builds. Cargo skips a crate whose files are older than its last build, and
# every build on this machine shares the cache: a checkout with older files,
# such as another worktree or another project built on Bento, would get the
# code of whichever build came before. So every file is touched first. The
# workspace's own crates are rebuilt each time, and dependencies stay
# compiled. `sharing=locked` makes a second build wait for the cache rather
# than build from files touched before the first one finished. The binary is
# copied out of the cache within the same step.
#
# GIT_COMMIT is the commit the image is built from, which the binary
# reports to OpenTelemetry (`vcs.ref.head.revision`) and in Sentry's
# release: `--build-arg GIT_COMMIT=$(git rev-parse HEAD)`, as the workflows
# pass it. Left out, the binary names no commit. It is declared just before
# the build, so that a new commit leaves the layers above cached.
ARG GIT_COMMIT=""
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/app/target,sharing=locked \
    find . -path ./target -prune -o -type f -exec touch {} + \
    && cargo auditable build --release --locked --package server \
    && cp target/release/my-api /usr/local/bin/my-api
# Where file contents go with FILES_STORAGE=local. The runtime image has no
# shell to make it, so it is made here and copied with its owner set, who
# alone may enter it, as where the server makes it.
RUN install -d -m 700 /data/files
# The run stage's base has no libgcc, which the binary needs to unwind a
# panic. It is copied from this stage, with the package's record, so that a
# scanner and the SBOM see it as they see the base's own packages.
RUN mkdir -p /runtime/var/lib/dpkg/status.d \
    && dpkg -L libgcc-s1 | grep '\.so' | xargs cp --parents --no-dereference -t /runtime \
    && dpkg-query --status libgcc-s1 > /runtime/var/lib/dpkg/status.d/libgcc-s1

# ---- run ----
# distroless/base-nossl: glibc, CA certificates and time zones, no OpenSSL,
# no shell, runs as a non-root user. my-api speaks TLS with rustls, so
# OpenSSL would only be something to patch (ADR 0035). Distroless updates
# only its Debian 13 images. How to run it locked down:
# https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/run-the-image.md.
FROM gcr.io/distroless/base-nossl-debian13:nonroot@sha256:a6d287ece9070d33e24682f426e24c95f3ee30ca5a5ffc0826d6be87aba0441b
COPY --from=build /runtime/ /
COPY --from=build /usr/local/bin/my-api /usr/local/bin/my-api
# Owned by the nonroot user (65532), so a volume mounted on /data/files
# starts out writable: `docker run -v my-api-files:/data/files …`.
COPY --from=build --chown=65532:65532 /data /data
# What the project uses, for every container of the image, so that `serve`,
# `work` and `migrate` agree (ADR 0170). A variable wins over it. It is at
# the root, where no volume hides it, as one on /etc/my-api would.
COPY --chmod=444 app.toml /app.toml
# The base's `nonroot` user, said again so that the image stays non-root
# whatever its base, and by number, since Kubernetes can check
# `runAsNonRoot` only against a numeric user.
USER 65532:65532
# On SIGTERM, `my-api serve` answers readiness with 503 for 5 seconds while
# it still serves, so that load balancers stop sending it requests before
# it stops accepting them (APP_SHUTDOWN_DELAY_SECS; 0 outside the image).
ENV APP_CONFIG_FILE=/app.toml \
    APP_HOST=0.0.0.0 \
    APP_PORT=8080 \
    APP_SHUTDOWN_DELAY_SECS=5 \
    LOG_FORMAT=json \
    FILES_LOCAL_DIR=/data/files
EXPOSE 8080
# `my-api` serves the API; `my-api migrate` applies migrations and exits;
# `my-api migrations` lists them, and `my-api routes` the API's routes, and
# change nothing; `my-api work` runs the workers, and answers its probes on
# APP_HEALTH_PORT when that is set; `my-api grant-role`,
# `my-api attach-policy` and `my-api detach-policy` change who may do what,
# `my-api dead-jobs` handles the jobs that died, `my-api set-rollout` sets who a
# feature is on for, `my-api keys` changes the keys that encrypt and sign,
# `my-api users` finds and corrects someone's account, by what it reads from
# standard input (`docker run -i`), and `my-api seed` fills a development
# database, and they exit.
ENTRYPOINT ["/usr/local/bin/my-api"]
