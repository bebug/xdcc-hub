#!/bin/sh
# Tests docker/fix-perms.sh without root: CHOWN is replaced by a recorder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
fail() { echo "FAIL: $1"; exit 1; }
rec="$t/rec"; printf '#!/bin/sh\necho "$*" >> "%s"\n' "$rec" > "$t/chown"; chmod +x "$t/chown"
me=$(id -u)

# new data dir: only the top level
mkdir "$t/d"
: > "$rec"; DATA_DIR="$t/d" XDCC_UID=4242 XDCC_GID=4343 CHOWN="$t/chown" sh "$here/fix-perms.sh"
[ "$(cat "$rec")" = "4242:4343 $t/d" ] || fail "fresh dir: $(cat "$rec")"

# existing files and a downloads dir that already belongs to the target uid: no recursion
mkdir "$t/d/downloads"; : > "$t/d/config.json"; : > "$t/d/accounts.json"
: > "$rec"; DATA_DIR="$t/d" XDCC_UID=$me XDCC_GID=1 CHOWN="$t/chown" sh "$here/fix-perms.sh"
grep -q -- "-R" "$rec" && fail "recursed although downloads/ already has the right owner: $(cat "$rec")"
[ "$(wc -l < "$rec")" = 4 ] || fail "expected data, config, accounts, downloads: $(cat "$rec")"

# downloads owned by somebody else (uid changed): fixed recursively
: > "$rec"; DATA_DIR="$t/d" XDCC_UID=$((me+1)) XDCC_GID=1 CHOWN="$t/chown" sh "$here/fix-perms.sh"
grep -q -- "-R .*downloads" "$rec" || fail "no recursive fix for a foreign downloads/: $(cat "$rec")"
echo "fix-perms ok"
