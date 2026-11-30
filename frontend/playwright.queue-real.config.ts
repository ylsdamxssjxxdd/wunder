import {defineConfig} from '@playwright/test';

export default defineConfig({
  testDir: './tests/e2e',
  testMatch: 'thread-queue-real.spec.ts',
  timeout: 300_000,
  expect: {timeout: 15_000},
  workers: 1,
  outputDir: '../temp/queue-evidence/playwright',
  reporter: 'list',
  use: {
    baseURL: 'http://127.0.0.1:4181',
    locale: 'zh-CN',
    launchOptions: process.env.WUNDER_E2E_CHROMIUM
      ? {executablePath: process.env.WUNDER_E2E_CHROMIUM}
      : undefined,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
    video: 'off'
  },
  webServer: {
    command:
      'FIXTURE_PORT=4181 cargo run --manifest-path ../Cargo.toml -p wunder-runtime --features sqlite-storage --example thread_queue_fixture',
    url: 'http://127.0.0.1:4181/fixture/state',
    timeout: 300_000,
    reuseExistingServer: false
  }
});
