# syntax=docker/dockerfile:1

# ---- build ----
FROM rust:1-slim-bookworm AS build
WORKDIR /app
COPY . .
# Cache mounts keep the cargo registry and target directory between builds.
# The binary is copied out of the cache within the same step.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo build --release --locked --package server \
    && cp target/release/bento /usr/local/bin/bento

# ---- run ----
# distroless/cc: glibc and libgcc only, no shell, runs as a non-root user.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /usr/local/bin/bento /usr/local/bin/bento
ENV APP_HOST=0.0.0.0 \
    APP_PORT=8080 \
    LOG_FORMAT=json
EXPOSE 8080
# `bento` serves the API; `bento migrate` applies migrations and exits.
ENTRYPOINT ["/usr/local/bin/bento"]
