import { test, expect } from '@playwright/test';

// Needs the test bot "QueueBot" in #queue:  XDCC_QUEUE_DELAY=3 python3 xdccbot.py QueueBot '#queue'
test('Bot queue: status "queued" with the bot message, then download and file', async ({ page, request }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('queued');
  await page.getByRole('button', { name: 'Search' }).click();
  const row = page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /local\/#queue/ });
  await row.getByRole('button', { name: /^Download/ }).click();

  const dl = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dl).toContainText('queued', { timeout: 10_000 });
  await expect(dl).toContainText('position 1');
  await expect(dl.getByRole('button', { name: /^Cancel/ })).toBeVisible(); // cancellable, also while queued

  await expect(dl).toContainText('done', { timeout: 20_000 });
  await expect(dl).not.toContainText('position 1'); // the note disappears as soon as data flows
  const res = await request.get(await dl.getByRole('link', { name: /Save file/ }).getAttribute('href'));
  expect(res.ok()).toBeTruthy();
  expect((await res.body()).length).toBe(2_000_000);
});

test('Bot queue: cancel while waiting', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('queued');
  await page.getByRole('button', { name: 'Search' }).click();
  await page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /local\/#queue/ }).getByRole('button', { name: /^Download/ }).click();
  const dl = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dl).toContainText('queued', { timeout: 10_000 });
  await dl.getByRole('button', { name: /^Cancel/ }).click();
  await expect(dl).toContainText('cancelled');
});
