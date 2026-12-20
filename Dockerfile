# syntax=docker/dockerfile:1

# ---- 1) web UI (SvelteKit, static) ------------------------------------------------------------
FROM node:22-bookworm-slim AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npx vite build

# ---- 2) the hub (Rust); the UI is embedded into the binary -------------------------------------
FROM rust:1-bookworm AS build
WORKDIR /src
# dependencies first: this layer is cached until Cargo.toml/Cargo.lock change
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src target/release/xdcc-hub target/release/deps/xdcc_hub-* target/release/.fingerprint/xdcc-hub-*
COPY src ./src
COPY --from=web /src/web/build ./web/build
# touch: COPY keeps old file times, cargo must not mistake the dummy build for the real one
RUN touch src/main.rs && cargo build --release --locked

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
RUN groupadd -g 10001 xdcc && useradd -u 10001 -g 10001 -M -d /data -s /usr/sbin/nologin xdcc \
    && mkdir -p /app /data && chown xdcc:xdcc /data
COPY --from=build /src/target/release/xdcc-hub /app/xdcc-hub
COPY docker/config.default.json /app/config.default.json
COPY docker/entrypoint.sh /app/entrypoint.sh
RUN chmod 0755 /app/entrypoint.sh /app/xdcc-hub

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
