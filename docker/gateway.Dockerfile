# OneCLI gateway — self-host image
# Build context: repo root (run with `docker build -f docker/gateway.Dockerfile .`)

# Keep the Telegram base first for the weekly Alpine update in .github/dependabot.yml.
FROM alpine:3.24@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf AS telegram-base

# ──────────────────────────────────────────────
# Stage 1a: Install cargo-chef
# ──────────────────────────────────────────────
FROM rust:1.97-alpine3.24 AS chef
# clang-dev: pg_query (the database front door's SQL parser) compiles
# PostgreSQL's parser from C and generates its bindings with bindgen, which
# loads libclang from its build script. Build-stage only.
RUN apk add --no-cache musl-dev pkgconfig openssl-dev openssl-libs-static clang-dev \
  && cargo install cargo-chef --version 0.1.78 --locked
# Rust links musl executables statically by default, and a static
# executable cannot load a shared library: bindgen's build script would fail
# to open libclang ("Dynamic loading not supported"). Build scripts cannot be
# given flags of their own on stable Cargo, so the whole build links musl
# dynamically; the runtime image (Alpine, musl itself) provides the C
# runtime. OpenSSL stays statically linked: naming its directories makes
# openssl-sys skip pkg-config (which links anything under /usr dynamically)
# and honour OPENSSL_STATIC.
ENV RUSTFLAGS="-C target-feature=-crt-static" \
    OPENSSL_STATIC=1 \
    OPENSSL_LIB_DIR=/usr/lib \
    OPENSSL_INCLUDE_DIR=/usr/include
WORKDIR /build

# ──────────────────────────────────────────────
# Stage 1b: Prepare dependency recipe
# ──────────────────────────────────────────────
FROM chef AS planner
COPY apps/gateway/ .
RUN cargo chef prepare --recipe-path recipe.json

# ──────────────────────────────────────────────
# Stage 1c: Build Rust gateway
# ──────────────────────────────────────────────
FROM chef AS builder
COPY --from=planner /build/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json
COPY apps/gateway/ .
RUN cargo build --release --locked

# Weekly base scan, rebuild and upstream SHA renewal: docs/telegram-local-bot-api.md.
# Optional Bot API build. The upstream commit pins its TDLib submodule too.
# BuildKit skips these stages for the default gateway target.
FROM telegram-base AS telegram-builder
RUN apk add --no-cache clang cmake g++ git gperf linux-headers make openssl-dev zlib-dev
WORKDIR /src
RUN git init && git remote add origin https://github.com/tdlib/telegram-bot-api.git && \
    git fetch --depth 1 origin 5df614c91dab8662cfbb24a501ec89949fdcfebb && \
    git checkout --detach FETCH_HEAD && git submodule update --init --depth 1
# Enforce OneCLI policy where decoded input files are resolved (including
# nested JSON in multipart uploads), and share only downloaded media by GID.
COPY docker/telegram-downloads.h /src/telegram-bot-api/
COPY docker/telegram.patch /src/
RUN git apply telegram.patch
RUN CXX=clang++ CC=clang cmake -S . -B build -DCMAKE_BUILD_TYPE=Release && \
    cmake --build build --target telegram-bot-api --parallel 3 && \
    strip build/telegram-bot-api

# Separate runtime so the server inherits neither the CA volume nor the
# gateway's health probe. A new named volume copies the directory ownership.
FROM telegram-base AS telegram
RUN apk upgrade --no-cache && apk add --no-cache ca-certificates libstdc++ libssl3 libcrypto3 zlib netcat-openbsd && \
    addgroup -S -g 10001 telegram && adduser -S -u 10001 -G telegram telegram && \
    mkdir -p /var/lib/telegram/downloads && chown -R telegram:telegram /var/lib/telegram
COPY --from=telegram-builder /src/build/telegram-bot-api /usr/local/bin/telegram-bot-api
COPY --from=builder /build/target/release/onecli-gateway /usr/local/bin/onecli-gateway
COPY docker/telegram-supervisor.sh /usr/local/bin/telegram-supervisor
USER telegram
ENTRYPOINT ["/usr/local/bin/onecli-gateway"]
CMD ["launch-telegram"]

# ──────────────────────────────────────────────
# Stage 2: Minimal runtime image
# ──────────────────────────────────────────────
FROM alpine:3.24 AS runner
# Image contents are Apache-2.0, see LICENSE at the repository root.
LABEL org.opencontainers.image.licenses="Apache-2.0"
WORKDIR /app

# libgcc: the unwinder the dynamically linked gateway loads (see the builder).
RUN apk add --no-cache ca-certificates libgcc

# Build version read by the gateway at runtime (empty → gateway falls back to
# its compile-time crate version).
ARG APP_VERSION=""
ENV APP_VERSION=${APP_VERSION}

COPY --from=builder /build/target/release/onecli-gateway /usr/local/bin/onecli-gateway

# Data directory for the persisted CA and gateway state (shared read-only with
# the api service in the compose stack, which serves the CA to install flows).
RUN addgroup -S onecli && adduser -S onecli -G onecli && \
    mkdir -p /app/data && chown onecli:onecli /app/data
VOLUME ["/app/data"]

USER onecli

EXPOSE 10255

# The binary probes its own /healthz — no curl/wget needed in the image.
HEALTHCHECK --interval=10s --timeout=5s --start-period=30s --retries=3 \
  CMD ["onecli-gateway", "--healthcheck"]

# The gateway is PID 1 and handles SIGTERM itself (graceful shutdown).
ENTRYPOINT ["onecli-gateway"]
CMD ["--port", "10255", "--data-dir", "/app/data"]
