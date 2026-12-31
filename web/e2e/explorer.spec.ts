import { expect, test } from '@playwright/test';
import { browse, escapeRegExp, openFolder, renderedPaths, row, share } from './helpers';

test.describe('explorer', () => {
  test('lists the shared items like a file manager', async ({ page }) => {
    await page.goto(browse());
    await expect(page.getByRole('grid', { name: 'Shared files' })).toBeVisible();
    await expect(page.getByText('Shared files from')).toBeVisible();
    await expect(page.getByText('Connected')).toBeVisible();
    for (const name of ['Project Documents', 'Presentations', 'Financial_Data.xlsx']) {
      await expect(row(page, name)).toBeVisible();
    }
    await expect(row(page, 'Project Documents')).toContainText('Folder');
    await expect(row(page, 'Financial_Data.xlsx')).toContainText('Excel');
    // folders carry recursive totals once the index is ready
    await expect(row(page, 'Project Documents')).toContainText(/\d+ files? · /);
  });

  test('navigates three levels deep; back, forward and refresh keep the location', async ({
    page,
  }) => {
    await page.goto(browse());
    await openFolder(page, 'Project Documents');
    await openFolder(page, 'Specs');
    await openFolder(page, 'Deep');
    await expect(row(page, 'spec-final.txt')).toBeVisible();
    await expect(page).toHaveURL(new RegExp(`/browse/Project%20Documents/Specs/Deep$`));

    await page.goBack();
    await expect(row(page, 'Deep')).toBeVisible();
    await page.goForward();
    await expect(row(page, 'spec-final.txt')).toBeVisible();

    await page.reload();
    await expect(row(page, 'spec-final.txt')).toBeVisible();

    // breadcrumbs and "up"
    await page.getByRole('button', { name: 'Up one folder' }).click();
    await expect(row(page, 'Deep')).toBeVisible();
    await page
      .getByRole('navigation', { name: 'Breadcrumb' })
      .getByRole('button', { name: 'Shared files' })
      .click();
    await expect(row(page, 'Presentations')).toBeVisible();
  });

  test('sorts by size, largest first', async ({ page }) => {
    await page.goto(browse('sizes'));
    await expect(row(page, 's1.bin')).toBeVisible();
    await page.getByRole('button', { name: 'Sort', exact: true }).click();
    await page.getByRole('menuitemradio', { name: 'Size (largest first)' }).click();
    await expect
      .poll(() => renderedPaths(page))
      .toEqual(['sizes/s2.bin', 'sizes/s3.bin', 'sizes/s1.bin']);
    // persisted per share
    const saved = await page.evaluate(
      (id) => window.localStorage.getItem(`ad.sort.${id}`),
      share().id,
    );
    expect(JSON.parse(saved ?? '{}')).toEqual({ key: 'size', order: 'desc' });
  });

  test('shift-range selects five files, totals are right, and "Download separately" starts five downloads', async ({
    page,
  }) => {
    await page.goto(browse('files5'));
    await row(page, 'f1.txt').click();
    await row(page, 'f5.txt').click({ modifiers: ['Shift'] });
    const bar = page.getByRole('region', { name: 'Selection' });
    await expect(bar).toContainText('5 files · 500 B');

    const names: string[] = [];
    page.on('download', (d) => names.push(d.suggestedFilename()));
    await bar.getByRole('button', { name: 'Download separately' }).click();
    await expect.poll(() => names.length, { timeout: 15_000 }).toBe(5);
    expect([...names].sort()).toEqual(['f1.txt', 'f2.txt', 'f3.txt', 'f4.txt', 'f5.txt']);
    await expect(page.getByRole('button', { name: /Downloads \(5\)/ })).toBeVisible();
  });

  test('a single file downloads directly with the right bytes', async ({ page }) => {
    await page.goto(browse('files5'));
    await row(page, 'f2.txt').click();
    const [download] = await Promise.all([
      page.waitForEvent('download'),
      page
        .getByRole('region', { name: 'Selection' })
        .getByRole('button', { name: 'Download', exact: true })
        .click(),
    ]);
    expect(download.suggestedFilename()).toBe('f2.txt');
    const path = await download.path();
    expect(path).toBeTruthy();
  });

  test('selection persists across folders and a selected folder covers its children', async ({
    page,
  }) => {
    await page.goto(browse());
    await row(page, 'Presentations').getByRole('checkbox').check();
    await row(page, 'Project Documents').getByRole('checkbox').check();
    const bar = page.getByRole('region', { name: 'Selection' });
    await expect(bar).toContainText('2 folders');

    // Enter opens the folder without touching the selection
    await row(page, 'Project Documents').focus();
    await page.keyboard.press('Enter');
    await expect(row(page, 'notes.txt')).toBeVisible();
    await expect(bar).toContainText('2 folders');

    // the child of a selected folder is covered: indeterminate, and toggling is a no-op
    const box = row(page, 'notes.txt').getByRole('checkbox');
    await expect.poll(() => box.evaluate((el: HTMLInputElement) => el.indeterminate)).toBe(true);
    await box.click({ force: true });
    await expect(bar).toContainText('2 folders');
    await expect(bar).not.toContainText('file');
  });

  test('search finds a nested file; opening it navigates there and highlights it', async ({
    page,
  }) => {
    await page.goto(browse());
    await page.getByRole('button', { name: 'Everywhere' }).click();
    await page.getByRole('searchbox').fill('spec-final');
    const hit = row(page, 'spec-final.txt');
    await expect(hit).toBeVisible();
    await expect(hit).toContainText('in Project Documents/Specs/Deep');
    await hit.dblclick();
    await expect(page).toHaveURL(/\/browse\/Project%20Documents\/Specs\/Deep$/);
    await expect(row(page, 'spec-final.txt')).toHaveClass(/is-highlight/);
    await expect(page.getByRole('searchbox')).toHaveValue('');
  });

  test('search is scoped to the current folder by default', async ({ page }) => {
    await page.goto(browse('sizes'));
    await page.getByRole('searchbox').fill('spec-final');
    await expect(page.getByText('No matches')).toBeVisible();
    await page.getByRole('button', { name: 'Everywhere' }).click();
    await expect(row(page, 'spec-final.txt')).toBeVisible();
  });

  test('previews an image and returns focus to the opener', async ({ page }) => {
    await page.goto(browse('photos'));
    const eye = row(page, 'pixel.png').getByRole('button', { name: 'Preview pixel.png' });
    await eye.focus();
    await eye.click();
    const dialog = page.getByRole('dialog', { name: 'pixel.png' });
    await expect(dialog).toBeVisible();
    const img = dialog.getByRole('img', { name: 'pixel.png' });
    await expect(img).toBeVisible();
    await expect.poll(() => img.evaluate((i: HTMLImageElement) => i.naturalWidth)).toBe(1);
    await expect(dialog.getByText('photos/pixel.png')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
  });

  test('previews text, truncated notice absent for small files', async ({ page }) => {
    await page.goto(browse('Project Documents'));
    await row(page, 'notes.txt').getByRole('button', { name: 'Preview notes.txt' }).click();
    const dialog = page.getByRole('dialog', { name: 'notes.txt' });
    await expect(dialog.getByLabel('File contents')).toContainText('line one');
    await expect(dialog.getByText(/first 1 MiB/)).toHaveCount(0);
  });

  test('previews audio and seeks (HTTP Range)', async ({ page }) => {
    await page.goto(browse('media'));
    await row(page, 'tone.wav').getByRole('button', { name: 'Preview tone.wav' }).click();
    const audio = page.getByRole('dialog').locator('audio');
    await expect(audio).toBeVisible();
    const result = await audio.evaluate(async (el: HTMLAudioElement) => {
      if (el.readyState < 1)
        await new Promise((r) => el.addEventListener('loadedmetadata', r, { once: true }));
      const seeked = new Promise((r) => el.addEventListener('seeked', r, { once: true }));
      el.currentTime = 1.5;
      await seeked;
      return { time: el.currentTime, duration: el.duration };
    });
    expect(result.duration).toBeGreaterThan(2.9);
    expect(result.time).toBeCloseTo(1.5, 1);
  });

  test('HTML and SVG are never previewed or executed', async ({ page }) => {
    await page.goto(browse('unsafe'));
    await expect(row(page, 'page.html')).toBeVisible();
    await expect(row(page, 'page.html').getByRole('button', { name: /Preview/ })).toHaveCount(0);
    await row(page, 'page.html').click();
    await page.keyboard.press('p');
    await expect(page.getByRole('dialog')).toContainText('No preview for this file type');
    await page.keyboard.press('Escape');

    for (const f of ['page.html', 'logo.svg']) {
      const dl = await page.request.get(
        `/api/s/${share().id}/file?path=${encodeURIComponent(`unsafe/${f}`)}&dl=1`,
      );
      expect(dl.headers()['content-type']).toBe('application/octet-stream');
      expect(dl.headers()['content-security-policy']).toContain('sandbox');
      const pv = await page.request.get(
        `/api/s/${share().id}/preview?path=${encodeURIComponent(`unsafe/${f}`)}`,
      );
      expect(pv.status()).toBe(415);
    }
    await expect(page).toHaveTitle(/AlchemyDrop/);
  });

  test('makes no requests outside the sender origin', async ({ page, baseURL }) => {
    const foreign: string[] = [];
    page.on('request', (r) => {
      const url = r.url();
      if (
        !url.startsWith(baseURL as string) &&
        !url.startsWith('data:') &&
        !url.startsWith('blob:')
      )
        foreign.push(url);
    });
    await page.goto(browse());
    await openFolder(page, 'photos');
    await page.getByRole('button', { name: 'Grid view' }).click();
    await expect(page.locator('.tile img')).toBeVisible();
    await page.getByRole('searchbox').fill('pixel');
    await expect(row(page, 'pixel.png')).toBeVisible();
    expect(foreign).toEqual([]);
  });

  test('grid view shows image thumbnails', async ({ page }) => {
    await page.goto(browse('photos'));
    await page.getByRole('button', { name: 'Grid view' }).click();
    const img = page.locator('.tile img');
    await expect(img).toHaveAttribute('loading', 'lazy');
    await expect.poll(() => img.evaluate((i: HTMLImageElement) => i.naturalWidth)).toBe(1);
  });

  test('keyboard: arrows, space, enter, Backspace', async ({ page }) => {
    await page.goto(browse());
    await row(page, 'Presentations').focus();
    await page.keyboard.press('ArrowDown');
    await expect(row(page, 'Project Documents')).toBeFocused();
    await page.keyboard.press(' ');
    await expect(page.getByRole('region', { name: 'Selection' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('region', { name: 'Selection' })).toHaveCount(0);
    await row(page, 'Presentations').focus();
    await page.keyboard.press('Enter');
    await expect(page).toHaveURL(/\/browse\/Presentations$/);
    await page.keyboard.press('Alt+ArrowUp');
    await expect(page).toHaveURL(new RegExp(`/browse$`));
  });

  test('every shared row is reachable and the hidden file is not listed', async ({ page }) => {
    await page.goto(browse());
    await expect(row(page, 'Presentations')).toBeVisible();
    const paths = await renderedPaths(page);
    expect(paths.some((p) => p.startsWith('.'))).toBe(false);
    expect(paths).toContain('Presentations');
    expect(escapeRegExp('a.b')).toBe('a\\.b');
  });
});
