#!/bin/sh
# Tests docker/entrypoint.sh without Docker: a stub "xdcc-hub" prints its arguments.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir "$t/app" "$t/data"
printf '{"marker":"default"}\n' > "$t/app/config.default.json"
printf '#!/bin/sh\necho "ARGS: $*"\necho "CWD: $(pwd)"\n' > "$t/app/xdcc-hub"
chmod +x "$t/app/xdcc-hub"

run() { APP_DIR="$t/app" DATA_DIR="$t/data" "$@" sh "$here/entrypoint.sh" 2>"$t/err"; }
fail() { echo "FAIL: $1"; exit 1; }

# 1) first start: the default config is copied, the hub gets config path + bind (default: loopback only)
out=$(run env -u XDCC_BIND)
echo "$out" | grep -q "ARGS: $t/data/config.json 127.0.0.1:8741" || fail "default args: $out"
echo "$out" | grep -q "CWD: $t/data" || fail "must run inside the data dir: $out"
grep -q default "$t/data/config.json" || fail "default config not copied"
grep -q "created" "$t/err" || fail "no notice about the new config"

# 2) an existing config is never overwritten
printf '{"marker":"mine"}\n' > "$t/data/config.json"
run env XDCC_BIND=0.0.0.0:9000 >"$t/out"
grep -q "ARGS: $t/data/config.json 0.0.0.0:9000" "$t/out" || fail "XDCC_BIND ignored: $(cat "$t/out")"
grep -q mine "$t/data/config.json" || fail "existing config overwritten"
[ ! -s "$t/err" ] || fail "unexpected notice: $(cat "$t/err")"
# 3) a data dir the user cannot write to: a clear message and a non-zero exit, no cryptic cp error
chmod 555 "$t/data"
if run env XDCC_BIND=x >"$t/out" 2>"$t/err"; then fail "must refuse a read-only data dir"; fi
grep -q "not writable" "$t/err" || fail "no helpful message: $(cat "$t/err")"
chmod 755 "$t/data"
echo "entrypoint ok"
