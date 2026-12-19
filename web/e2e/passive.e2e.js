import { test, expect } from '@playwright/test';

// Needs the test bot "PassiveBot" in #passive:  XDCC_PASSIVE=1 python3 xdccbot.py PassiveBot '#passive'
test('Passive DCC: we listen, the bot connects, the file arrives completely', async ({ page, request }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('passive');
  await page.getByRole('button', { name: 'Search' }).click();
  const row = page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /local\/#passive/ });
  await row.getByRole('button', { name: /^Download/ }).click();

  const dl = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dl).toContainText('done', { timeout: 20_000 });
  const res = await request.get(await dl.getByRole('link', { name: /Save file/ }).getAttribute('href'));
  expect(res.ok()).toBeTruthy();
  expect((await res.body()).length).toBe(3_000_000);
});
