FROM rust:1.90-bookworm AS builder
# Use the compiler already installed in this image. rust-toolchain.toml also
# requests developer-only components that are unnecessary for a release build.
ENV RUSTUP_TOOLCHAIN=1.90.0 CARGO_HTTP_MULTIPLEXING=false
ARG CARGO_BUILD_JOBS=2
WORKDIR /app
COPY . .
# Keep compiled dependencies across source changes and interrupted builds.
RUN --mount=type=cache,id=driver-api-release-target,target=/app/target,sharing=locked \
    cargo build --locked --release -p device-api --jobs "$CARGO_BUILD_JOBS" && \
    cp /app/target/release/device-api /app/device-api

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
RUN mkdir -p /var/www/html/assets/reaxium_user_images && chown -R 65532:65532 /var/www/html/assets/reaxium_user_images
RUN mkdir -p /var/www/html/assets/referral_photos && chown -R 65532:65532 /var/www/html/assets/referral_photos
RUN mkdir -p /var/www/html/assets/inspection_photos && chown -R 65532:65532 /var/www/html/assets/inspection_photos
COPY --from=builder /app/device-api /usr/local/bin/device-api
USER 65532:65532
ENV API_BIND=0.0.0.0:8080 ADMIN_BIND=0.0.0.0:9090
EXPOSE 8080 9090
ENTRYPOINT ["device-api"]
