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
