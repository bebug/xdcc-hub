#!/bin/sh
# Tests docker/entrypoint.sh without Docker: a stub "xdcc-hub" prints its arguments and the login variable.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d)
trap 'chmod -R u+w "$t" 2>/dev/null; rm -rf "$t"' EXIT
mkdir "$t/app" "$t/data" "$t/tmp"
printf '{"marker":"default"}\n' > "$t/app/config.default.json"
printf '#!/bin/sh\necho "ARGS: $*"\necho "CWD: $(pwd)"\necho "PW: ${XDCC_HUB_WEB_PASSWORD:-}"\n' > "$t/app/xdcc-hub"
chmod +x "$t/app/xdcc-hub"

# run [VAR=value ...]: a clean environment apart from the paths
run() { env -u XDCC_BIND -u XDCC_WEB_AUTH -u XDCC_HUB_WEB_PASSWORD -u XDCC_HUB_WEB_USER APP_DIR="$t/app" DATA_DIR="${DATA:-$t/data}" TMPDIR="$t/tmp" "$@" sh "$here/entrypoint.sh" 2>"$t/err"; }
fail() { echo "FAIL: $1"; exit 1; }

# 1) first start, nothing configured: default config copied; it listens on all addresses (so -p works) and
#    therefore gets a generated login that is printed
out=$(run)
echo "$out" | grep -q "ARGS: $t/data/config.json 0.0.0.0:8741" || fail "default args: $out"
echo "$out" | grep -q "CWD: $t/data" || fail "must run inside the data dir: $out"
grep -q default "$t/data/config.json" || fail "default config not copied"
grep -q "created" "$t/err" || fail "no notice about the new config"
pw=$(echo "$out" | sed -n 's/^PW: //p')
[ "${#pw}" -ge 20 ] || fail "no generated password: '$pw'"
grep -q "password: $pw" "$t/err" || fail "the password is not printed in the log"
out2=$(run); pw2=$(echo "$out2" | sed -n 's/^PW: //p')
[ "$pw" != "$pw2" ] || fail "the password must differ between starts"

# 2) an existing config is never overwritten; XDCC_BIND is used
printf '{"marker":"mine"}\n' > "$t/data/config.json"
out=$(run XDCC_BIND=127.0.0.1:9000)
echo "$out" | grep -q "ARGS: $t/data/config.json 127.0.0.1:9000" || fail "XDCC_BIND ignored: $out"
grep -q mine "$t/data/config.json" || fail "existing config overwritten"

# 3) login rules
[ -z "$(echo "$out" | sed -n 's/^PW: //p')" ] || fail "loopback needs no login"
out=$(run XDCC_BIND=0.0.0.0:1 XDCC_WEB_AUTH=off); [ -z "$(echo "$out" | sed -n 's/^PW: //p')" ] || fail "XDCC_WEB_AUTH=off ignored"
out=$(run XDCC_BIND=0.0.0.0:1 XDCC_HUB_WEB_PASSWORD=chosen); echo "$out" | grep -q "^PW: chosen$" || fail "own password replaced: $out"
grep -q chosen "$t/err" && fail "an own password must not be printed"
printf '{"web_auth":{"user":"u","password":"p"}}\n' > "$t/data/config.json"
out=$(run XDCC_BIND=0.0.0.0:1); [ -z "$(echo "$out" | sed -n 's/^PW: //p')" ] || fail "config web_auth must win"
printf '{"marker":"mine"}\n' > "$t/data/config.json"

# 4) a data dir that is not writable (bind mount of somebody else's folder): it still runs, from /tmp, with a warning
mkdir "$t/ro"; chmod 555 "$t/ro"
out=$(DATA="$t/ro" run XDCC_BIND=127.0.0.1:1)
echo "$out" | grep -q "ARGS: $t/tmp/xdcc-data/config.json" || fail "no fallback dir: $out"
grep -q "not writable" "$t/err" || fail "no warning: $(cat "$t/err")"
[ -f "$t/tmp/xdcc-data/config.json" ] || fail "no config in the fallback"
echo "entrypoint ok"
