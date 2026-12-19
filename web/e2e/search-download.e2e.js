import { test, expect } from '@playwright/test';

test('Search "big" -> results from #movies and #music -> download -> file', async ({ page, request }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('big');
  await page.getByRole('button', { name: 'Search' }).click();

  const table = page.getByRole('table', { name: 'Search results' });
  await expect(table.getByRole('row', { name: /local\/#movies/ })).toBeVisible();
  await expect(table.getByRole('row', { name: /local\/#music/ })).toBeVisible();

  await table.getByRole('row', { name: /local\/#movies/ }).getByRole('button', { name: /^Download/ }).click();

  const dl = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dl).toContainText('done', { timeout: 20_000 });
  await expect(dl.getByRole('progressbar')).toHaveAttribute('value', '100');

  const link = dl.getByRole('link', { name: /Save file/ });
  const res = await request.get(await link.getAttribute('href'));
  expect(res.ok()).toBeTruthy();
  const body = await res.body();
  expect(body.length).toBeGreaterThan(0);
  expect(Number(res.headers()['content-length'])).toBe(body.length);
});
