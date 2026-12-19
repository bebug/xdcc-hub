import { test, expect } from '@playwright/test';

// Erzeugt Design-Screenshots nach web/screens/ (gitignored). Kein visueller Vergleich.
const step = process.env.SHOT_STEP || '1';

for (const scheme of ['dark', 'light']) {
  test(`Screenshot Schritt ${step} (${scheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await page.goto('/');
    await page.getByRole('searchbox', { name: 'Suche' }).fill('big');
    await page.getByRole('button', { name: 'Suchen' }).click();
    await expect(page.getByRole('table', { name: 'Suchergebnisse' })).toBeVisible();
    await page.getByRole('row', { name: /local\/#movies/ }).getByRole('button', { name: /^Download/ }).click();
    await expect(page.getByRole('group', { name: /^Download \d+$/ }).first()).toContainText('done', { timeout: 20_000 });
    await page.screenshot({ path: `screens/step${step}-${scheme}.png`, fullPage: true });
  });
}

test('Taste "/" fokussiert die Suche', async ({ page }) => {
  await page.goto('/');
  // erst nach Hydration reagiert der Handler -> Retry bis fokussiert
  await expect(async () => {
    await page.keyboard.press('/');
    await expect(page.getByRole('searchbox', { name: 'Suche' })).toBeFocused({ timeout: 500 });
  }).toPass();
});

test('Filter-Chip blendet Treffer aus', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Suche' }).fill('big');
  await page.getByRole('button', { name: 'Suchen' }).click();
  const table = page.getByRole('table', { name: 'Suchergebnisse' });
  await expect(table.getByRole('row', { name: /local\/#music/ })).toBeVisible();
  await page.getByRole('button', { name: /^local\/#movies/ }).click();
  await expect(table.getByRole('row', { name: /local\/#music/ })).toHaveCount(0);
  await expect(table.getByRole('row', { name: /local\/#movies/ })).toBeVisible();
});

test('Leere Suche zeigt Empty-State', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Suche' }).fill('zzzznotfound');
  await page.getByRole('button', { name: 'Suchen' }).click();
  await expect(page.getByText(/Keine Treffer/)).toBeVisible();
});
