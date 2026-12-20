#!/bin/sh
# Runs once as root before the hub starts (the "init-data" service in docker-compose.yml): Docker creates a
# missing ./data as root, and the hub runs as XDCC_UID:XDCC_GID and could not write its config.
# Only the top level is changed, so a large downloads/ folder is not walked on every start; if the folder
# belongs to somebody else (the uid was changed), its content is fixed too.
set -eu
DATA_DIR="${DATA_DIR:-/data}"
U="${XDCC_UID:-1000}"
G="${XDCC_GID:-1000}"
CHOWN="${CHOWN:-chown}"

$CHOWN "$U:$G" "$DATA_DIR"
for f in config.json accounts.json downloads; do
    [ -e "$DATA_DIR/$f" ] || continue
    if [ -d "$DATA_DIR/$f" ] && [ "$(stat -c %u "$DATA_DIR/$f")" != "$U" ]; then
        $CHOWN -R "$U:$G" "$DATA_DIR/$f"
    else
        $CHOWN "$U:$G" "$DATA_DIR/$f"
    fi
done
