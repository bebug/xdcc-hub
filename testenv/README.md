# Local test bed

A throw-away IRC network with fake XDCC bots, so the app can be developed and tested without real
networks. Everything it downloads or generates goes to `testenv/.ergo/` and `testenv/.logs/`
(git-ignored). Linux only (the setup script downloads the Linux build of Ergo). Needs `bash`, `curl`,
`tar`, `openssl`, `python3`.

```bash
testenv/setup.sh            # once: downloads Ergo (pinned version, sha256-checked), creates instances
testenv/start-testbed.sh    # IRC on 127.0.0.1:6667 (plain) and :6697 (TLS), plus the bots
testenv/start-testbed.sh lan   # same, reachable from other machines (trusted network only, no auth)
testenv/start-testbed.sh stop
python3 testenv/smoke.py    # sanity check: search + DCC download of 4,000,000 bytes
```

## What runs

- **Ergo** (ircd), instance `main`: `127.0.0.1:6667` plain, `127.0.0.1:6697` TLS with a self-signed
  certificate (`.ergo/main/fullchain.pem`, no `CA:TRUE`, so it works as `tls_ca_file`), fakelag off.
- Instance `second` (`:6668`, plain, fakelag on) is started by the ignored live tests in `src/`
  (`cargo test -- --ignored --test-threads=1`); it is not part of `start-testbed.sh`.
- **`xdccbot.py NICK #channel`**: a tiny XDCC bot. Generated files are deterministic and created on the
  fly, nothing big is stored. Search triggers in the channel: `!s`, `!xdccfind`, `@find`, `@search`,
  `!search`. Private: `xdcc send #N` -> DCC SEND.

| Bot | Channel | Purpose |
|---|---|---|
| MovieBot | `#movies` | Big.Buck.Bunny, Sintel, Tears of Steel (12-24 MB) |
| MusicBot | `#music` | Big.Band..., 4 MB files |
| QueueBot | `#queue` | answers "queued, position N" first (`XDCC_QUEUE_DELAY=3`) |
| PassiveBot | `#passive` | offers passive/reverse DCC (`XDCC_PASSIVE=1`) |
| BulkBot | `#bulk` | 80 hits for "bulk" (UI scroll/filter tests) |
| FlakyBot | `#flaky` | cuts the first transfer of a file after 1.5 MB (`XDCC_DROP_AT`); supports RESUME |
| NoResumeBot | `#noresume` | same, but ignores `DCC RESUME` (`XDCC_NORESUME=1`) |
| RiskyBot | `#risky` | executable-looking names (`.mp4.exe`, `.msi`) next to a harmless `.jpg` (security tests) |
| EicarBot | `#eicar` | one file that is the harmless EICAR test virus, one clean file (virus scan tests, see `clamd.sh`) |
| StreamBot | `#stream` | one real 30 s WebM (ffmpeg, `.media/stream.webm`) at 150 kB/s, for `web/e2e/stream.e2e.js` |
| SlowBot | `#slow` | 4 MB at 200 kB/s (~20 s), for cancel tests |

Bot environment variables: `XDCC_RATE` (bytes/s throttle, e.g. for cancel tests), `XDCC_REPLY=notice|private`
(reply mode), `XDCC_QUEUE_DELAY`, `XDCC_PASSIVE=1`, `XDCC_DROP_AT`, `XDCC_NORESUME=1`, `XDCC_DCC_IP` (address offered in DCC SEND, set by `lan`).

## Use it with the app

`web/e2e/testbed.config.json` is a ready-made app config for this test bed (the Playwright tests use it). It sets
`download.allow_private_dcc: true`, because the bots offer DCC on 127.0.0.1, which the app refuses by default:

```bash
cargo run --release -- web/e2e/testbed.config.json 127.0.0.1:8080
```

For TLS use `"port": 6697, "tls": true, "tls_ca_file": "<repo>/testenv/.ergo/main/fullchain.pem"`.
Logs: `testenv/.logs/`.

## Virus scan tests (optional)

`testenv/clamd.sh start` runs a private ClamAV daemon as your user (socket `testenv/.clamd/clamd.sock`,
needs the ClamAV packages and a signature database in `/var/lib/clamav`; no root, the system service need not
run). Then `cargo test -- --ignored --test-threads=1` includes the live scan test and
`npx playwright test e2e/scan.e2e.js` runs against it (the test skips itself when the socket is missing).

## Use the test bed from another computer

`testenv/testbed.lan.config.json` is a complete app config for this test bed (every setting spelled out):
it listens on `0.0.0.0:8080`, announces `xdcc.local` via mDNS, has the login `xdcc` / `xdcc`, and the virus
scan is off. Start the bed, then the app, on the machine that runs the test bed:

```bash
testenv/start-testbed.sh
cargo run --release -- testenv/testbed.lan.config.json
```

On the other computer or the phone (same network) open `http://xdcc.local:8080` (or `http://<ip>:8080` if `.local`
names do not resolve) and sign in with user `xdcc`, password `xdcc`. Downloads land in `target/testbed-downloads`.
The login is a throw-away test credential: do not reuse this file for real networks.
