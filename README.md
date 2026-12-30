# xdcc-hub

A personal XDCC downloader with a web UI: search across several IRC servers and channels at once,
results are bundled live, and a click starts the download (DCC to the server, then HTTP to your browser).

Backend: Rust (tokio, axum). Frontend: SvelteKit (static build, embedded into the binary with rust-embed).

> Use at your own risk: what you download is your own responsibility (copyright).

## Run with Docker (x86-64 and arm64)

**Just the image** (no compose, no files; it ships a working default config):

```bash
docker run -d --name xdcc-hub -p 8741:8741 ghcr.io/bebug/xdcc-hub:latest
docker logs xdcc-hub                                       # prints the web login (user xdcc, a random password)
```

No registry access? Every release has the image as a file: `gunzip -c xdcc-hub-<version>-image.tar.gz | docker load`.

Open `http://<host>:8741`. The first start creates nicks (random, one per server) and registers them with NickServ; after
`docker rm` the next container starts with new ones, and downloads are gone with it. To keep them add
`-v xdcc-data:/data` (a named volume works for every user; a bind mount needs a folder that belongs to the user the container runs as,
default uid/gid 10001, or pass `--user $(id -u):$(id -g)`; otherwise the image falls back to a temporary directory and says so in the log). To edit the config: `docker cp xdcc-hub:/data/config.json .`,
change it, `docker run ... -v $PWD/config.json:/data/config.json` (or copy it into the volume).

- **Login:** on a network address the container generates a login and prints it. Choose your own with
  `-e XDCC_HUB_WEB_PASSWORD=... [-e XDCC_HUB_WEB_USER=...]`, switch it off with `-e XDCC_WEB_AUTH=off`, or set `web_auth` in the config
  (the file wins). Publish to this machine only with `-p 127.0.0.1:8741:8741`. Another port: `-p 9000:8741`.
- **DCC:** the normal case (the bot sends, the hub connects out) needs nothing. For bots that only offer *passive* DCC the hub listens:
  add `-p 49152-49199:49152-49199` and set `download.passive_ip` to your public address in the config.
- **mDNS** (`xdcc.local`) cannot work inside the default Docker network; use the IP address (or `--network host` on Linux with
  `XDCC_BIND=0.0.0.0:8741` and the `mdns` section of the config).
- **ClamAV** (optional scan): run `clamd` yourself, listening on `127.0.0.1` only (it has no authentication), and point
  `download.scan.clamd` at it.
- The image runs as a normal user, contains the hub binary and the default config (`docker/config.default.json`, the same servers as
  `config.json`), and never the `config.json` of your working copy (`.dockerignore`).

**Keep everything in `./data`** (build it yourself, Compose, host networking). Create the folder first and give it to the
user and group the container runs as (default `1000:1000`; Docker would create a missing folder as root, and the hub could not write there):

```bash
git clone https://github.com/bebug/xdcc-hub.git && cd xdcc-hub
mkdir data && sudo chown 1000:1000 data     # another user: put XDCC_UID/XDCC_GID into .env (cp .env.example .env), `id -u` / `id -g`
docker compose up -d --build                # builds the UI and the binary inside the image (a few minutes the first time)
docker compose logs -f
```

`docker-compose.yml`:

```yaml
services:
  xdcc-hub:
    build: .
    image: xdcc-hub:local
    container_name: xdcc-hub
    restart: unless-stopped
    network_mode: host
    # ./data must exist and belong to this user/group (default 1000:1000, override in .env: XDCC_UID / XDCC_GID):
    #   mkdir data && sudo chown 1000:1000 data
    user: "${XDCC_UID:-1000}:${XDCC_GID:-1000}"
    environment:
      # 127.0.0.1:8741 = this machine only. For other devices use 0.0.0.0:8741 (a login is generated and printed in the log)
      XDCC_BIND: "${XDCC_BIND:-127.0.0.1:8741}"
    volumes:
      - ./data:/data
    stop_grace_period: 20s # the hub says QUIT to every IRC server before it exits
```

`./data` holds `config.json` (created from the default on the first start), `accounts.json` (generated nicks and NickServ passwords:
keep it private) and `downloads/`. It binds `127.0.0.1:8741`; for other devices set `XDCC_BIND=0.0.0.0:8741` in `.env` (a login is
generated and printed in the log). Update: `git pull && docker compose up -d --build`. Without Docker Compose, `docker build -t xdcc-hub .`
gives the same image; then `docker run -d --user 1000:1000 -v "$PWD/data:/data" -p 8741:8741 xdcc-hub:local`.

### Settings via `docker run -e`

These override `config.json`:

| Variable | Meaning |
|---|---|
| `XDCC_MAX_FILE_SIZE_MB` | largest download in MiB (default 20480) |
| `XDCC_PASSIVE_IP` | your public IPv4 for passive DCC; also publish `-p 49152-49199:49152-49199` |
| `XDCC_AUTH_METHOD` | `none` or `nickserv`, for all servers |
| `XDCC_AUTH_METHOD_<SERVER_ID>` | same for one server, e.g. `XDCC_AUTH_METHOD_ABJECTS` |

`nickserv` needs an account: either `auth.auto_register` in the config, a saved one in `accounts.json`, or
`XDCC_HUB_PASS_<SERVER_ID>` for an account registered under the configured nick. Otherwise that server does not log in.

```sh
docker run -d --name xdcc-hub -p 8741:8741 -p 49152-49199:49152-49199 \
  -e XDCC_MAX_FILE_SIZE_MB=51200 -e XDCC_PASSIVE_IP=203.0.113.7 -e XDCC_AUTH_METHOD_ABJECTS=none \
  ghcr.io/bebug/xdcc-hub:latest
```

### Login and reachability

No new switch needed: `-e XDCC_WEB_AUTH=off` turns the login off, and `-p 127.0.0.1:8741:8741` makes the app
reachable from this computer only. Use both together:

```sh
docker run -d --name xdcc-hub -p 127.0.0.1:8741:8741 -e XDCC_WEB_AUTH=off ghcr.io/bebug/xdcc-hub:latest
```

## Windows

Unzip `xdcc-hub-<version>-windows-x64.zip` from the release page and double-click `start.bat`. The shipped config
listens on `127.0.0.1` only, has no login and keeps downloads. Build it with `scripts/build-windows.sh` (needs Docker).

## Build and run

```bash
# 1) Build the frontend first (it is embedded into the binary, so it must exist before the Rust build)
cd web && npm ci && npm run build && cd ..

# 2) Build the Rust binary
cargo build --release

# 3) Create a config (template: config.example.json) and start
cp config.example.json config.json   # adjust: servers, channels, nick, ...
./target/release/xdcc-hub config.json 127.0.0.1:8080
```

Then open `http://127.0.0.1:8080`. By default the server binds to localhost only. There is no
authentication: do not expose it to the network unprotected.

### Use it from a phone on your home network

Add to `config.json`:

```json
"bind": "0.0.0.0:8080",
"mdns": { "name": "xdcc" }
```

The app then listens on all interfaces and announces itself via multicast DNS, so the phone (same
Wi-Fi) can open `http://xdcc.local:8080`. The responder is built in (no avahi or root needed) and
works next to an existing avahi/Bonjour daemon. iPhones/Macs/Linux resolve `.local` names out of the
box; some Android versions do not: use the printed IP address (`http://192.168.x.y:8080`) there.
Port 80 would need privileges, so the URL keeps its port. Without a login anyone on that network can use the app, so either add one (below) or do this only on a
network you trust. The UI is responsive: on phones the
results become cards, the server list folds away, and buttons are finger sized.

### Optional login (HTTP Basic)

```json
"web_auth": { "user": "florian", "password_env": "XDCC_HUB_PASSWORD" }
```

or `"password": "..."` directly in the file. With `password_env` the secret stays out of `config.json`:
start the app with `XDCC_HUB_PASSWORD='...' ./target/release/xdcc-hub config.json`. Browsers (also on the
phone) then ask for user and password once and remember them. It covers the UI, the API, live updates
and file downloads; only `GET /api/health` stays open. Failed logins are delayed (~0.7 s) and logged.
Basic auth sends the password with every request in clear text: it keeps casual visitors out of your
home network, it does not protect against someone who can sniff the traffic (put TLS in front for that).
Without `web_auth` and with a non-local `bind` the app logs a warning at start.

### Manual download

**Manual download** (folded, above the results) is for packs you already know: choose server and channel, pick or
type the bot, enter the pack number (`123` or `#123`), **Download**. The bot list is live: the hub follows
`NAMES`/`JOIN`/`PART`/`QUIT`/`NICK` per channel, so the nicks of the channel are offered (`GET /api/servers/{id}/users?channel=#x`),
bots from your searches and downloads first, bot-like nicks next. The channel only feeds the list: the request
goes to the bot on the chosen server. Not in the channel (banned, not joined yet)? Type the nick. The
**Connections** list is folded on every screen size; its header shows the state as a dot and one line
(`3 servers · 9/10 channels joined`).

### IRC log (finding out why a server refuses you)

In the **Connections** list, **Log** next to a server (or a click on a channel name, which pre-fills the filter) opens
the raw IRC traffic of that server: what the server sent (`«`), what the hub sent (`»`) and the hub's own remarks
(connecting, TLS ok, registered as ..., disconnected: ..., reconnecting in N s). It follows live, can be filtered and
copied, and keeps the last 500 *control* lines (registration, NickServ, notices, numerics, our commands) and the last
500 *channel* lines (talk, joins, quits) per server, so a busy channel cannot push the login out. Passwords, NickServ
`IDENTIFY`/`REGISTER` arguments, channel keys and `OPER`/`PASS`/`AUTHENTICATE` secrets are masked before storing.
Without the UI: `RUST_LOG=xdcc_hub=debug ./xdcc-hub config.json` prints every line (`xdcc_hub::irc`), also masked.
The log is kept in memory only (gone after a restart).

A connection that fails during registration now says why in the error, quoting the server (`ERROR :Closing Link ...`,
`465 banned`, `464 password`, or the last notice before it hung up), and nicks the server rejects as erroneous (432),
unavailable (436/437) or in use (433) move on to the next nick in the list.

### Watching movies while they download

Video results (`mp4`, `m4v`, `webm`, `mkv`, `mov`, `ogv`) have a **▶ Stream** button next to Download. It starts the
download and opens a player popup that begins as soon as the first 512 KiB have arrived. Running and finished
downloads have a **▶ Play** button. `GET /api/downloads/{id}/stream` answers Range requests against the final size and
follows the partial file as it grows, so a seek ahead of the download simply waits for the data. Closing the popup does
not stop the download.

Limits: the **browser** has to understand the file. Chrome/Edge play WebM and MP4 (H.264/AAC), often MKV with those
codecs; Safari prefers MP4/MOV. HEVC/x265 and AC3/DTS audio usually play nowhere in a browser. The popup then says so
and shows the stream address, which VLC or mpv open directly (also while the file is still downloading). MP4 files with
the index at the end start only when most of the file is there. With `download.scan.enabled` the stream starts after
the virus scan. The login (`web_auth`) applies as usual.

### Stopping

Ctrl-C or `SIGTERM` (`systemctl stop`, `docker stop`) shuts the app down in order: no new requests, live
streams end, short requests finish (open connections are closed after 10 s), running downloads stop but
keep their `.part` files (the next start resumes them if the bot allows), every IRC server gets a `QUIT`,
and the mDNS name is withdrawn. A second signal exits immediately.

## Configuration (short version)

`config.example.json` shows all fields. The important ones:

- **Nicks are generated.** Leave `nick` out (or `"auto"`): on the first start every server gets its own random
  nick (`xh` + 6 characters, e.g. `xh4k9d2q`), kept in `accounts.json` together with the NickServ account, and
  `<nick>_` / `<nick>__` as fallbacks. A config without names can be shared or committed (the repo's `config.json`
  is such a file); nobody gets banned for somebody else's nick. An account that is already registered keeps its
  nick. A fixed `nick` (and `alt_nicks`) in the config still wins. With `auto_register`, `register_command` and `email`
  are optional too: defaults are `PRIVMSG NickServ :REGISTER {password} {email}` and `{account}@example.invalid`
  (`{account}`/`{nick}` work in a configured `email`).
- `servers[]`: host, port, nick (optional, see above), `auth` (NickServ with `auto_register` creates a throw-away account
  when needed; the credentials end up in `accounts.json`, chmod 600, never in the repo) and
  `channels[]` with `search.command` (optional, default `!s {query}`; `{query}` is replaced), `search.reply`
  (`channel` | `notice` | `private`) and `result_pattern` (a regex with the groups `pack`, `size`, `name` and optionally `bot`: the nick to request the pack from, for
  channels where a search bot lists the packs of other bots; otherwise the nick that sent the line is used).
  `join_only: true` channels are only joined (some networks require staying in the XDCC channel while
  you search in its chat channel).
  Optional per channel: `search.match_query` (keep only results containing all query words; off by default).
- Joining: `channels[].key` (channel password, `JOIN #chan key`), `perform` (raw IRC lines sent after
  login and before joining, e.g. `"MODE mynick +x"` or `"PRIVMSG HostServ :ON"`; not logged),
  `join_delay_ms` (pause before joining, e.g. until a vHost is active) and `join_retry_secs`
  (default 60, 0 = off: channels that are not joined because of invite-only/ban/registered-only/
  wrong key/kick are re-tried; the UI shows the reason meanwhile).
- `search`: `first_wait_ms`, `idle_ms`, `max_ms`, `max_queued` (live search timing and queue limit;
  the search after the `max_queued`-th is refused immediately with HTTP 429) and `max_results`
  (results kept per search, default 500; the UI shows a notice when the cap is hit).
- `download` safety limits: `allow_private_dcc` (default false: DCC offers pointing to loopback, private,
  link-local or other non-public addresses are refused, so a malicious bot cannot make this host connect
  to your LAN; set true only for the local test bed), `max_file_size_mb` (default 20480; enforced against
  the announced size and while receiving), `dcc_connect_timeout_secs` (20), `dcc_idle_timeout_secs` (60,
  a stalled transfer is aborted), `max_parallel_downloads` (8, further requests get HTTP 429). A download
  never overwrites an existing file: a name clash becomes `name (1).ext`; files that cannot fit on the
  disk (keeping a reserve) are refused.
- `download` resume: `resume` (default true) and `resume_wait_secs` (10). When a transfer breaks (connection
  reset, stall, incomplete), the partial `name.part` is kept; pressing Retry asks the bot with `DCC RESUME`
  and continues at that byte. A bot that does not answer within `resume_wait_secs` gets a normal full
  download instead (the old partial file is discarded). Cancel and hard errors (size limit) delete the
  partial file. Partial files older than `retention_secs` are removed by the cleanup job.
- `download.risky_files` (`"warn"` default | `"block"`): file names with executable types (exe, msi, bat, apk,
  sh ... or a double extension like `film.mp4.exe`) are marked red and need a confirmation in the UI;
  `block` refuses them when the bot offers them. See [`SECURITY.md`](SECURITY.md) for the threat model.
- `search.min_gap_ms` (default 8000): minimum time between two search commands on the same server. Channels ban
  for repeated identical messages ("duplicate"); a search started too early simply waits. `0` turns it off.
- Banned channels (IRC error 474) are not retried every `join_retry_secs`: a retry only repeats the offence.
- NickServ: the register/identify commands are raw IRC lines with `{account}`, `{password}` and `{email}`
  placeholders. The default is `PRIVMSG NickServ :...` (same as `/msg NickServ ...`); `NICKSERV REGISTER {password} {email}`
  (the `/nickserv` alias) or Atheme syntax `PRIVMSG NickServ :REGISTER {account} {password} {email}` work too.
  Every NickServ answer is written to the log (password blanked), so an unknown answer is visible.
- `download.scan` (optional, **off by default**): virus scan of finished downloads with a running ClamAV
  daemon. `{"enabled": true, "clamd": "/var/run/clamav/clamd.ctl"}` (unix socket path, or `host:port`),
  `max_size_mb` (25, matches clamd's default `StreamMaxLength`; raise both for bigger files),
  `timeout_secs` (300), `on_infected` (`delete` default | `quarantine` into `<download_dir>/.quarantine/`),
  `on_error` (`allow` default: keep the file and show "not scanned: reason" | `block`: delete it and fail).
  The file is streamed to clamd (INSTREAM), so clamd needs no access to the download directory. While
  scanning, the download shows "scanning"; clean files get "✓ virus scan: clean". Install with
  `sudo apt install clamav clamav-daemon` and make sure the service runs (`systemctl status clamav-daemon`).
  A signature scanner only finds known malware.
- `download`: `retention_secs` (default 3600: a background job deletes files in `download_dir` that are
  older than this; 0 = keep forever. Treat `download_dir` as an app-owned cache: it only removes regular,
  non-hidden files directly in it, never sub-directories or symlinks; the UI shows "File removed (expired)"),
  `offer_wait_ms` (default 30 min, for bot queues), `passive_ip` and `passive_ports`
  (for passive/reverse DCC: your public IPv4; forward the ports on your router).

TLS to the IRC server: set `"tls": true` (usually port 6697). Certificates are verified against the
public CA list (webpki roots) and the host name. For a private network add `"tls_ca_file": "ca.pem"`
(a PEM CA or server certificate; a self-signed *server* certificate must not carry `CA:TRUE`, e.g.
`openssl req -x509 ... -addext basicConstraints=critical,CA:FALSE`). `"tls_verify": false` accepts any
certificate (invalid, expired, self-signed, wrong host name) for that one server and logs a warning;
use it only for servers you cannot fix. The connection is still encrypted, but not authenticated.

## How it works

- One persistent IRC connection per server (login, optional NickServ, join, reconnect with backoff).
- A search sends the query to all joined channels and streams the bot replies to the browser (SSE).
  Only one search runs per server at a time; replies carry no request id.
- A download asks the bot (`xdcc send #N`), waits in the bot's queue if necessary, receives the file
  via DCC (active or passive) onto the server's disk and then serves it over HTTP with range support.
- Each browser window has its own random client id: searches and downloads of one window are not
  shown to another. This separates windows, it is not authentication.

## Tests

```bash
cargo test                                    # unit and fake-server tests
cargo test -- --ignored --test-threads=1      # live tests, need the local testbed
cd web && npx vitest run                      # frontend logic
cd web && npx playwright test                 # end-to-end in the browser (see web/TESTING.md)
```

The local test bed (Ergo IRC server plus fake XDCC bots) is part of the repo in [`testenv/`](testenv/README.md):
run `testenv/setup.sh` once (downloads Ergo), then `testenv/start-testbed.sh`. Nothing is tested against real networks.

## License

[MIT](LICENSE). Use at your own risk, see the note at the top.

## Releasing (maintainer)

`scripts/release.sh <version>` checks the tree and the version in `Cargo.toml`, runs the tests, builds the image
(`ghcr.io/bebug/xdcc-hub:<version>` and `:latest`), saves it as `dist/xdcc-hub-<version>-image.tar.gz` and tags `v<version>`; `PUSH=1` also
pushes the multi-arch image (amd64 + arm64, cross-compiled, no emulator) and the tag and creates the GitHub release (needs `docker login ghcr.io` and the `gh` CLI). Release notes: `RELEASE_NOTES.md`.
