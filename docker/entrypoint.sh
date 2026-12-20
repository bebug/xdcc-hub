#!/bin/sh
# Container start. Goal: `docker run -p 8741:8741 <image>` just works, without any file or compose.
#  - the default config is used when /data has none
#  - /data not writable (a bind mount owned by somebody else)? run from /tmp instead and say so
#  - listening on the network without a login? generate one and print it
set -eu

APP_DIR="${APP_DIR:-/app}"
DATA_DIR="${DATA_DIR:-/data}"
BIND="${XDCC_BIND:-0.0.0.0:8741}"

if [ ! -w "$DATA_DIR" ]; then
    FALLBACK="${TMPDIR:-/tmp}/xdcc-data"
    mkdir -p "$FALLBACK"
    echo "xdcc-hub: $DATA_DIR is not writable for uid $(id -u): using $FALLBACK, nothing is kept after the container is removed." >&2
    echo "xdcc-hub: to keep config, nicks and downloads use a named volume (-v xdcc-data:/data) or --user \$(id -u):\$(id -g) with a folder you own." >&2
    DATA_DIR="$FALLBACK"
fi
cd "$DATA_DIR"

if [ ! -f config.json ]; then
    cp "$APP_DIR/config.default.json" config.json
    echo "xdcc-hub: created $DATA_DIR/config.json from the default" >&2
fi

# Without a login everybody who can reach the port can use the app. On a non-loopback address generate one,
# unless the config has web_auth, you gave XDCC_HUB_WEB_PASSWORD, or you switched it off (XDCC_WEB_AUTH=off).
case "$BIND" in
    127.*|localhost:*|\[::1\]:*) loopback=1 ;;
    *) loopback=0 ;;
esac
if [ "$loopback" = 0 ] && [ "${XDCC_WEB_AUTH:-on}" != off ] \
    && [ -z "${XDCC_HUB_WEB_PASSWORD:-}" ] && ! grep -q '"web_auth"' config.json; then
    XDCC_HUB_WEB_PASSWORD=$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')
    export XDCC_HUB_WEB_PASSWORD
    {
        echo "xdcc-hub: ------------------------------------------------------------"
        echo "xdcc-hub: web login  user: ${XDCC_HUB_WEB_USER:-xdcc}   password: $XDCC_HUB_WEB_PASSWORD"
        echo "xdcc-hub: (new on every start; fix it with -e XDCC_HUB_WEB_PASSWORD=..., or turn it off with -e XDCC_WEB_AUTH=off)"
        echo "xdcc-hub: ------------------------------------------------------------"
    } >&2
fi

# relative paths in the config (downloads/, accounts.json) resolve against the data dir
exec "$APP_DIR/xdcc-hub" "$DATA_DIR/config.json" "$BIND"
