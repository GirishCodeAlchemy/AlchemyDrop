import { expect, test } from '@playwright/test';
import { browse, openFolder, row } from './helpers';

test('a 50,000-entry folder renders fast, loads every page on scroll, and logs no errors', async ({
  page,
  browserName,
}) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on('console', (m) => {
    if (m.type() === 'error') errors.push(m.text());
  });
  page.on('pageerror', (e) => errors.push(e.message));

  await page.goto(browse());
  await expect(row(page, 'big')).toBeVisible();

  const started = Date.now();
  await openFolder(page, 'big');
  await expect(row(page, 'file-00000.txt')).toBeVisible();
  const firstRender = Date.now() - started;
  console.log(`[${browserName}] 50k folder: first rows after ${firstRender} ms`);
  expect(firstRender).toBeLessThan(1500);
  await expect(page.getByText(/50,000 items/)).toBeVisible();

  // Collect long tasks while scrolling to the very end (Chromium only API).
  await page.evaluate(() => {
    const w = window as unknown as { __long: number[] };
    w.__long = [];
    try {
      new PerformanceObserver((list) => {
        for (const e of list.getEntries()) w.__long.push(e.duration);
      }).observe({ entryTypes: ['longtask'] });
    } catch {
      /* not supported (WebKit) */
    }
  });

  const scroller = page.locator('.scroller');
  await expect
    .poll(
      async () => {
        await scroller.evaluate((el) => {
          el.scrollTop = el.scrollHeight;
        });
        return page.locator('[data-vpath="big/file-49999.txt"]').count();
      },
      { timeout: 90_000, intervals: [50] },
    )
    .toBe(1);
  await expect(row(page, 'file-49999.txt')).toBeVisible();

  const long = await page.evaluate(() => (window as unknown as { __long: number[] }).__long);
  const worst = long.length > 0 ? Math.max(...long) : 0;
  console.log(
    `[${browserName}] long tasks while scrolling: ${long.length}, worst ${Math.round(worst)} ms`,
  );
  expect(worst).toBeLessThan(300);
  expect(errors).toEqual([]);
  // only a window of rows is in the DOM (virtualization)
  expect(await page.locator('[data-vpath]').count()).toBeLessThan(200);
});
