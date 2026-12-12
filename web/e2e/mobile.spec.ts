import { expect, test } from '@playwright/test';
import { browse, row } from './helpers';

// Runs under the "iPhone 14" device profile (WebKit, touch, 390 px wide).
test.describe('mobile layout', () => {
  test('shows a card list without table headers and with 44 px touch targets', async ({ page }) => {
    await page.goto(browse());
    await expect(row(page, 'Presentations')).toBeVisible();
    await expect(page.getByRole('columnheader')).toHaveCount(0);
    const card = row(page, 'Presentations');
    await expect(card.locator('.meta-line')).toBeVisible();
    const box = await card.boundingBox();
    expect(box?.height ?? 0).toBeGreaterThanOrEqual(44);
    const check = await card.locator('.checkbox').boundingBox();
    expect(check?.width ?? 0).toBeGreaterThanOrEqual(44);
  });

  test('tapping a folder opens it; long-press selects and shows the bottom bar', async ({
    page,
  }) => {
    await page.goto(browse());
    // long-press (touch pointer held for > 500 ms) selects without opening
    const target = row(page, 'files5');
    await target.dispatchEvent('pointerdown', {
      pointerType: 'touch',
      bubbles: true,
      isPrimary: true,
    });
    await page.waitForTimeout(700);
    await target.dispatchEvent('pointerup', {
      pointerType: 'touch',
      bubbles: true,
      isPrimary: true,
    });
    const bar = page.getByRole('region', { name: 'Selection' });
    await expect(bar).toBeVisible();
    await expect(bar).toContainText('1 folder');
    const viewport = page.viewportSize();
    const barBox = await bar.boundingBox();
    expect((barBox?.y ?? 0) + (barBox?.height ?? 0)).toBeGreaterThan((viewport?.height ?? 0) - 4);
    await page.getByRole('button', { name: 'Clear' }).click();

    await row(page, 'sizes').tap();
    await expect(page).toHaveURL(/\/browse\/sizes$/);
    await expect(row(page, 's1.bin')).toBeVisible();
  });

  test('preview opens as a full-screen sheet', async ({ page }) => {
    await page.goto(browse('photos'));
    await row(page, 'pixel.png').getByRole('button', { name: 'Preview pixel.png' }).tap();
    const dialog = page.getByRole('dialog', { name: 'pixel.png' });
    await expect(dialog).toBeVisible();
    const box = await dialog.boundingBox();
    const viewport = page.viewportSize();
    expect(box?.width ?? 0).toBeGreaterThanOrEqual((viewport?.width ?? 0) - 1);
  });
});
