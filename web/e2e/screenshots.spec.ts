import { devices, expect, test } from '@playwright/test';
import { browse, row } from './helpers';

// Run with AD_E2E_SCREENSHOTS=1 to refresh docs/screenshots/m2-*.png.
test.skip(!process.env.AD_E2E_SCREENSHOTS, 'screenshots are opt-in');
test.skip(({ browserName }) => browserName !== 'chromium', 'one browser is enough');

const out = (name: string) => `../docs/screenshots/m2-${name}.png`;

test('desktop explorer, selection and preview', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 760 });
  await page.goto(browse());
  await expect(row(page, 'Project Documents')).toContainText(/\d+ files?/);
  await row(page, 'Presentations').click();
  await row(page, 'Financial_Data.xlsx').click({ modifiers: ['Meta'] });
  await page.screenshot({ path: out('desktop') });

  await page.goto(browse('Project Documents'));
  await row(page, 'notes.txt').getByRole('button', { name: 'Preview notes.txt' }).click();
  await expect(page.getByLabel('File contents')).toContainText('line one');
  await page.screenshot({ path: out('preview') });
});

test('mobile card list with the bottom selection bar', async ({ browser, baseURL }) => {
  const iphone = devices['iPhone 14'];
  const context = await browser.newContext({
    viewport: iphone.viewport,
    userAgent: iphone.userAgent,
    deviceScaleFactor: iphone.deviceScaleFactor,
    isMobile: true,
    hasTouch: true,
    storageState: 'e2e/.auth/state.json',
    baseURL: baseURL as string,
  });
  const page = await context.newPage();
  await page.goto(browse());
  await expect(row(page, 'Presentations')).toBeVisible();
  const card = row(page, 'files5');
  await card.dispatchEvent('pointerdown', { pointerType: 'touch', bubbles: true });
  await page.waitForTimeout(700);
  await card.dispatchEvent('pointerup', { pointerType: 'touch', bubbles: true });
  await expect(page.getByRole('region', { name: 'Selection' })).toBeVisible();
  await page.screenshot({ path: out('mobile') });
  await context.close();
});
