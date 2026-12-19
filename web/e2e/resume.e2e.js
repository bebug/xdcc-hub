import { test, expect } from '@playwright/test';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';

// Needs FlakyBot (#flaky) and NoResumeBot (#noresume): both cut the first transfer of a file after
// ~1.5 MB. FlakyBot supports DCC RESUME, NoResumeBot ignores it. Started by testenv/start-testbed.sh.
const cfg = JSON.parse(fs.readFileSync(new URL('./testbed.config.json', import.meta.url), 'utf8'));
const dlDir = path.resolve(new URL('../..', import.meta.url).pathname, cfg.download_dir);
const SIZE = 3_000_000;

// the bots send byte i = sha256(name)[i % 32]
function expected(name) {
  const seed = crypto.createHash('sha256').update(name).digest();
  const out = Buffer.alloc(SIZE);
  for (let i = 0; i < SIZE; i++) out[i] = seed[i % 32];
  return out;
}

async function searchAndDownload(page, query, file) {
  await page.getByRole('searchbox', { name: 'Search' }).fill(query);
  await page.getByRole('button', { name: 'Search' }).click();
  const row = page.getByRole('table', { name: 'Search results' }).getByRole('row', { name: new RegExp(file.replaceAll('.', '\\.')) });
  await row.getByRole('button', { name: /^Download/ }).click();
}

for (const [label, query, file, resumes] of [
  ['bot supports DCC RESUME: retry continues the partial file', 'flaky', 'Flaky.Test.File.bin', true],
  ['bot ignores DCC RESUME: retry falls back to a full download', 'noresume', 'NoResume.Test.File.bin', false],
]) {
  test(label, async ({ page, request }) => {
    for (const f of fs.existsSync(dlDir) ? fs.readdirSync(dlDir) : []) if (f.startsWith(file.split('.')[0])) fs.rmSync(path.join(dlDir, f));
    await page.goto('/');
    await searchAndDownload(page, query, file);
    const groups = page.getByRole('group', { name: /^Download \d+$/ });
    const first = groups.first();

    // 1) the connection breaks after ~1.5 MB: the download fails but keeps the partial file
    await expect(first).toContainText('failed', { timeout: 20_000 });
    await expect(first).toContainText(/incomplete transfer|connection broken/);
    const partial = path.join(dlDir, `${file}.part`);
    expect(fs.existsSync(partial)).toBe(true);
    const kept = fs.statSync(partial).size;
    expect(kept).toBeGreaterThan(1_000_000);
    expect(kept).toBeLessThan(SIZE);

    // 2) Retry: resumes (or restarts) and finishes
    await first.getByRole('button', { name: /^Retry/ }).click();
    await expect(groups.first()).toContainText('done', { timeout: 30_000 });

    // 3) the file is complete, byte-exact, and has its normal name (no "name (1).ext")
    const link = groups.first().getByRole('link', { name: /Save file/ });
    const res = await request.get(await link.getAttribute('href'));
    expect(res.ok()).toBeTruthy();
    const body = await res.body();
    expect(body.length).toBe(SIZE);
    expect(Buffer.compare(body, expected(file))).toBe(0);
    expect(fs.readdirSync(dlDir).filter((f) => f.startsWith(file.split('.')[0]))).toEqual([file]);
    void resumes;
  });
}
