import { test, expect } from '@playwright/test';

// Braucht den Testbot "QueueBot" in #queue:  XDCC_QUEUE_DELAY=3 python3 xdccbot.py QueueBot '#queue'
test('Bot-Queue: Status "queued" mit Bot-Meldung, dann Download und Datei', async ({ page, request }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Suche' }).fill('queued');
  await page.getByRole('button', { name: 'Suchen' }).click();
  const row = page.getByRole('table', { name: 'Suchergebnisse' }).getByRole('row', { name: /local\/#queue/ });
  await row.getByRole('button', { name: /^Download/ }).click();

  const dl = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dl).toContainText('queued', { timeout: 10_000 });
  await expect(dl).toContainText('position 1');
  await expect(dl.getByRole('button', { name: /^Abbrechen/ })).toBeVisible(); // abbrechbar, auch in der Queue

  await expect(dl).toContainText('done', { timeout: 20_000 });
  await expect(dl).not.toContainText('position 1'); // Notiz verschwindet, sobald Daten fliessen
  const res = await request.get(await dl.getByRole('link', { name: /laden/ }).getAttribute('href'));
  expect(res.ok()).toBeTruthy();
  expect((await res.body()).length).toBe(2_000_000);
});

test('Bot-Queue: Abbrechen während der Wartezeit', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Suche' }).fill('queued');
  await page.getByRole('button', { name: 'Suchen' }).click();
  await page.getByRole('table', { name: 'Suchergebnisse' }).getByRole('row', { name: /local\/#queue/ }).getByRole('button', { name: /^Download/ }).click();
  const dl = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dl).toContainText('queued', { timeout: 10_000 });
  await dl.getByRole('button', { name: /^Abbrechen/ }).click();
  await expect(dl).toContainText('cancelled');
});
