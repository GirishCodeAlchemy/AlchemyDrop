import { expect, test } from '@playwright/test';
import { locked, row, share } from './helpers';

// These tests start without a session cookie.
test.use({ storageState: { cookies: [], origins: [] } });

test.describe('unlocking a share', () => {
  test('the token in the URL fragment opens a session and is removed from the address bar', async ({
    page,
  }) => {
    const { id, token } = share();
    await page.goto(`/s/${id}#k=${token}`);
    await expect(page.getByRole('grid', { name: 'Shared files' })).toBeVisible();
    expect(new URL(page.url()).hash).toBe('');
    await page.reload();
    await expect(page.getByRole('grid')).toBeVisible(); // the cookie keeps working
  });

  test('without the fragment (and without a session) nothing is revealed', async ({ page }) => {
    await page.goto(`/s/${share().id}`);
    await expect(page.getByText('Your session ended')).toBeVisible();
    await expect(page.getByRole('grid')).toHaveCount(0);
  });

  test('a wrong token or unknown share looks the same: nothing here', async ({ page }) => {
    await page.goto(`/s/${share().id}#k=not-the-token`);
    await expect(page.getByText('Nothing here')).toBeVisible();
    await page.goto('/s/doesnotexist#k=whatever');
    await expect(page.getByText('Nothing here')).toBeVisible();
  });

  test('a password-protected share asks for the password', async ({ page }) => {
    const l = locked();
    await page.goto(`${l.base}/s/${l.id}#k=${l.token}`);
    await expect(page.getByRole('heading', { name: /This share is protected/ })).toBeVisible();
    await page.getByLabel('Password').fill('wrong');
    await page.getByRole('button', { name: 'Unlock' }).click();
    await expect(page.getByRole('alert')).toContainText('Wrong password');
    await page.getByLabel('Password').fill(l.password);
    await page.getByRole('button', { name: 'Unlock' }).click();
    await expect(row(page, 'files5')).toBeVisible();
    expect(new URL(page.url()).hash).toBe('');
  });
});
