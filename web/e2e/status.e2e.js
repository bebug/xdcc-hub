import { test, expect } from '@playwright/test';

test('Verbindungsstatus: Channels verbunden, nicht erreichbarer Server mit Fehler', async ({ page }) => {
  await page.goto('/');
  const conn = page.getByRole('region', { name: 'Verbindungen' });

  // verschachtelte Listen: Server-<li> enthält die Channel-<li>; Channel = innerstes Element (.last())
  const local = conn.getByRole('listitem').filter({ hasText: 'local' }).first();
  await expect(local).toContainText('verbunden', { timeout: 15_000 });
  await expect(conn.getByRole('listitem').filter({ hasText: '#movies' }).last()).toContainText('#movies: verbunden');
  await expect(conn.getByRole('listitem').filter({ hasText: '#music' }).last()).toContainText('#music: verbunden');

  const offline = conn.getByRole('listitem').filter({ hasText: 'offline' }).first();
  await expect(offline).toContainText('getrennt', { timeout: 15_000 });
  await expect(offline.getByRole('listitem').filter({ hasText: '#x' })).toContainText('#x: Fehler');

  await expect(conn).toHaveAttribute('data-level', 'err'); // schlechtester Zustand gewinnt
});

test('Suche funktioniert trotz nicht erreichbarem Server (und ohne 10s Wartezeit)', async ({ page }) => {
  await page.goto('/');
  await expect(page.getByRole('region', { name: 'Verbindungen' })).toContainText('getrennt', { timeout: 15_000 });
  const t0 = Date.now();
  await page.getByRole('searchbox', { name: 'Suche' }).fill('big');
  await page.getByRole('button', { name: 'Suchen' }).click();
  await expect(page.getByRole('table', { name: 'Suchergebnisse' }).getByRole('row', { name: /local\/#movies/ })).toBeVisible();
  expect(Date.now() - t0).toBeLessThan(9_000);
});
