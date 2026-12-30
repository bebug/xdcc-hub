# xdcc-hub 0.1.2

- First Windows x64 build: unzip and run `start.bat` (this computer only, no login, address taken from `config.json`).
- Windows: characters that are not allowed in file names are replaced.
- Removed again: `XDCC_AUTH_METHOD` and `XDCC_AUTH_METHOD_<SERVER_ID>`; set `auth.method` in the config.

# xdcc-hub 0.1.1

- New settings for `docker run -e` (they override `config.json`): `XDCC_MAX_FILE_SIZE_MB`, `XDCC_PASSIVE_IP`,
  `XDCC_AUTH_METHOD` and `XDCC_AUTH_METHOD_<SERVER_ID>`.
- Download speed and ETA are updated once per second and no longer jitter.

# xdcc-hub 0.1.0

First release: a self-hosted XDCC downloader with a web UI, written in Rust (single binary, the UI is embedded).

- **Search** several IRC servers and channels at once (per-channel search command and result pattern), filter and sort the hits.
- **Download** with one click, or **manually** (server, channel, bot from the live nick list, pack number). Live progress, resume, cancel,
  passive DCC, TLS, NickServ with generated throw-away accounts (random nick per server, kept in `accounts.json`).
- **Watch while it downloads:** the player pops up as soon as the first data is there (browser-playable formats; the stream address
  works in VLC/mpv for everything else).
- **IRC log** per server in the UI (masked passwords), clear errors when a server refuses the login.
- Phone friendly UI, optional HTTP Basic login, optional ClamAV scan, mDNS (`xdcc.local`).

## Run it

```bash
docker run -d --name xdcc-hub -p 8741:8741 ghcr.io/bebug/xdcc-hub:0.1.0
docker logs xdcc-hub        # prints the web login (user xdcc, random password)
```

Open `http://<host>:8741`. Keep nicks, config and downloads with `-v xdcc-data:/data`. Without a registry:
`gunzip -c xdcc-hub-0.1.0-image.tar.gz | docker load`, then the same `docker run` with `ghcr.io/bebug/xdcc-hub:0.1.0`.
Compose, ports, DCC, security: see the [README](README.md) and [SECURITY.md](SECURITY.md).

Use at your own risk: what you download is your own responsibility (copyright). MIT license.
