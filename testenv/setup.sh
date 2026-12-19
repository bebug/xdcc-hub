#!/usr/bin/env bash
# One-time setup of the local test bed (everything lands in testenv/.ergo, git-ignored):
#   - downloads the Ergo IRC server (pinned version, sha256 checked)
#   - creates two instances:  main   (6667 plain, 6697 TLS with a throw-away certificate)
#                             second (6668 plain; used by the ignored live tests in src/)
# Needs: bash, curl, tar, openssl, python3.   Re-running is safe (existing data is kept).
set -euo pipefail
cd "$(dirname "$0")"

VERSION=2.19.1
case "$(uname -m)" in
  x86_64)          ARCH=x86_64; SHA=c275f2de8e8eb074c38707136392290172400b5b78616cb9f660351527924b47 ;;
  aarch64|arm64)   ARCH=arm64;  SHA=3f68fee0ede09eeeb205a553fe9727b409c686752e1cc2fea34ae2f9d64517fb ;;
  *) echo "unsupported CPU $(uname -m): download Ergo $VERSION by hand into testenv/.ergo/dist" >&2; exit 1 ;;
esac
[ "$(uname -s)" = "Linux" ] || { echo "this script downloads the Linux build of Ergo; on other systems unpack Ergo into testenv/.ergo/dist yourself" >&2; exit 1; }

DIST=.ergo/dist
if [ ! -x "$DIST/ergo" ]; then
  mkdir -p .ergo
  TGZ=".ergo/ergo-$VERSION-$ARCH.tar.gz"
  echo "downloading Ergo $VERSION ($ARCH) ..."
  curl -fsSL -o "$TGZ" "https://github.com/ergochat/ergo/releases/download/v$VERSION/ergo-$VERSION-linux-$ARCH.tar.gz"
  echo "$SHA  $TGZ" | sha256sum -c - >/dev/null || { echo "sha256 mismatch for $TGZ" >&2; rm -f "$TGZ"; exit 1; }
  rm -rf "$DIST" && mkdir -p "$DIST"
  tar xzf "$TGZ" -C "$DIST" --strip-components=1
  rm -f "$TGZ"
fi

make_instance() { # name  plain-port  with-tls(0|1)  fakelag(on|off)
  local name=$1 port=$2 tls=$3 lag=$4 dir=.ergo/$1
  mkdir -p "$dir"
  ln -sfn ../dist/ergo "$dir/ergo"
  ln -sfn ../dist/languages "$dir/languages"
  python3 - "$DIST/default.yaml" "$dir/ircd.yaml" "$port" "$tls" "$lag" <<'PY'
import re, sys
src, dst, port, tls, lag = sys.argv[1:]
s = open(src).read()
s = s.replace('"127.0.0.1:6667":', f'"127.0.0.1:{port}":').replace('"[::1]:6667":', f'"[::1]:{port}":')
if tls == "1":
    s = s.replace('":6697":', '"127.0.0.1:6697":', 1)   # TLS only on loopback unless start-testbed.sh lan
else:                                                     # drop the whole TLS listener block
    s = re.sub(r'        # The standard SSL/TLS port.*?min-tls-version: 1\.2\n', '', s, flags=re.S)
if lag == "off":                                          # fakelag would throttle bulk bot replies
    s = re.sub(r'(fakelag:\n(?:.*\n)*?    enabled: )true', r'\1false', s, count=1)
open(dst, "w").write(s)
PY
  if [ "$tls" = "1" ] && [ ! -f "$dir/fullchain.pem" ]; then
    # CA:FALSE matters: rustls refuses a self-signed *CA* certificate as a server certificate
    openssl req -x509 -newkey ed25519 -nodes -keyout "$dir/privkey.pem" -out "$dir/fullchain.pem" \
      -days 3650 -subj "/CN=localhost" \
      -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" \
      -addext "basicConstraints=critical,CA:FALSE" 2>/dev/null
    chmod 600 "$dir/privkey.pem"
  fi
}
make_instance main   6667 1 off
make_instance second 6668 0 on

echo "ok. Start the test bed with:  testenv/start-testbed.sh"
