import type { Locator, Page } from '@playwright/test';

export const share = () => ({
  id: process.env.AD_E2E_ID as string,
  token: process.env.AD_E2E_TOKEN as string,
  base: process.env.AD_E2E_BASE as string,
});

export const locked = () => ({
  id: process.env.AD_E2E_PW_ID as string,
  token: process.env.AD_E2E_PW_TOKEN as string,
  base: process.env.AD_E2E_PW_BASE as string,
  password: process.env.AD_E2E_PASSWORD as string,
});

/** URL of the explorer at `vpath` (each segment percent-encoded). */
export function browse(vpath = ''): string {
  const tail = vpath === '' ? '' : `/${vpath.split('/').map(encodeURIComponent).join('/')}`;
  return `/s/${share().id}/browse${tail}`;
}

/** Table row (or tile) whose accessible name contains `name`. */
export function row(page: Page, name: string): Locator {
  return page.getByRole('row', { name: new RegExp(escapeRegExp(name)) });
}

export function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** Opens a folder from the current listing (double-click, like a file manager). */
export async function openFolder(page: Page, name: string): Promise<void> {
  await row(page, name).first().dblclick();
}

/** vpaths of every rendered row, in DOM order. */
export async function renderedPaths(page: Page): Promise<string[]> {
  return page
    .locator('[data-vpath]')
    .evaluateAll((els) => els.map((e) => e.getAttribute('data-vpath') ?? ''));
}
