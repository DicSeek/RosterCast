# syntax=docker/dockerfile:1

FROM rust:1-alpine AS builder
RUN apk add --no-cache musl-dev
WORKDIR /src

# Copy Cargo manifests and stub the Tauri desktop crate so `--locked` resolves the
# workspace without requiring GTK/WebKitGTK or frontend assets.
COPY Cargo.toml Cargo.lock config.example.toml ./
COPY crates/router-core ./crates/router-core
COPY apps/router-cli ./apps/router-cli
COPY apps/router-desktop/src-tauri/Cargo.toml ./apps/router-desktop/src-tauri/Cargo.toml
RUN mkdir -p apps/router-desktop/src-tauri/src \
    && printf 'pub fn _stub() {}\n' > apps/router-desktop/src-tauri/src/lib.rs \
    && printf 'fn main() {}\n' > apps/router-desktop/src-tauri/src/main.rs

RUN TARGET=$(rustc -vV | awk '/^host:/ {print $2}') \
    && RUSTFLAGS="-C target-feature=+crt-static" cargo build --release --locked -p router-cli --target "$TARGET" \
    && strip "target/$TARGET/release/model-router-cli" \
    && cp "target/$TARGET/release/model-router-cli" /tmp/model-router-cli

FROM alpine:3.21
RUN apk add --no-cache ca-certificates \
    && addgroup -g 10001 -S rostercast \
    && adduser -u 10001 -S -G rostercast -H rostercast \
    && mkdir -p /config /data \
    && chown -R rostercast:rostercast /config /data

COPY --from=builder /tmp/model-router-cli /usr/local/bin/model-router-cli

USER rostercast:rostercast
WORKDIR /data

ENV ROUTER_CONFIG=/config/config.toml \
    ROUTER_DATA_DIR=/data \
    ROUTER_LISTEN=0.0.0.0:8787 \
    ROUTER_ALLOW_NON_LOOPBACK=true

EXPOSE 8787
VOLUME ["/config", "/data"]

HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD sh -c 'PORT="${ROUTER_LISTEN##*:}"; wget -qO- "http://127.0.0.1:${PORT:-8787}/health" >/dev/null 2>&1 || exit 1'

ENTRYPOINT ["/usr/local/bin/model-router-cli"]
CMD ["serve"]
