import { test, expect } from '@playwright/test';

// Needs the test bot "BulkBot" in #bulk (80 results for "bulk"): python3 xdccbot.py BulkBot '#bulk'
test('Many results: scrollable table with sticky header, text filter, shown-count', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('bulk');
  await page.getByRole('button', { name: 'Search' }).click();

  const status = page.getByRole('status').filter({ hasText: 'results' });
  await expect(status).toContainText('Search finished: 80 results', { timeout: 20_000 });
  const table = page.getByRole('table', { name: 'Search results' });
  await expect(table.getByRole('row')).toHaveCount(81); // 80 hits + header row
  await expect(page.getByText('Showing 80 of 80')).toBeVisible();

  // the list scrolls inside its own container instead of growing the page without limit
  const box = page.getByRole('region', { name: 'Results list (scrollable)' });
  const dims = await box.evaluate((el) => ({ scroll: el.scrollHeight, client: el.clientHeight }));
  expect(dims.scroll).toBeGreaterThan(dims.client);
  await box.evaluate((el) => (el.scrollTop = el.scrollHeight));
  await expect(table.getByRole('row', { name: /Bulk\.Item\.080/ })).toBeInViewport();
  // sticky header: still visible after scrolling to the bottom
  await expect(table.getByRole('columnheader', { name: 'Name' })).toBeInViewport();

  // text filter: every word must occur somewhere: "item" and "07" -> Bulk.Item.007 and 070 ... 079 (11 hits)
  const filter = page.getByRole('searchbox', { name: 'Filter results' });
  await filter.fill('item.07');
  await expect(page.getByText('Showing 11 of 80')).toBeVisible();
  await expect(table.getByRole('row')).toHaveCount(12); // 11 hits + header row
  await expect(table.getByRole('row', { name: /Bulk\.Item\.075/ })).toBeVisible();
  await expect(table.getByRole('row', { name: /Bulk\.Item\.001/ })).toHaveCount(0);

  // nothing matches -> clear message, filter can be reset
  await filter.fill('nothing-like-this');
  await expect(page.getByText('No results match the filter.')).toBeVisible();
  await filter.fill('');
  await expect(page.getByText('Showing 80 of 80')).toBeVisible();
});

test('Two downloads from the same bot started at once both finish (serialized per bot)', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('bulk');
  await page.getByRole('button', { name: 'Search' }).click();
  await expect(page.getByRole('status').filter({ hasText: 'results' })).toContainText('Search finished: 80 results', { timeout: 20_000 });
  const table = page.getByRole('table', { name: 'Search results' });
  await table.getByRole('row', { name: /Bulk\.Item\.001/ }).getByRole('button', { name: /^Download/ }).click();
  await table.getByRole('row', { name: /Bulk\.Item\.002/ }).getByRole('button', { name: /^Download/ }).click();
  const groups = page.getByRole('group', { name: /^Download \d+$/ });
  await expect(groups).toHaveCount(2);
  await expect(groups.nth(0)).toContainText('done', { timeout: 30_000 });
  await expect(groups.nth(1)).toContainText('done', { timeout: 30_000 });
});
