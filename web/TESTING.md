# Tests (web/)

- **Vitest** (`npm test`): fast unit tests of the pure logic in `src/lib/` (`*.test.js`): percent, byte formatting, SSE event parsing, download/search/status stores, client id. No browser, no server.
- **Playwright** (`npm run test:e2e`): end-to-end in a real Chromium (headless). `playwright.config.js` starts the Rust server itself (`cargo run --release`, port 8098, config `e2e/testbed.config.json`). Prerequisites: the local IRC testbed is running (`testenv/setup.sh` once, then `testenv/start-testbed.sh`; Ergo on 127.0.0.1:6667 plus the bots MovieBot `#movies`, MusicBot `#music`, QueueBot `#queue`, PassiveBot `#passive`, BulkBot `#bulk`, SlowBot `#slow`; see `testenv/README.md`), and `npm run build` has been run (the UI is embedded into the binary).
  - Files: `e2e/*.e2e.js` (the `.e2e.js` suffix keeps Vitest from picking them up).
  - Locators: `getByRole` with a name (e.g. `getByRole('button', {name: 'Search'})`), rows via `getByRole('row', {name})`. No `sleep`; `expect(...).toBeVisible()` / `toContainText()` wait automatically (auto-waiting).
- One-time setup: `npx playwright install chromium`.
