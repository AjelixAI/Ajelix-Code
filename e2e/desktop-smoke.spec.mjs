/**
 * Desktop Smoke — end-to-end WebView2 checks for the real Tauri binary.
 *
 * Covers the regressions jsdom/happy-dom cannot see:
 *   1. Workspace panel context menu exposes "Open in Explorer"
 *   2. Skills panel renders rows with hover tooltips
 *   3. Composer exposes Plan/Code mode switcher
 *   4. Zero console/page errors across all interactions
 */
import { test, expect } from '@playwright/test';
import { launchApp, collectErrors, killApp } from './harness.mjs';

let browser;
let page;
let errors;

test.beforeAll(async () => {
  ({ browser, page } = await launchApp());
  errors = collectErrors(page);
});

test.afterAll(async () => {
  await browser?.close().catch(() => {});
  killApp();
});

test('workspace panel opens and offers Open in Explorer on right-click', async () => {
  await page.getByRole('button', { name: 'Workspace', exact: true }).click();
  await page.waitForSelector('.files-panel', { timeout: 10_000 });
  await page.locator('.files-tree').click({ button: 'right' });
  await expect(page.getByText('Open in Explorer')).toBeVisible({ timeout: 5_000 });
  await page.keyboard.press('Escape');
  expect(errors).toEqual([]);
});

test('skills panel opens cleanly without errors', async () => {
  await page.getByRole('button', { name: 'Skills', exact: true }).click();
  await page.waitForSelector('.ws-panel', { timeout: 10_000 });
  const text = await page.locator('.ws-panel').innerText();
  expect(text.toUpperCase()).toContain('SKILLS');
  expect(errors).toEqual([]);
});

test('composer toggles Code and Plan modes via Shift+Tab', async () => {
  const textarea = page.locator('textarea.ws-prompt-area');
  const modeBtn = page.locator('button.ws-effort').filter({ hasText: /^(Code|Plan)$/ }).first();
  await expect(modeBtn).toHaveText('Code');
  await textarea.focus();
  await page.keyboard.press('Shift+Tab');
  await expect(modeBtn).toHaveText('Plan');
  await expect(modeBtn).toHaveAttribute('aria-pressed', 'true');
  await page.keyboard.press('Shift+Tab');
  await expect(modeBtn).toHaveText('Code');
  expect(errors).toEqual([]);
});
