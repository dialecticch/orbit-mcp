import { defineConfig } from '@playwright/test';

// In CI (a public repo's nightly) nothing binary or encoded is written: no
// trace, screenshot or HTML report, only the harness's scrubbed text files.
const ci = !!process.env.CI;

// Each flow starts its own forks, curator and Orbit, so flows run one at a
// time: they share the upstream RPC budget, and a fork is slow to warm up.
export default defineConfig({
  testDir: 'tests',
  workers: 1,
  fullyParallel: false,
  retries: 0,
  timeout: 20 * 60_000,
  expect: { timeout: 60_000 },
  reporter: ci ? [['list']] : [['list'], ['html', { open: 'never', outputFolder: 'playwright-report' }]],
  outputDir: 'test-results',
  use: {
    browserName: 'chromium',
    // Full Chromium in its new headless mode: the page is checked in the browser owners use.
    channel: 'chromium',
    viewport: { width: 1180, height: 900 },
    locale: 'en-US',
    timezoneId: 'UTC',
    actionTimeout: 30_000,
    trace: ci ? 'off' : 'retain-on-failure',
    screenshot: ci ? 'off' : 'only-on-failure',
  },
});
