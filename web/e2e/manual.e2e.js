import { test, expect } from '@playwright/test';

// Manual download: server + channel + bot + pack number. The bot list is live: the nicks in the channel.
test('pick channel and bot, type the pack, download', async ({ page }) => {
  await page.goto('/');
  await page.getByText('Manual download', { exact: true }).click();
  const form = page.getByRole('form', { name: 'Manual download' });
  await expect(form).toBeVisible();

  await form.getByLabel('Server').selectOption('local');
  await form.getByLabel('Channel').selectOption('#bulk');
  await expect(page.getByRole('status').filter({ hasText: /nicks in #bulk/ })).toBeVisible({ timeout: 15_000 });

  // the nicks of the channel (read from NAMES by the hub) are offered; the bot looks like a bot, so it is listed
  const opts = await page.locator('#manual-bots option').evaluateAll((o) => o.map((x) => x.value));
  expect(opts).toContain('BulkBot');

  const dl = form.getByRole('button', { name: 'Download' });
  await expect(dl).toBeDisabled();
  await form.getByLabel('Bot').fill('BulkBot');
  await form.getByLabel('Pack').fill('abc');
  await expect(dl).toBeDisabled(); // not a number
  await form.getByLabel('Pack').fill('#5');
  await expect(dl).toBeEnabled();
  await dl.click();

  const d = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(d).toContainText(/Bulk\.Item\.005.*\.bin/, { timeout: 20_000 });
  await expect(d).toContainText('done', { timeout: 20_000 });
});

test('a bot from the last search is suggested first, a channel we are not in has no list', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('sintel');
  await page.getByRole('button', { name: 'Search' }).click();
  await expect(page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /Sintel/ })).toBeVisible({ timeout: 25_000 });
  await page.getByText('Manual download', { exact: true }).click();
  const form = page.getByRole('form', { name: 'Manual download' });
  await form.getByLabel('Server').selectOption('local');
  await form.getByLabel('Channel').selectOption('#movies');
  await expect(page.getByRole('status').filter({ hasText: /nicks in #movies/ })).toBeVisible({ timeout: 15_000 });
  const first = await page.locator('#manual-bots option').first().evaluate((o) => ({ v: o.value, l: o.label || o.textContent }));
  expect(first.v).toBe('MovieBot');
  expect(first.l).toMatch(/from your searches/);

  // the unreachable test server: its channel is not joined, so there is no nick list and the form says so
  await form.getByLabel('Server').selectOption('offline');
  await expect(page.getByRole('status').filter({ hasText: /Not in #x|Pick a channel/ })).toBeVisible({ timeout: 15_000 });
});
