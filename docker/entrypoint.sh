#!/bin/sh
# Container start: make sure there is a config in the data volume, then run the hub as PID 1.
set -eu

APP_DIR="${APP_DIR:-/app}"
DATA_DIR="${DATA_DIR:-/data}"
BIND="${XDCC_BIND:-127.0.0.1:8080}"

cd "$DATA_DIR"
if [ ! -f config.json ]; then
    cp "$APP_DIR/config.default.json" config.json
    echo "xdcc-hub: created $DATA_DIR/config.json from the default (edit it, then restart)" >&2
fi

# relative paths in the config (downloads/, accounts.json) resolve against $DATA_DIR
exec "$APP_DIR/xdcc-hub" "$DATA_DIR/config.json" "$BIND"
