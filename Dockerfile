# syntax=docker/dockerfile:1.7
# Inza server: one binary (sync, media, auth, push, web static files).
#
#   docker build -t inza-server .
#   docker build --build-arg FEATURES=dev-issuer -t inza-server:dev .   # local dev issuer
#   docker build --build-arg CARGO_BUILD_JOBS=4 ...                      # fewer parallel jobs
#
# Railway builds this file. Configuration is in environment variables; see
# crates/server/src/config.rs.

ARG RUST_VERSION=1.99

FROM rust:${RUST_VERSION}-bookworm AS build
ARG FEATURES=""
ARG CARGO_BUILD_JOBS=""
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p inza-server ${FEATURES:+--features $FEATURES} \
      ${CARGO_BUILD_JOBS:+-j $CARGO_BUILD_JOBS} \
 && cp target/release/inza-server /inza-server \
 && strip /inza-server

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /inza-server /usr/local/bin/inza-server
ENV PORT=8080
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/inza-server"]
