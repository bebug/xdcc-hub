import { test, expect } from '@playwright/test';

// the connection list is a collapsed toggle on phones only
async function openConnections(page) {
  const t = page.getByRole('button', { name: /^Connections/ });
  if (await t.isVisible()) await t.click();
}

// The IRC log window: raw traffic of one server, both directions, live.
test('the log shows registration and a search command, filters, and closes', async ({ page }) => {
  await page.goto('/');
  await openConnections(page);
  const open = page.getByRole('button', { name: /^IRC log of / }).first();
  await expect(open).toBeVisible();
  await open.click();
  const dlg = page.getByRole('dialog', { name: /^IRC log:/ });
  await expect(dlg).toBeVisible();
  const lines = dlg.getByRole('log');

  // registration, in both directions
  await expect(lines).toContainText('connecting to 127.0.0.1');
  await expect(lines.locator('.ln.out').filter({ hasText: /NICK / }).first()).toBeVisible();
  await expect(lines.locator('.ln.in').filter({ hasText: ' 001 ' }).first()).toBeVisible();
  await expect(lines).toContainText('registered as');

  // a search sent from the UI shows up live, while the log is open
  await dlg.getByRole('button', { name: 'Close log' }).click();
  await expect(dlg).toHaveCount(0);
  await page.getByRole('searchbox', { name: 'Search' }).fill('holiday');
  await page.getByRole('button', { name: 'Search' }).click();
  await expect(page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /Holiday/ })).toBeVisible({ timeout: 25_000 });
  await open.click();
  await expect(lines.locator('.ln.out').filter({ hasText: '!s holiday' }).first()).toBeVisible();

  // filter + channel-talk switch
  await dlg.getByRole('searchbox', { name: 'Filter log lines' }).fill('!s holiday');
  await expect(lines.locator('.ln')).not.toHaveCount(0);
  for (const t of await lines.locator('.ln .x-text').allInnerTexts()) expect(t.toLowerCase()).toContain('!s holiday');
  await dlg.getByRole('searchbox', { name: 'Filter log lines' }).fill('no-such-text-anywhere');
  await expect(dlg).toContainText('No line matches the filter.');
  await page.keyboard.press('Escape');
  await expect(dlg).toHaveCount(0);
});

test('clicking a channel opens the log filtered to that channel', async ({ page }) => {
  await page.goto('/');
  await openConnections(page);
  await page.getByRole('button', { name: /^Chat log of #movies/ }).first().click();
  const dlg = page.getByRole('dialog', { name: /^IRC log:/ });
  await expect(dlg.getByRole('searchbox', { name: 'Filter log lines' })).toHaveValue('#movies');
  await expect(dlg.getByRole('log')).toContainText('JOIN #movies');
  await page.keyboard.press('Escape');
});
