// Playwright config for the REAL app over the DevTools protocol.
//
// Why not use Playwright's own browser: the product IS a Tauri window. Its UI
// talks to Rust through `invoke`, which does not exist in a plain browser, so a
// browser-driven suite would test fixtures and never the thing that ships. The
// app is launched with a remote-debugging port and Playwright attaches to that
// WebView, so every assertion runs against the real binary, real auth, real
// workspace.
//
// One worker: there is ONE app profile and ONE signed-in account. Parallel
// workers would fight over the same window, the same composer and the same
// workspace files, which produces flaky failures that look like product bugs.
import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: './e2e',
  timeout: 120_000,
  expect: { timeout: 15_000 },
  fullyParallel: false,
  workers: 1,
  retries: 0,
  reporter: [['list']],
  use: {
    trace: 'off',
    screenshot: 'only-on-failure',
    video: 'off',
  },
});
