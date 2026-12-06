FROM python:3.12-slim-bookworm AS ci-checks
RUN apt-get update && apt-get install -y --no-install-recommends bash util-linux && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY ci_cd ./ci_cd
COPY build-run ./build-run
RUN python3 -m unittest discover -s ci_cd -p 'test_*.py' && touch /ci-checks-passed

FROM rust:1.90-bookworm AS builder
ENV RUSTUP_TOOLCHAIN=1.90.0 CARGO_HTTP_MULTIPLEXING=false
ARG CARGO_BUILD_JOBS=2
WORKDIR /app
COPY --from=ci-checks /ci-checks-passed /ci-checks-passed
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY tests ./tests
RUN --mount=type=cache,id=dispatcher-ci-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=dispatcher-ci-target,target=/app/target,sharing=locked \
    cargo test --locked --jobs "$CARGO_BUILD_JOBS" && \
    cargo build --locked --release --jobs "$CARGO_BUILD_JOBS" && \
    cp target/release/driver-ws-dispacher /app/driver-ws-dispacher

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
COPY --from=builder /app/driver-ws-dispacher /usr/local/bin/driver-ws-dispacher
USER 65532:65532
EXPOSE 8082 8585 5555
ENTRYPOINT ["driver-ws-dispacher"]
