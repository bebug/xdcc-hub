#!/bin/sh
# Builds dist/xdcc-hub-<version>-windows-x64.zip (exe + local-only config without login). Needs docker and python3.
set -eu
cd "$(dirname "$0")/.."
V=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
OUT=dist/win
rm -rf "$OUT"
docker build -f docker/Dockerfile.windows --output "type=local,dest=$OUT" .
python3 - "$V" "$OUT/xdcc-hub.exe" <<'PY'
import json, sys, zipfile
version, exe = sys.argv[1:]
cfg = json.load(open('docker/config.default.json'))
cfg['bind'] = '127.0.0.1:8741'          # this computer only, so no login is needed
cfg.pop('mdns', None)
cfg['download']['retention_secs'] = 0   # a desktop user expects downloads to stay
crlf = lambda s: s.replace('\r\n', '\n').replace('\n', '\r\n')
name = f'xdcc-hub-{version}-windows-x64'
with zipfile.ZipFile(f'dist/{name}.zip', 'w', zipfile.ZIP_DEFLATED) as z:
    z.write(exe, f'{name}/xdcc-hub.exe')
    z.writestr(f'{name}/config.json', crlf(json.dumps(cfg, indent=2) + '\n'))
    for f in ('start.bat', 'README.txt'):
        z.writestr(f'{name}/{f}', crlf(open(f'windows/{f}').read()))
    z.write('LICENSE', f'{name}/LICENSE.txt')
print(f'dist/{name}.zip')
PY
