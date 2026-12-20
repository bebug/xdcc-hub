#!/bin/sh
# Container start: make sure there is a config in the data volume, then run the hub as PID 1.
set -eu

APP_DIR="${APP_DIR:-/app}"
DATA_DIR="${DATA_DIR:-/data}"
BIND="${XDCC_BIND:-127.0.0.1:8741}"

cd "$DATA_DIR"
if [ ! -w . ]; then
    echo "xdcc-hub: $DATA_DIR is not writable for uid $(id -u). Set XDCC_UID/XDCC_GID in .env to your user (id -u / id -g) and run: docker compose up -d" >&2
    exit 1
fi
if [ ! -f config.json ]; then
    cp "$APP_DIR/config.default.json" config.json
    echo "xdcc-hub: created $DATA_DIR/config.json from the default (edit it, then restart)" >&2
fi

# relative paths in the config (downloads/, accounts.json) resolve against $DATA_DIR
exec "$APP_DIR/xdcc-hub" "$DATA_DIR/config.json" "$BIND"
