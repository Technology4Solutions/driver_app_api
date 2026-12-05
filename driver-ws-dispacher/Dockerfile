FROM rust:1.90-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --locked --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=builder /app/target/release/driver-ws-dispacher /usr/local/bin/driver-ws-dispacher
USER 65532:65532
EXPOSE 8080 8585 5555
ENTRYPOINT ["driver-ws-dispacher"]
