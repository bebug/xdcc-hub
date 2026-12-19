import { defineConfig } from '@playwright/test';

// E2E gegen den echten Rust-Server (Release-Binary) + lokales IRC-Testbed (127.0.0.1:6667).
export default defineConfig({
  testDir: './e2e',
  testMatch: '**/*.e2e.js',
  timeout: 30_000,
  workers: 1, // Testbed-Bots bedienen nur einen Transfer gleichzeitig
  use: { baseURL: 'http://127.0.0.1:8098' },
  webServer: {
    command: 'cargo run --release -- web/e2e/testbed.config.json 127.0.0.1:8098',
    cwd: '..',
    url: 'http://127.0.0.1:8098/api/health',
    reuseExistingServer: false,
    timeout: 240_000
  }
});
