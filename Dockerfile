# syntax=docker/dockerfile:1.7
# Inza server: one binary (sync, API, MCP, media, auth, push) and the web
# app's static files, which it serves from WEB_DIR (ABOUT.md, Deployment).
#
#   docker build -t inza-server .
#   docker build --build-arg FEATURES=dev-issuer -t inza-server:dev .   # local dev issuer
#   docker build --build-arg CARGO_BUILD_JOBS=4 ...                      # fewer parallel jobs
#
# The `wasm` and `build` stages run at the same time; each uses
# CARGO_BUILD_JOBS jobs. An empty CARGO_BUILD_JOBS (the default) is unset
# before cargo runs: cargo rejects an empty value.
#
# Railway builds this file. Configuration is in environment variables; see
# crates/server/src/config.rs.

ARG RUST_VERSION=1.99
ARG BUN_VERSION=1

# The Rust core as WASM for the web app (crates/wasm/build-pkg.sh). SQLite
# is compiled to wasm with clang and archived with llvm-ar.
FROM rust:${RUST_VERSION}-bookworm AS wasm
ARG CARGO_BUILD_JOBS=""
RUN apt-get update \
 && apt-get install -y --no-install-recommends clang llvm \
 && rm -rf /var/lib/apt/lists/*
RUN rustup target add wasm32-unknown-unknown
# The same version as the wasm-bindgen crate in Cargo.lock.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    [ -n "$CARGO_BUILD_JOBS" ] || unset CARGO_BUILD_JOBS; \
    cargo install wasm-bindgen-cli --version 0.2.129 --locked
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,id=inza-wasm-target,target=/src/target \
    [ -n "$CARGO_BUILD_JOBS" ] || unset CARGO_BUILD_JOBS; \
    AR_wasm32_unknown_unknown=llvm-ar CC_wasm32_unknown_unknown=clang \
    sh crates/wasm/build-pkg.sh

# The web app: static files in apps/web/dist/client.
FROM oven/bun:${BUN_VERSION} AS web
WORKDIR /src/apps/web
COPY apps/web/package.json apps/web/bun.lock ./
RUN bun install --frozen-lockfile
COPY design-system /src/design-system
COPY apps/web ./
COPY --from=wasm /src/crates/wasm/pkg /src/crates/wasm/pkg
RUN ./node_modules/.bin/wasm-opt -Oz \
      -o /src/crates/wasm/pkg/inza_wasm_bg.wasm /src/crates/wasm/pkg/inza_wasm_bg.wasm \
 && bun run build

FROM rust:${RUST_VERSION}-bookworm AS build
ARG FEATURES=""
ARG CARGO_BUILD_JOBS=""
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    [ -n "$CARGO_BUILD_JOBS" ] || unset CARGO_BUILD_JOBS; \
    cargo build --release --locked -p inza-server ${FEATURES:+--features $FEATURES} \
 && cp target/release/inza-server /inza-server \
 && strip /inza-server

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /inza-server /usr/local/bin/inza-server
COPY --from=web /src/apps/web/dist/client /web
ENV PORT=8080
ENV WEB_DIR=/web
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/inza-server"]
