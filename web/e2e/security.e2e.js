import { test, expect } from '@playwright/test';
import fs from 'node:fs';

// Needs RiskyBot (#risky): Free.Movie.2020.1080p.mp4.exe, Setup.Tool.msi, Holiday.Photo.jpg.
// Also checks that the page works under the strict Content-Security-Policy and has the hardening headers.

test('security headers are set and the UI runs under the CSP without violations', async ({ page, request }) => {
  const violations = [];
  page.on('console', (m) => { if (/Content Security Policy|violates the following/i.test(m.text())) violations.push(m.text()); });
  const res = await page.goto('/');
  const h = res.headers();
  expect(h['x-content-type-options']).toBe('nosniff');
  expect(h['referrer-policy']).toBe('no-referrer');
  expect(h['x-frame-options']).toBe('DENY');
  expect(h['content-security-policy']).toContain("default-src 'self'");
  // a full round trip (search, SSE, download) must work with the policy active
  await page.getByRole('searchbox', { name: 'Search' }).fill('holiday');
  await page.getByRole('button', { name: 'Search' }).click();
  const row = page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /Holiday\.Photo/ });
  await row.getByRole('button', { name: /^Download/ }).click();
  await expect(page.getByRole('group', { name: /^Download \d+$/ }).first()).toContainText('done', { timeout: 15_000 });
  expect(violations).toEqual([]);
  // API responses carry them too
  const api = await request.get('/api/health');
  expect(api.headers()['x-content-type-options']).toBe('nosniff');
});

test('executable file types are marked red and need a confirmation', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('free movie');
  await page.getByRole('button', { name: 'Search' }).click();
  const table = page.getByRole('table', { name: 'Search results' });
  const row = table.getByRole('row', { name: /Free\.Movie/ });
  await expect(row).toBeVisible({ timeout: 15_000 });
  await expect(row.getByText('⚠ executable')).toBeVisible();
  await expect(row.getByText('⚠ executable')).toHaveAttribute('title', /double extension/);

  // a harmless file in the same list is not marked
  await page.getByRole('searchbox', { name: 'Search' }).fill('holiday');
  await page.getByRole('button', { name: 'Search' }).click();
  await expect(table.getByRole('row', { name: /Holiday\.Photo/ })).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText('⚠ executable')).toHaveCount(0);

  // dismissing the confirmation starts nothing
  await page.getByRole('searchbox', { name: 'Search' }).fill('setup tool');
  await page.getByRole('button', { name: 'Search' }).click();
  const risky = table.getByRole('row', { name: /Setup\.Tool\.msi/ });
  await expect(risky).toBeVisible({ timeout: 15_000 });
  let asked = '';
  page.once('dialog', (d) => { asked = d.message(); d.dismiss(); });
  await risky.getByRole('button', { name: /^Download/ }).click();
  await expect.poll(() => asked).toContain('executable file type (.msi)');
  await page.waitForTimeout(500);
  await expect(page.getByRole('group', { name: /^Download \d+$/ })).toHaveCount(0);

  // accepting downloads it and keeps the warning on the finished download
  page.once('dialog', (d) => d.accept());
  await risky.getByRole('button', { name: /^Download/ }).click();
  const dl = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dl).toContainText('done', { timeout: 15_000 });
  await expect(dl.getByRole('alert')).toContainText('executable file type (.msi)');
});
