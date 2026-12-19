import { test, expect } from '@playwright/test';

// A very long file name must wrap inside its own column and not squeeze the others: the Download
// button and the column headers stay on one line (they used to break into "Down" / "load").
const LONG = 'Some.Extremely.Long.Release.Name.2026.German.AC3.DL.1080p.BluRay.x265-GROUPNAME.With.Even.More.Words.In.It.Because.Scene.Names.Are.Long.mkv';

for (const [label, width] of [['wide desktop', 1440], ['desktop', 1280], ['narrow desktop', 900], ['tablet', 700]]) {
  test(`long file names do not break the Download button or headers (${label}, ${width}px)`, async ({ page }) => {
    await page.setViewportSize({ width, height: 800 });
    await page.goto('/');
    await page.getByRole('searchbox', { name: 'Search' }).fill('bulk');
    await page.getByRole('button', { name: 'Search' }).click();
    const table = page.getByRole('table', { name: 'Search results' });
    await table.getByRole('row').nth(1).waitFor({ timeout: 20_000 });
    await page.evaluate((l) => { for (const c of document.querySelectorAll('td.name')) c.textContent = l; }, LONG);

    const btn = table.getByRole('button', { name: /^Download/ }).first();
    const box = await btn.boundingBox();
    const line = await btn.evaluate((b) => parseFloat(getComputedStyle(b).lineHeight) || parseFloat(getComputedStyle(b).fontSize) * 1.4);
    expect(box.height, 'Download button is one line').toBeLessThan(line * 1.9);
    for (const h of await table.getByRole('columnheader').all()) {
      const t = await h.textContent();
      if (!t?.trim()) continue;
      const hb = await h.boundingBox();
      expect(hb.height, `header "${t}" is one line`).toBeLessThan(line * 2.2);
    }
    // the long name itself still wraps (it is not forced into one endless line)
    const nb = await table.locator('td.name').first().boundingBox();
    expect(nb.height).toBeGreaterThan(line * 1.5);
    // nothing sticks out of the page
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  });
}
