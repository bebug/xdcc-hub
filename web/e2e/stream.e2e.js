import { test, expect } from '@playwright/test';

// StreamBot (#stream) offers Stream.Test.Movie.webm: a real 30 s WebM (VP8 + Vorbis, ~2 MB, made with
// ffmpeg) sent at 150 kB/s, i.e. the download takes ~14 s. The test browser (Chromium) plays WebM.
// Needs testenv/.media/stream.webm (created by the bot when ffmpeg is installed).
async function search(page, q, file) {
  await page.goto('/');
  await page.getByRole('searchbox', { name: 'Search' }).fill(q);
  await page.getByRole('button', { name: 'Search' }).click();
  const row = page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: new RegExp(file.replaceAll('.', '\\.')) });
  await expect(row).toBeVisible({ timeout: 25_000 });
  return row;
}

test('a movie starts playing while it is still downloading, and keeps playing to the end', async ({ page }) => {
  const row = await search(page, 'stream test', 'Stream.Test.Movie.webm');
  await expect(row.getByRole('button', { name: /^Stream / })).toBeVisible();
  await row.getByRole('button', { name: /^Stream / }).click();

  const player = page.getByRole('dialog', { name: /Player: Stream\.Test\.Movie.*\.webm/ });
  await expect(player).toBeVisible();
  const video = player.locator('video');
  await expect(video).toBeVisible({ timeout: 20_000 });
  // playback advances although the file is not complete yet
  await expect.poll(() => video.evaluate((v) => v.currentTime), { timeout: 20_000 }).toBeGreaterThan(1);
  const early = await video.evaluate((v) => ({ paused: v.paused, t: v.currentTime, err: v.error?.code ?? null }));
  expect(early.err).toBeNull();
  const dl = page.getByRole('group', { name: /^Download \d+$/ }).first();
  await expect(dl).toContainText('running'); // still downloading at this point
  await expect(player.getByText(/^Downloaded/)).toHaveCount(0);
  // the stream address for VLC/mpv is shown
  await expect(player.getByRole('textbox')).toHaveValue(/\/api\/downloads\/\d+\/stream\?client=/);

  // (the saved name may be "Stream.Test.Movie (2).webm" when an earlier run left the file behind)
  // the download finishes while the video plays on
  await expect(dl).toContainText('done', { timeout: 30_000 });
  await expect(player.getByText(/^Downloaded/)).toBeVisible();
  const later = await video.evaluate((v) => ({ t: v.currentTime, err: v.error?.code ?? null }));
  expect(later.err).toBeNull();
  expect(later.t).toBeGreaterThan(early.t);

  // Esc closes the popup; the download stays, and "Play" opens the finished file
  await page.keyboard.press('Escape');
  await expect(player).toHaveCount(0);
  await dl.getByRole('button', { name: /^Play / }).click();
  await expect(player).toBeVisible();
  await expect.poll(() => player.locator('video').evaluate((v) => v.currentTime), { timeout: 15_000 }).toBeGreaterThan(0.5);
  await player.getByRole('button', { name: 'Close player' }).click();
  await expect(player).toHaveCount(0);
});

test('a file the browser cannot play shows a clear message instead of hanging', async ({ page }) => {
  const row = await search(page, 'sintel', 'Sintel.2010.720p.mkv');
  await row.getByRole('button', { name: /^Stream / }).click();
  const player = page.getByRole('dialog', { name: /Player: Sintel/ });
  await expect(player.getByRole('alert')).toContainText(/cannot play|could not be decoded/i, { timeout: 30_000 });
  await expect(player.getByRole('textbox')).toHaveValue(/stream\?client=/); // still usable with VLC
  await page.keyboard.press('Escape');
  await expect(player).toHaveCount(0);
});

test('only video files get a Stream button', async ({ page }) => {
  const row = await search(page, 'holiday', 'Holiday.Photo.jpg');
  await expect(row.getByRole('button', { name: /^Download / })).toBeVisible();
  await expect(row.getByRole('button', { name: /^Stream / })).toHaveCount(0);
});
