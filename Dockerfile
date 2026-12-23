FROM rust:1.100-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
ARG TARGETARCH
# Cargo checks mtimes. A cached binary can be newer than the copied source.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=keenetic-musl-${TARGETARCH},target=/app/target \
    touch src/main.rs && cargo build --release --locked && \
    cp target/release/keenetic-metrics-exporter /

FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5
LABEL org.opencontainers.image.source="https://github.com/bu4ak/keenetic-metrics-exporter" \
      org.opencontainers.image.licenses="MIT"
COPY --from=build /keenetic-metrics-exporter /
COPY LICENSE /LICENSE
ENV LISTEN_ADDR=0.0.0.0:9709
EXPOSE 9709
ENTRYPOINT ["/keenetic-metrics-exporter"]
