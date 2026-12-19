import { test, expect } from '@playwright/test';

test('Suche läuft live: Zwischenstand, dann Ende; Server ohne Ergebnis wird genannt', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Suche' }).fill('big');
  await page.getByRole('button', { name: 'Suchen' }).click();

  const status = page.getByRole('status').filter({ hasText: 'Treffer' });
  // Treffer erscheinen, während die Suche noch läuft (idle-Timeout > 0)
  await expect(page.getByRole('table', { name: 'Suchergebnisse' }).getByRole('row', { name: /local\/#movies/ })).toBeVisible();
  await expect(status).toContainText('Suche läuft');
  // Ende der Suche, danach ist der Button wieder frei
  await expect(status).toContainText('Suche beendet: 2 Treffer', { timeout: 15_000 });
  await expect(page.getByRole('button', { name: 'Suchen' })).toBeEnabled();
  // der nicht erreichbare Server wird erwähnt
  await expect(page.getByRole('list', { name: 'Server ohne Ergebnis' })).toContainText('offline');
});

// Füllt die globale Warteschlange (max_queued = 10) und wartet am Ende, bis sie wieder leer ist,
// damit die Tests der anderen Dateien nicht von laufenden Suchen blockiert werden.
test('Warteschlange voll: die 11. Suche wird sofort abgelehnt (API und UI)', async ({ page, request }) => {
  test.setTimeout(120_000);
  await page.goto('/');
  await expect.poll(() => page.evaluate(() => sessionStorage.getItem('client-id'))).not.toBeNull(); // set on mount
  const cid = await page.evaluate(() => sessionStorage.getItem('client-id'));
  const post = (q) =>
    request.post('/api/searches', { headers: { 'x-client-id': cid }, data: { q } });

  const ids = [];
  for (let i = 0; i < 10; i++) {
    const r = await post(`warte${i}`);
    expect(r.status()).toBe(202);
    ids.push((await r.json()).id);
  }
  const t0 = Date.now();
  const eleventh = await post('zuviel');
  expect(eleventh.status()).toBe(429);
  expect(await eleventh.text()).toContain('queue full');
  expect(Date.now() - t0).toBeLessThan(1000); // sofort, nicht erst nach der Wartezeit

  // dieselbe Ablehnung in der UI eines ANDEREN Fensters (das erste hat selbst eine laufende Suche)
  const other = await page.context().newPage();
  await other.goto('/');
  await other.getByRole('searchbox', { name: 'Suche' }).fill('zuviel');
  await other.getByRole('button', { name: 'Suchen' }).click();
  await expect(other.getByRole('alert')).toContainText('Suchwarteschlange ist voll');

  // aufräumen: warten bis alle durch sind, damit spätere Tests nicht blockiert werden
  for (const id of ids) {
    await expect
      .poll(async () => (await (await request.get(`/api/searches/${id}`, { headers: { 'x-client-id': cid } })).json()).state, { timeout: 100_000, intervals: [500] })
      .toBe('done');
  }
});
