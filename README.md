# xdcc-hub

Persönlicher XDCC-Downloader mit Web-Oberfläche: Suche über mehrere IRC-Server und Channels,
Treffer live gebündelt, Download per Klick (DCC auf den Server, danach per HTTP in den Browser).

Backend: Rust (tokio, axum). Frontend: SvelteKit (statisch, per rust-embed ins Binary eingebettet).

> Nutzung auf eigene Verantwortung: Was du herunterlädst, liegt in deiner Verantwortung (Urheberrecht).

## Bauen und starten

```bash
# 1) Frontend bauen (muss VOR dem Rust-Build existieren, weil es ins Binary eingebettet wird)
cd web && npm ci && npm run build && cd ..

# 2) Rust bauen
cargo build --release

# 3) Config anlegen (Vorlage: config.example.json) und starten
cp config.example.json config.json   # anpassen: Server, Channels, Nick, ...
./target/release/xdcc-hub config.json 127.0.0.1:8080
```

Dann `http://127.0.0.1:8080` öffnen. Standard-Bind ist nur localhost. Die App hat keine
Authentifizierung: nicht ungeschützt ins Netz stellen.

## Konfiguration (Kurzfassung)

`config.example.json` zeigt alle Felder. Wichtig:

- `servers[]`: Host, Port, Nick, `auth` (NickServ mit `auto_register` legt bei Bedarf einen
  Wegwerf-Account an; Zugangsdaten landen in `accounts.json`, chmod 600, nicht im Repo),
  `channels[]` mit `search.command` (`{query}` wird ersetzt), `search.reply`
  (`channel` | `notice` | `private`) und `result_pattern` (Regex mit `pack`, `size`, `name`).
- `search`: `first_wait_ms`, `idle_ms`, `max_ms`, `max_queued` (Live-Suche und Warteschlange).
- `download`: `offer_wait_ms` (Standard 30 min, Bot-Queues), `passive_ip` und `passive_ports`
  (für Passive/Reverse DCC: deine öffentliche IPv4, Ports im Router weiterleiten).

TLS zum IRC-Server ist noch nicht umgesetzt (`"tls": true` hat noch keine Wirkung).

## Tests

```bash
cargo test                                    # Unit- und Fake-Server-Tests
cargo test -- --ignored --test-threads=1      # Live-Tests, brauchen das lokale Testbed
cd web && npx vitest run                      # Frontend-Logik
cd web && npx playwright test                 # E2E im Browser (siehe web/TESTING.md)
```

Das lokale Testbed (Ergo-IRC-Server und Test-Bots) liegt ausserhalb des Repos; Aufbau und Befehle
stehen in `PROJECT.md`.

## Projektstand

Architektur, Entscheidungen, Roadmap und Lauf-Log: [`PROJECT.md`](PROJECT.md).
