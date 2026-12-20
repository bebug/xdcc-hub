# Security notes

xdcc-hub is a personal tool for a trusted home network. This file explains what it protects against,
what it deliberately does not, and how to run it sensibly.

## Threat model

- **XDCC bots and the people behind them are untrusted.** Everything a bot or an IRC server sends
  (file names, sizes, DCC offers, search results) is treated as hostile input.
- **Other devices on your LAN are trusted.** Unless you configure `web_auth`, there is no login: with
  `"bind": "0.0.0.0:8080"` (needed for phone access) everybody who can reach the port can search, download
  and fetch files. Do not expose the port to the Internet and do not run it on a shared or guest network.
- **The files you download are your responsibility.** The app does not scan content.

## What the app does about untrusted bots

| Risk | Protection |
|---|---|
| A bot offers a DCC connection to `127.0.0.1`, your router, or a cloud metadata address (SSRF) | Offers to loopback, private, link-local, CGNAT, multicast, reserved and mapped-IPv6 addresses are refused before any connection (`download.allow_private_dcc`, default `false`; only the local test bed sets it to `true`). |
| Endless or huge transfers, stalled bots, full disk | `max_file_size_mb` (checked against the announced size and while receiving), `dcc_connect_timeout_secs`, `dcc_idle_timeout_secs`, a free-space check with reserve, `max_parallel_downloads` (HTTP 429 beyond it). |
| A bot overwrites or replaces your files | Files are created exclusively and published without replacing anything; name clashes become `name (1).ext`. |
| Path tricks in file names (`../`, `\`), invisible/bidi characters (`evil\u202Egpj.exe`), reserved Windows names, overlong names | `sanitize_filename` keeps only the base name, strips control and invisible/format characters, drops trailing dots/spaces, prefixes reserved names and caps the length (255 bytes including `.part` and counter). |
| Command injection into IRC through a search query or bot nick | CR, LF and NUL are rejected by the API and removed by the IRC serializer, so one message is always one line. |
| Executables disguised as media (`film.mp4.exe`) | File names with executable types or media-looking double extensions are flagged in the results (red) and the UI asks before downloading. `download.risky_files = "block"` refuses such offers outright. Files are never created executable (mode 0644). |
| Browser-side tricks | Every response carries `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY` and a Content-Security-Policy that only allows the app's own scripts, styles and connections. File downloads are `application/octet-stream` attachments with an ASCII-safe `Content-Disposition` (plus RFC 5987 UTF-8 name). |
| Known malware in a download | Optional ClamAV scan of every finished file (`download.scan.enabled`, off by default): infected files are deleted or quarantined and the download fails; clean files are marked. |
| Streaming while downloading | `GET /api/downloads/{id}/stream` has the same login and owner checks as the file download, serves only video containers (415 otherwise), is `inline` with `nosniff`, and waits for the virus scan when `download.scan.enabled`. |
| IRC log | `GET /api/servers/{id}/log` shows the last lines of IRC traffic (in memory, behind the same login). Passwords, service commands (`IDENTIFY`, `REGISTER`, ...), channel keys and `PASS`/`OPER`/`AUTHENTICATE` secrets are masked (`irclog::redact`, tested); the lines of other people in channels are shown as they came. |
| Container image | The image listens on all addresses (needed for `-p`). Unless `web_auth` is configured or `XDCC_HUB_WEB_PASSWORD` is set, the entrypoint generates a login and prints it to the container log (`XDCC_WEB_AUTH=off` disables it). The process runs as uid 10001, not root; `/api/health` stays open for health checks. |
| Stale files | The cleanup job deletes files in `download_dir` after `retention_secs` (default 1 hour). |

## Recommendations

- Set `web_auth` (HTTP Basic) as soon as `bind` is not `127.0.0.1`; prefer `password_env` over a password in the file.
  Basic auth is not encrypted: it stops casual access, not someone who can sniff your network traffic.
- Keep `bind` at `127.0.0.1:8080` unless you need other devices; use `0.0.0.0` only in a network you trust.
- Give `download_dir` its own directory: the cleanup job deletes old regular files in it.
- Mount the download directory `noexec` if you can, and open downloaded files in a sandbox or VM.
- Keep `risky_files` at `warn` (or `block` for a stricter setup) and `allow_private_dcc` at `false`.
- Use `tls: true` for IRC servers. `tls_verify: false` (for servers with invalid certificates) still
  encrypts but no longer authenticates the server; use it only per server and only if you must.
- `accounts.json` (NickServ credentials the app generates) is created with mode 0600; keep it out of
  backups and out of git (it is in `.gitignore`).
- Passive DCC: forward only the small port range you configure in `passive_ports`.

## Known limits (not implemented)

- **Authentication is optional and basic** (`web_auth`): one shared user, no sessions, no rate limiting beyond
  a ~0.7 s delay per failed attempt, password in clear text on the wire (no TLS in the app itself).
- **No Host-header check:** a DNS-rebinding attack from a web page in your browser is only stopped when
  `web_auth` is on (the browser does not send your credentials to the attacker's name).
- **Virus scanning is optional and signature based** (`download.scan`, ClamAV): it finds known malware only,
  skips files above `scan.max_size_mb` and, with the default `on_error: allow`, keeps files it could not scan
  (marked "not scanned"). The executable warning is based on the file name only; archives and documents can
  be malicious as well.
- **DCC transfers are not encrypted** (SDCC is not supported); IRC traffic is encrypted with `tls: true`.
- The passive DCC listener accepts one connection from any address within the accept window; it does not
  check that the peer is the bot.
- mDNS (`mdns.name`) announces the host on the local network.
- The window separation (client id per browser tab) hides other windows' results and downloads; it is not
  access control.

## Reporting

This is a private project; if you find a problem, open an issue in the repository.
