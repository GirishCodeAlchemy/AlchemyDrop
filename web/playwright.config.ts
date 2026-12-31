import { defineConfig, devices } from '@playwright/test';

/** The E2E harness starts real `alchemydrop share` processes (see e2e/global-setup.ts). */
export const PORT_MAIN = Number(process.env.AD_E2E_PORT ?? 47950);
export const PORT_PASSWORD = PORT_MAIN + 1;

export default defineConfig({
  testDir: './e2e',
  globalSetup: './e2e/global-setup.ts',
  timeout: 60_000,
  expect: { timeout: 10_000 },
  workers: 2,
  retries: 0,
  reporter: [['list']],
  outputDir: 'test-results',
  use: {
    baseURL: `http://127.0.0.1:${PORT_MAIN}`,
    trace: 'retain-on-failure',
    acceptDownloads: true,
  },
  projects: [
    {
      name: 'chromium',
      use: { ...devices['Desktop Chrome'], storageState: 'e2e/.auth/state.json' },
      testIgnore: /mobile\.spec\.ts/,
    },
    {
      name: 'webkit',
      use: { ...devices['Desktop Safari'], storageState: 'e2e/.auth/state.json' },
      testIgnore: /mobile\.spec\.ts/,
    },
    {
      name: 'mobile-safari',
      use: { ...devices['iPhone 14'], storageState: 'e2e/.auth/state.json' },
      testMatch: /mobile\.spec\.ts/,
    },
  ],
});
