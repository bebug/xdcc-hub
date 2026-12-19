import { test, expect } from '@playwright/test';

// Two browser windows (own sessionStorage = own client id) must not influence each other.
test('two windows: results and downloads stay separate', async ({ browser, request }) => {
  const ctx = await browser.newContext();
  const a = await ctx.newPage();
  const b = await ctx.newPage();
  await a.goto('/');
  await b.goto('/');

  const search = async (page, word) => {
    await page.getByRole('searchbox', { name: 'Search' }).fill(word);
    await page.getByRole('button', { name: 'Search' }).click();
  };
  // search at the same time on the same server/channel
  await Promise.all([search(a, 'band'), search(b, 'sintel')]);

  const tableA = a.getByRole('table', { name: 'Search results' });
  const tableB = b.getByRole('table', { name: 'Search results' });
  await expect(tableA.getByRole('row', { name: /Big\.Band/ })).toBeVisible();
  await expect(tableB.getByRole('row', { name: /Sintel/ })).toBeVisible();
  await expect(tableA.getByRole('row', { name: /Sintel/ })).toHaveCount(0);
  await expect(tableB.getByRole('row', { name: /Big\.Band/ })).toHaveCount(0);

  // download in A: only A shows it
  await tableA.getByRole('row', { name: /Big\.Band/ }).getByRole('button', { name: /^Download/ }).click();
  const dlA = a.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dlA).toContainText('done', { timeout: 20_000 });
  await expect(b.getByRole('group', { name: /^Download \d+$/ })).toHaveCount(0);

  // window B must not fetch A's file (404), A may
  const hrefA = await dlA.getByRole('link', { name: /Save file/ }).getAttribute('href');
  expect((await request.get(hrefA)).ok()).toBeTruthy();
  const idB = await b.evaluate(() => sessionStorage.getItem('client-id'));
  const asB = hrefA.replace(/client=[^&]+/, `client=${idB}`);
  expect((await request.get(asB)).status()).toBe(404);

  // reload of A: the download stays visible (same sessionStorage), still not in B
  await a.reload();
  await expect(a.getByRole('group', { name: /^Download \d+$/ })).toHaveCount(1);
  await expect(b.getByRole('group', { name: /^Download \d+$/ })).toHaveCount(0);
  await ctx.close();
});
