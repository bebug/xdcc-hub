import { test, expect } from '@playwright/test';

test('Search runs live: partial results, then the end; a server without results is named', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill('big');
  await page.getByRole('button', { name: 'Search' }).click();

  const status = page.getByRole('status').filter({ hasText: 'results' });
  // results appear while the search is still running (idle timeout > 0)
  await expect(page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: /local\/#movies/ })).toBeVisible();
  await expect(status).toContainText('Search running');
  // the search ends, then the button is free again
  await expect(status).toContainText('Search finished: 2 results', { timeout: 15_000 });
  await expect(page.getByRole('button', { name: 'Search' })).toBeEnabled();
  // the unreachable server is mentioned
  await expect(page.getByRole('list', { name: 'Servers without results' })).toContainText('offline');
});

// Fills the global queue (max_queued = 10) and waits at the end until it is empty again,
// so that the tests in the other files are not blocked by running searches.
test('Queue full: the 11th search is refused immediately (API and UI)', async ({ page, request }) => {
  test.setTimeout(120_000);
  await page.goto('/');
  await expect.poll(() => page.evaluate(() => sessionStorage.getItem('client-id'))).not.toBeNull(); // set on mount
  const cid = await page.evaluate(() => sessionStorage.getItem('client-id'));
  const post = (q) =>
    request.post('/api/searches', { headers: { 'x-client-id': cid }, data: { q } });

  const ids = [];
  for (let i = 0; i < 10; i++) {
    const r = await post(`wait${i}`);
    expect(r.status()).toBe(202);
    ids.push((await r.json()).id);
  }
  const t0 = Date.now();
  const eleventh = await post('toomany');
  expect(eleventh.status()).toBe(429);
  expect(await eleventh.text()).toContain('queue full');
  expect(Date.now() - t0).toBeLessThan(1000); // immediately, not only after the wait time

  // the same refusal in the UI of ANOTHER window (the first one has a running search itself)
  const other = await page.context().newPage();
  await other.goto('/');
  await other.getByRole('searchbox', { name: 'Search' }).fill('toomany');
  await other.getByRole('button', { name: 'Search' }).click();
  await expect(other.getByRole('alert')).toContainText('search queue is full');

  // clean up: wait until all are done so later tests are not blocked
  for (const id of ids) {
    await expect
      .poll(async () => (await (await request.get(`/api/searches/${id}`, { headers: { 'x-client-id': cid } })).json()).state, { timeout: 100_000, intervals: [500] })
      .toBe('done');
  }
});
