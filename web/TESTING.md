# Tests (web/)

- **Vitest** (`npm test`): schnelle Unit-Tests der reinen Logik in `src/lib/` (`*.test.js`): Prozent, Bytes-Format, SSE-Event-Parsing, Download-Store. Kein Browser, kein Server.
- **Playwright** (`npm run test:e2e`): End-to-End im echten Chromium (headless). `playwright.config.js` startet den Rust-Server selbst (`cargo run --release`, Port 8098, Config `e2e/testbed.config.json`). Voraussetzung: lokales IRC-Testbed auf 127.0.0.1:6667 läuft, und `npm run build` wurde ausgeführt (UI wird ins Binary eingebettet).
  - Dateien: `e2e/*.e2e.js` (Endung `.e2e.js`, damit Vitest sie nicht aufnimmt).
  - Locators: `getByRole` mit Name (z.B. `getByRole('button', {name: 'Suchen'})`), Zeilen per `getByRole('row', {name})`. Kein `sleep`; `expect(...).toBeVisible()` / `toContainText()` warten automatisch (Auto-Waiting).
- Einmalig: `npx playwright install chromium`.
