import { test, expect } from '@playwright/test';
import fs from 'node:fs';
import path from 'node:path';

// Needs SlowBot in #slow (4 MB at 200 kB/s, ~20 s): started by testenv/start-testbed.sh
const cfg = JSON.parse(fs.readFileSync(new URL('./testbed.config.json', import.meta.url), 'utf8'));
// the server runs with the repo root as working directory
const dlDir = path.resolve(new URL('../..', import.meta.url).pathname, cfg.download_dir);
const leftovers = () => (fs.existsSync(dlDir) ? fs.readdirSync(dlDir).filter((f) => f.startsWith('Slow.Test')) : []);

// earlier runs may have left finished files behind (names are never overwritten: "name (1).bin")
test.beforeEach(() => {
  for (const f of leftovers()) fs.rmSync(path.join(dlDir, f), { force: true });
});

async function startSlowDownload(page) {
  await page.getByRole('searchbox', { name: 'Search' }).fill('slow');
  await page.getByRole('button', { name: 'Search' }).click();
  const row = page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /Slow\.Test\.File/ });
  await row.getByRole('button', { name: /^Download/ }).click();
  return page.getByRole('group', { name: /^Download \d+$/ }).first();
}

test('Cancel during a running transfer: stops, removes the .part file, frees the bot for the next download', async ({ page }) => {
  await page.goto('/');
  const dl = await startSlowDownload(page);

  // data is flowing: a .part file exists and the byte counter moves
  await expect.poll(leftovers, { timeout: 15_000 }).toContain('Slow.Test.File.bin.part');
  await expect(dl.getByRole('progressbar')).toBeVisible();
  const size = () => fs.statSync(path.join(dlDir, 'Slow.Test.File.bin.part')).size;
  await expect.poll(size, { timeout: 10_000 }).toBeGreaterThan(100_000);

  await dl.getByRole('button', { name: /^Cancel/ }).click();
  await expect(dl).toContainText('cancelled');
  await expect(dl.getByRole('button', { name: /^Cancel/ })).toHaveCount(0);
  await expect(dl.getByRole('link', { name: /Save file/ })).toHaveCount(0);

  // the partial file is gone and nothing keeps writing
  await expect.poll(leftovers, { timeout: 5_000 }).toEqual([]);
  await page.waitForTimeout(1500);
  expect(leftovers()).toEqual([]);

  // the lock of the bot was released: a second request to the same bot starts right away
  const dl2 = await startSlowDownload(page);
  await expect.poll(leftovers, { timeout: 15_000 }).toContain('Slow.Test.File.bin.part');
  await expect(dl2).not.toContainText('waiting for another download');
  await dl2.getByRole('button', { name: /^Cancel/ }).click();
  await expect(dl2).toContainText('cancelled');
  await expect.poll(leftovers, { timeout: 5_000 }).toEqual([]);
});

test('Cancel via API: unknown -> 404, a second cancel -> 409, other windows cannot cancel', async ({ page, request }) => {
  const h = (id) => ({ 'x-client-id': id });
  expect((await request.post('/api/downloads/99999/cancel', { headers: h('e2e-cancel-a1') })).status()).toBe(404);

  await page.goto('/');
  await startSlowDownload(page);
  const cid = await page.evaluate(() => sessionStorage.getItem(Object.keys(sessionStorage).find((k) => /client/i.test(k))));
  const list = await request.get('/api/downloads', { headers: h(cid) });
  const id = (await list.json()).at(-1).id;

  // another window may not touch it
  expect((await request.post(`/api/downloads/${id}/cancel`, { headers: h('e2e-cancel-other') })).status()).toBe(404);
  expect((await request.post(`/api/downloads/${id}/cancel`, { headers: h(cid) })).status()).toBe(200);
  expect((await request.post(`/api/downloads/${id}/cancel`, { headers: h(cid) })).status()).toBe(409);
  await expect.poll(leftovers, { timeout: 5_000 }).toEqual([]);
});
