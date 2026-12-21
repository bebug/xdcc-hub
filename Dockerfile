# syntax=docker/dockerfile:1

# ---- 1) web UI (SvelteKit, static) ------------------------------------------------------------
FROM node:22-bookworm-slim AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npx vite build

# ---- 2) the hub (Rust); the UI is embedded into the binary -------------------------------------
# Always runs on the build machine and cross-compiles for the target: no emulator (QEMU) is needed, and arm64 is as fast as x86-64.
FROM --platform=$BUILDPLATFORM rust:1-bookworm AS build
ARG TARGETARCH
RUN case "$TARGETARCH" in \
      amd64) echo x86_64-unknown-linux-gnu > /triple ;; \
      arm64) echo aarch64-unknown-linux-gnu > /triple && dpkg --add-architecture arm64 \
             && apt-get update && apt-get install -y --no-install-recommends gcc-aarch64-linux-gnu libc6-dev-arm64-cross \
             && rm -rf /var/lib/apt/lists/* ;; \
      *) echo "unsupported architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac \
    && rustup target add "$(cat /triple)"
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
WORKDIR /src
# dependencies first: this layer is cached until Cargo.toml/Cargo.lock change
COPY Cargo.toml Cargo.lock ./
RUN T=$(cat /triple) && mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked --target "$T" \
    && rm -rf src "target/$T/release/xdcc-hub" "target/$T/release/deps/xdcc_hub-"* "target/$T/release/.fingerprint/xdcc-hub-"*
COPY src ./src
COPY --from=web /src/web/build ./web/build
# touch: COPY keeps old file times, cargo must not mistake the dummy build for the real one
RUN T=$(cat /triple) && touch src/main.rs && cargo build --release --locked --target "$T" \
    && cp "target/$T/release/xdcc-hub" /xdcc-hub && mkdir /empty

# ---- 3) runtime ---------------------------------------------------------------------------------
FROM debian:bookworm-slim
ARG VERSION=dev
# ties the image to the repository on ghcr.io (package page, permissions)
LABEL org.opencontainers.image.source="https://github.com/bebug/xdcc-hub" \
      org.opencontainers.image.title="xdcc-hub" \
      org.opencontainers.image.description="Search several IRC networks for XDCC packs and download them from a web UI" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.version="$VERSION"
# the hub is a single binary; the health check uses bash's /dev/tcp (no curl needed)
# No RUN steps here on purpose: this stage is built for the target architecture, which may not be runnable on the build
# machine. The user is a plain uid (no passwd entry needed); /data is created with the right owner by COPY.
COPY --from=build --chmod=0755 /xdcc-hub /app/xdcc-hub
COPY --chmod=0644 docker/config.default.json /app/config.default.json
COPY --chmod=0755 docker/entrypoint.sh /app/entrypoint.sh
COPY --from=build --chown=10001:10001 /empty /data
ENV HOME=/data

# config.json, accounts.json (generated nicks and NickServ passwords!) and downloads/ live here. No VOLUME on
# purpose: `docker run` works as it is (nothing is kept after `docker rm`); add `-v xdcc-data:/data` to keep it.
WORKDIR /data
USER 10001:10001
# all addresses: inside a container this is what makes `-p 8741:8741` work (the entrypoint then adds a login)
ENV XDCC_BIND=0.0.0.0:8741
EXPOSE 8741
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["/bin/bash", "-c", "p=${XDCC_BIND##*:}; exec 3<>/dev/tcp/127.0.0.1/${p:-8741}"]
STOPSIGNAL SIGTERM
ENTRYPOINT ["/app/entrypoint.sh"]
