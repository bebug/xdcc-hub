import { test, expect } from '@playwright/test';

test('Connection status: channels joined, unreachable server with error', async ({ page }) => {
  await page.goto('/');
  const conn = page.getByRole('region', { name: 'Connections' });
  await conn.getByRole('button', { name: /Connections/ }).click(); // folded by default

  // nested lists: the server <li> contains the channel <li>; channel = innermost element (.last())
  const local = conn.getByRole('listitem').filter({ hasText: 'local' }).first();
  await expect(local).toContainText('connected', { timeout: 15_000 });
  await expect(conn.getByRole('listitem').filter({ hasText: '#movies' }).last()).toContainText('#movies: joined');
  await expect(conn.getByRole('listitem').filter({ hasText: '#music' }).last()).toContainText('#music: joined');

  const offline = conn.getByRole('listitem').filter({ hasText: 'offline' }).first();
  await expect(offline).toContainText('disconnected', { timeout: 15_000 });
  await expect(offline.getByRole('listitem').filter({ hasText: '#x' })).toContainText('#x: error');

  await expect(conn).toHaveAttribute('data-level', 'err'); // the worst state wins
});

test('Search works despite an unreachable server (and without a 10 s wait)', async ({ page }) => {
  await page.goto('/');
  await expect(page.getByRole('region', { name: 'Connections' })).toContainText('disconnected', { timeout: 15_000 });
  const t0 = Date.now();
  await page.getByRole('searchbox', { name: 'Search' }).fill('big');
  await page.getByRole('button', { name: 'Search' }).click();
  await expect(page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /local\/#movies/ })).toBeVisible();
  expect(Date.now() - t0).toBeLessThan(9_000);
});
