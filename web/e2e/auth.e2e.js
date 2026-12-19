import { test, expect } from '@playwright/test';

// Second app instance (port 8099, see playwright.config.js) with web_auth: user "tester",
// password from the environment variable E2E_WEB_PASSWORD. Needs BulkBot (#bulk).
const BASE = 'http://127.0.0.1:8099';
const PASSWORD = 'correct horse battery';

test.describe('without credentials', () => {
  test('everything except /api/health answers 401 with a Basic challenge', async ({ request }) => {
    for (const p of ['/', '/api/downloads', '/api/status', '/api/events', '/api/downloads/1/file']) {
      const r = await request.get(BASE + p, { headers: { 'x-client-id': 'auth-e2e-anon' } });
      expect(r.status(), p).toBe(401);
      expect(r.headers()['www-authenticate']).toMatch(/^Basic realm=/);
      expect(r.headers()['x-content-type-options']).toBe('nosniff'); // the 401 is hardened too
    }
    const ok = await request.get(BASE + '/api/health');
    expect(ok.status()).toBe(200);
  });

  test('a POST cannot start a download without login', async ({ request }) => {
    const r = await request.post(BASE + '/api/downloads', {
      headers: { 'x-client-id': 'auth-e2e-anon' },
      data: { server: 'local', bot: 'BulkBot', pack: 1 }
    });
    expect(r.status()).toBe(401);
  });

  test('wrong password or wrong user is refused', async ({ browser }) => {
    for (const creds of [{ username: 'tester', password: 'wrong' }, { username: 'admin', password: PASSWORD }]) {
      const ctx = await browser.newContext({ httpCredentials: creds, baseURL: BASE });
      const r = await ctx.request.get('/api/downloads', { headers: { 'x-client-id': 'auth-e2e-bad' } });
      expect(r.status(), JSON.stringify(creds)).toBe(401);
      await ctx.close();
    }
  });
});

test('with the right credentials the whole app works: UI, live search (SSE), download, file', async ({ browser }) => {
  const ctx = await browser.newContext({ httpCredentials: { username: 'tester', password: PASSWORD }, baseURL: BASE });
  const page = await ctx.newPage();
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'xdcc-hub' })).toBeVisible();
  await page.getByRole('searchbox', { name: 'Search' }).fill('bulk');
  await page.getByRole('button', { name: 'Search' }).click();
  await expect(page.getByRole('status').filter({ hasText: 'results' })).toContainText('Search finished: 80 results', { timeout: 25_000 });
  const row = page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /Bulk\.Item\.003/ });
  await row.getByRole('button', { name: /^Download/ }).click();
  const dl = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dl).toContainText('done', { timeout: 20_000 });
  const href = await dl.getByRole('link', { name: /Save file/ }).getAttribute('href');
  const file = await ctx.request.get(href);
  expect(file.status()).toBe(200);
  expect((await file.body()).length).toBe(100_000);
  await ctx.close();
});
