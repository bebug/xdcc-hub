import { test, expect } from '@playwright/test';

// Over plain http://xdcc.local or http://192.168.x.y the browser has no crypto.randomUUID (only secure
// contexts: https/localhost). That used to crash the page ("500 Internal Error"). Simulate it.
test('the page works without crypto.randomUUID (plain http on the LAN)', async ({ page }) => {
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.addInitScript(() => {
    Object.defineProperty(Crypto.prototype, 'randomUUID', { value: undefined, configurable: true });
  });
  expect(await page.evaluate(() => typeof crypto.randomUUID)).toBe('undefined');
  await page.goto('/');
  expect(await page.evaluate(() => typeof crypto.randomUUID)).toBe('undefined');
  await expect(page.getByRole('heading', { name: 'xdcc-hub' })).toBeVisible();
  await expect(page.getByText(/internal error/i)).toHaveCount(0);
  await page.getByRole('searchbox', { name: 'Search' }).fill('holiday');
  await page.getByRole('button', { name: 'Search' }).click();
  await expect(page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /Holiday\.Photo/ })).toBeVisible({ timeout: 15_000 });
  expect(errors).toEqual([]);
});
