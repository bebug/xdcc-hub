import { test, expect } from '@playwright/test';

// Creates design screenshots in web/screens/ (gitignored). No visual comparison.
const step = process.env.SHOT_STEP || '1';

for (const scheme of ['dark', 'light']) {
  test(`Screenshot step ${step} (${scheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await page.goto('/');
    await page.getByRole('searchbox', { name: 'Search' }).fill('big');
    await page.getByRole('button', { name: 'Search' }).click();
    await expect(page.getByRole('table', { name: 'Search results' })).toBeVisible();
    await page.getByRole('row', { name: /local\/#movies/ }).getByRole('button', { name: /^Download/ }).click();
    await expect(page.getByRole('group', { name: /^Download \d+$/ }).first()).toContainText('done', { timeout: 20_000 });
    await page.screenshot({ path: `screens/step${step}-${scheme}.png`, fullPage: true });
  });
}

test('Key "/" focuses the search', async ({ page }) => {
  await page.goto('/');
  // the handler only reacts after hydration -> retry until focused
  await expect(async () => {
    await page.keyboard.press('/');
    await expect(page.getByRole('searchbox', { name: 'Search' })).toBeFocused({ timeout: 500 });
  }).toPass();
});

test('Filter chip hides results', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('big');
  await page.getByRole('button', { name: 'Search' }).click();
  const table = page.getByRole('table', { name: 'Search results' });
  await expect(table.getByRole('row', { name: /local\/#music/ })).toBeVisible();
  await page.getByRole('button', { name: /^local\/#movies/ }).click();
  await expect(table.getByRole('row', { name: /local\/#music/ })).toHaveCount(0);
  await expect(table.getByRole('row', { name: /local\/#movies/ })).toBeVisible();
});

test('Empty search shows the empty state', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('zzzznotfound');
  await page.getByRole('button', { name: 'Search' }).click();
  await expect(page.getByText(/No results/)).toBeVisible();
});
