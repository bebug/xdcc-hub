import { test, expect } from '@playwright/test';
import fs from 'node:fs';
import path from 'node:path';

// Third app instance (port 8100, see playwright.config.js) with download.scan on. Needs a running
// clamd (testenv/clamd.sh start) and EicarBot (#eicar); skipped without the clamd socket.
const BASE = 'http://127.0.0.1:8100';
const sock = path.resolve(new URL('../../testenv/.clamd/clamd.sock', import.meta.url).pathname);
const dlDir = path.resolve(new URL('../../target/e2e-scan-downloads', import.meta.url).pathname);
test.skip(!fs.existsSync(sock), 'clamd is not running: testenv/clamd.sh start');
test.use({ baseURL: BASE });

async function download(page, query, file) {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill(query);
  await page.getByRole('button', { name: 'Search' }).click();
  const row = page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: new RegExp(file.replaceAll('.', '\\.')) });
  await row.getByRole('button', { name: /^Download/ }).click();
  return page.getByRole('group', { name: /^Download \d+$/ }).first();
}

test('a clean file passes the scan and is marked', async ({ page, request }) => {
  const dl = await download(page, 'clean test', 'Clean.Test.File.txt');
  await expect(dl).toContainText('done', { timeout: 30_000 });
  await expect(dl).toContainText('✓ virus scan: clean');
  const href = await dl.getByRole('link', { name: /Save file/ }).getAttribute('href');
  expect((await request.get(href)).status()).toBe(200);
});

test('the EICAR test virus is detected, the download fails and the file is gone', async ({ page }) => {
  const dl = await download(page, 'eicar', 'Eicar.Test.File.txt');
  await expect(dl).toContainText('failed', { timeout: 30_000 });
  await expect(dl).toContainText(/infected: .*eicar/i);
  await expect(dl.getByRole('link', { name: /Save file/ })).toHaveCount(0);
  const left = fs.existsSync(dlDir) ? fs.readdirSync(dlDir).filter((f) => f.startsWith('Eicar')) : [];
  expect(left).toEqual([]);
});
