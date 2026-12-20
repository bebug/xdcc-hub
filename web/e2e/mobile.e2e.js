import { test, expect, devices } from '@playwright/test';

// Phone layout (Pixel 7 emulation: 412 px wide, touch). Needs BulkBot (#bulk).
test.use({ ...devices['Pixel 7'] });

const noHorizontalScroll = (page) =>
  page.evaluate(() => ({ scroll: document.documentElement.scrollWidth, width: window.innerWidth }));

test('Phone: no sideways scrolling, collapsible connections, one card per result, big tap targets', async ({ page }, info) => {
  await page.goto('/');
  let d = await noHorizontalScroll(page);
  expect(d.scroll).toBeLessThanOrEqual(d.width);

  // the server list is folded away until tapped
  const toggle = page.getByRole('button', { name: /Connections/ });
  await expect(toggle).toBeVisible();
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await expect(page.getByRole('button', { name: /^Chat log of #movies/ })).toBeHidden();
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  await expect(page.getByRole('button', { name: /^Chat log of #movies/ })).toBeVisible();
  await toggle.click();

  // search: input is at least 16 px (no iOS zoom) and finger sized
  const q = page.getByRole('searchbox', { name: 'Search' });
  const box = await q.boundingBox();
  expect(box.height).toBeGreaterThanOrEqual(44);
  expect(await q.evaluate((el) => parseFloat(getComputedStyle(el).fontSize))).toBeGreaterThanOrEqual(16);
  await q.fill('bulk');
  await page.getByRole('button', { name: 'Search' }).click();
  await expect(page.getByRole('status').filter({ hasText: 'results' })).toContainText('Search finished: 80 results', { timeout: 20_000 });

  // results are cards that use the whole width, the Download button is a big full width target
  const row = page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /Bulk\.Item\.001/ });
  const rb = await row.boundingBox();
  expect(rb.width).toBeGreaterThan(412 - 40);
  const btn = row.getByRole('button', { name: /^Download/ });
  const bb = await btn.boundingBox();
  expect(bb.height).toBeGreaterThanOrEqual(44);
  expect(bb.width).toBeGreaterThan(250);
  d = await noHorizontalScroll(page);
  expect(d.scroll).toBeLessThanOrEqual(d.width);

  // the results page itself scrolls (no nested scroll box on phones)
  const inner = await page.getByRole('region', { name: 'Results list (scrollable)' }).evaluate((el) => ({ s: el.scrollHeight, c: el.clientHeight }));
  expect(inner.s).toBeLessThanOrEqual(inner.c + 1);

  // filter + chips stay inside the screen
  await page.getByRole('searchbox', { name: 'Filter results' }).fill('item 04');
  await expect(page.getByText('Showing 11 of 80')).toBeVisible();
  d = await noHorizontalScroll(page);
  expect(d.scroll).toBeLessThanOrEqual(d.width);
  await page.screenshot({ path: `test-results/phone-results-${info.project.name}.png`, fullPage: false });

  // tap a download, see progress card and the save link
  await page.getByRole('searchbox', { name: 'Filter results' }).fill('item.041');
  const hit = page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /Bulk\.Item\.041/ });
  await hit.getByRole('button', { name: /^Download/ }).tap();
  const dl = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dl).toContainText('done', { timeout: 20_000 });
  const link = dl.getByRole('link', { name: /Save file/ });
  expect((await link.boundingBox()).height).toBeGreaterThanOrEqual(44);
  d = await noHorizontalScroll(page);
  expect(d.scroll).toBeLessThanOrEqual(d.width);
  await dl.scrollIntoViewIfNeeded();
  await page.screenshot({ path: `test-results/phone-download-${info.project.name}.png` });
});

test('Phone: small screen (320 px) still fits, long names wrap', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('big');
  await page.getByRole('button', { name: 'Search' }).click();
  await expect(page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /Big\.Buck\.Bunny/ })).toBeVisible({ timeout: 20_000 });
  const d = await noHorizontalScroll(page);
  expect(d.scroll).toBeLessThanOrEqual(d.width);
});
