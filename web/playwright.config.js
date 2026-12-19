import { defineConfig } from '@playwright/test';
import fs from 'node:fs';

// second app instance WITH a login (HTTP Basic, password from an environment variable) for auth.e2e.js
const testbed = JSON.parse(fs.readFileSync(new URL('./e2e/testbed.config.json', import.meta.url), 'utf8'));
testbed.download_dir = './target/e2e-auth-downloads';
testbed.web_auth = { user: 'tester', password_env: 'E2E_WEB_PASSWORD' };
for (const s of testbed.servers) s.nick = 'hubauth'; // do not share the IRC nick with the first instance
fs.mkdirSync(new URL('../target', import.meta.url), { recursive: true });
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
    }
  ]
});
