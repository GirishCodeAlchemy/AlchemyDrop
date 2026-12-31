import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Page } from '@playwright/test';
import { browse, locked, row } from './helpers';

async function serious(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  return results.violations
    .filter((v) => v.impact === 'serious' || v.impact === 'critical')
    .map((v) => ({
      id: v.id,
      impact: v.impact,
      nodes: v.nodes.map((n) => n.target.join(' ')).slice(0, 3),
    }));
}

test.describe('accessibility (axe)', () => {
  test('explorer: list view', async ({ page }) => {
    await page.goto(browse());
    await expect(row(page, 'Presentations')).toBeVisible();
    expect(await serious(page)).toEqual([]);
  });

  test('explorer: grid view with a selection', async ({ page }) => {
    await page.goto(browse('photos'));
    await page.getByRole('button', { name: 'Grid view' }).click();
    await expect(page.locator('.tile')).toBeVisible();
    await page.locator('.tile').click();
    await expect(page.getByRole('region', { name: 'Selection' })).toBeVisible();
    expect(await serious(page)).toEqual([]);
  });

  test('preview drawer', async ({ page }) => {
    await page.goto(browse('Project Documents'));
    await row(page, 'notes.txt').getByRole('button', { name: 'Preview notes.txt' }).click();
    await expect(page.getByRole('dialog')).toBeVisible();
    await expect(page.getByLabel('File contents')).toContainText('line one');
    expect(await serious(page)).toEqual([]);
  });

  test.describe('unlock page', () => {
    test.use({ storageState: { cookies: [], origins: [] } });
    test('has no serious violations', async ({ page }) => {
      const l = locked();
      await page.goto(`${l.base}/s/${l.id}#k=${l.token}`);
      await expect(page.getByLabel('Password')).toBeVisible();
      expect(await serious(page)).toEqual([]);
    });
  });
});
