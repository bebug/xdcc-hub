import { test, expect } from '@playwright/test';

test('the connection list is folded by default (also on a wide screen) but shows the state at a glance', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/');
  const conn = page.getByRole('region', { name: 'Connections' });
  const toggle = conn.getByRole('button', { name: /Connections/ });
  await expect(toggle).toBeVisible();
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  // the channels are not on screen ...
  await expect(page.getByRole('button', { name: /^Chat log of #movies/ })).toBeHidden();
  // ... but the one-line summary and the colored dot are
  await expect(toggle).toContainText(/\d+ servers? · \d+\/\d+ channels joined/, { timeout: 15_000 });
  await expect(conn).toHaveAttribute('data-level', /ok|warn|err/);
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  await expect(page.getByRole('button', { name: /^Chat log of #movies/ })).toBeVisible();
  await toggle.click();
  await expect(page.getByRole('button', { name: /^Chat log of #movies/ })).toBeHidden();
});
