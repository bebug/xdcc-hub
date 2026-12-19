import { test, expect } from '@playwright/test';

// Zwei Browser-Fenster (eigene sessionStorage = eigene client-id) dürfen sich nicht beeinflussen.
test('zwei Fenster: Treffer und Downloads bleiben getrennt', async ({ browser, request }) => {
  const ctx = await browser.newContext();
  const a = await ctx.newPage();
  const b = await ctx.newPage();
  await a.goto('/');
  await b.goto('/');

  const search = async (page, word) => {
    await page.getByRole('searchbox', { name: 'Suche' }).fill(word);
    await page.getByRole('button', { name: 'Suchen' }).click();
  };
  // gleichzeitig suchen, auf demselben Server/Channel
  await Promise.all([search(a, 'band'), search(b, 'sintel')]);

  const tableA = a.getByRole('table', { name: 'Suchergebnisse' });
  const tableB = b.getByRole('table', { name: 'Suchergebnisse' });
  await expect(tableA.getByRole('row', { name: /Big\.Band/ })).toBeVisible();
  await expect(tableB.getByRole('row', { name: /Sintel/ })).toBeVisible();
  await expect(tableA.getByRole('row', { name: /Sintel/ })).toHaveCount(0);
  await expect(tableB.getByRole('row', { name: /Big\.Band/ })).toHaveCount(0);

  // Download in A: nur A zeigt ihn
  await tableA.getByRole('row', { name: /Big\.Band/ }).getByRole('button', { name: /^Download/ }).click();
  const dlA = a.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dlA).toContainText('done', { timeout: 20_000 });
  await expect(b.getByRole('group', { name: /^Download \d+$/ })).toHaveCount(0);

  // Fenster B darf die Datei von A nicht abrufen (404), A schon
  const hrefA = await dlA.getByRole('link', { name: /laden/ }).getAttribute('href');
  expect((await request.get(hrefA)).ok()).toBeTruthy();
  const idB = await b.evaluate(() => sessionStorage.getItem('client-id'));
  const asB = hrefA.replace(/client=[^&]+/, `client=${idB}`);
  expect((await request.get(asB)).status()).toBe(404);

  // Reload von A: der Download bleibt sichtbar (gleiche sessionStorage), in B weiterhin nicht
  await a.reload();
  await expect(a.getByRole('group', { name: /^Download \d+$/ })).toHaveCount(1);
  await expect(b.getByRole('group', { name: /^Download \d+$/ })).toHaveCount(0);
  await ctx.close();
});
