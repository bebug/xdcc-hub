import { defineConfig } from '@playwright/test';

// E2E against the real Rust server (release binary) + the local IRC testbed (127.0.0.1:6667).
export default defineConfig({
  testDir: './e2e',
  testMatch: '**/*.e2e.js',
  timeout: 30_000,
  workers: 1, // the testbed bots serve only one transfer at a time
  use: { baseURL: 'http://127.0.0.1:8098' },
  webServer: {
    command: 'cargo run --release -- web/e2e/testbed.config.json 127.0.0.1:8098',
    cwd: '..',
    url: 'http://127.0.0.1:8098/api/health',
    reuseExistingServer: false,
    timeout: 240_000
  }
});
