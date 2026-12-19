import { defineConfig } from '@playwright/test';
import fs from 'node:fs';

// second app instance WITH a login (HTTP Basic, password from an environment variable) for auth.e2e.js
const testbed = JSON.parse(fs.readFileSync(new URL('./e2e/testbed.config.json', import.meta.url), 'utf8'));
testbed.download_dir = './target/e2e-auth-downloads';
testbed.web_auth = { user: 'tester', password_env: 'E2E_WEB_PASSWORD' };
for (const s of testbed.servers) s.nick = 'hubauth'; // do not share the IRC nick with the first instance
fs.mkdirSync(new URL('../target', import.meta.url), { recursive: true });

// third instance with the virus scan on (clamd socket of testenv/clamd.sh); scan.e2e.js skips itself without it
const scanCfg = JSON.parse(fs.readFileSync(new URL('./e2e/testbed.config.json', import.meta.url), 'utf8'));
scanCfg.download_dir = './target/e2e-scan-downloads';
scanCfg.download.scan = { enabled: true, clamd: new URL('../testenv/.clamd/clamd.sock', import.meta.url).pathname, max_size_mb: 25 };
for (const s of scanCfg.servers) s.nick = 'hubscan';
fs.writeFileSync(new URL('../target/e2e-scan.config.json', import.meta.url), JSON.stringify(scanCfg, null, 2));
fs.writeFileSync(new URL('../target/e2e-auth.config.json', import.meta.url), JSON.stringify(testbed, null, 2));

// E2E against the real Rust server (release binary) + the local IRC testbed (127.0.0.1:6667).
export default defineConfig({
  testDir: './e2e',
  testMatch: '**/*.e2e.js',
  timeout: 30_000,
  workers: 1, // the testbed bots serve only one transfer at a time
  use: { baseURL: 'http://127.0.0.1:8098' },
  webServer: [
    {
      command: 'cargo run --release -- web/e2e/testbed.config.json 127.0.0.1:8098',
      cwd: '..',
      url: 'http://127.0.0.1:8098/api/health',
      reuseExistingServer: false,
      timeout: 240_000
    },
    {
      command: 'cargo run --release -- target/e2e-auth.config.json 127.0.0.1:8099',
      cwd: '..',
      url: 'http://127.0.0.1:8099/api/health',
      env: { ...process.env, E2E_WEB_PASSWORD: 'correct horse battery' },
      reuseExistingServer: false,
      timeout: 240_000
    },
    {
      command: 'cargo run --release -- target/e2e-scan.config.json 127.0.0.1:8100',
      cwd: '..',
      url: 'http://127.0.0.1:8100/api/health',
      reuseExistingServer: false,
      timeout: 240_000
    }
  ]
});
