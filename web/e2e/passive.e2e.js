import { test, expect } from '@playwright/test';

// Braucht den Testbot "PassiveBot" in #passive:  XDCC_PASSIVE=1 python3 xdccbot.py PassiveBot '#passive'
test('Passive DCC: wir lauschen, der Bot verbindet sich, Datei kommt vollständig an', async ({ page, request }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Suche' }).fill('passive');
  await page.getByRole('button', { name: 'Suchen' }).click();
  const row = page.getByRole('table', { name: 'Suchergebnisse' }).getByRole('row', { name: /local\/#passive/ });
  await row.getByRole('button', { name: /^Download/ }).click();

  const dl = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dl).toContainText('done', { timeout: 20_000 });
  const res = await request.get(await dl.getByRole('link', { name: /laden/ }).getAttribute('href'));
  expect(res.ok()).toBeTruthy();
  expect((await res.body()).length).toBe(3_000_000);
});
