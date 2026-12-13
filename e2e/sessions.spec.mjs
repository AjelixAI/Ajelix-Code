/**
 * Session creation — the bug that motivated this suite.
 *
 * "New session in <project>" threw `l.openChat is not a function` because the
 * sidebar called a method on the store that only existed as a component helper.
 * It broke for every project and no unit test noticed, because the failure only
 * happens when a real click reaches the real store.
 *
 * These tests click real project rows and assert the failure does not reappear:
 * no error toast, a fresh session opens, and the composer is ready.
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

/** The app surfaces failures as a toast with a summary. Any error toast during
 *  a session-create flow is the regression this suite guards. */
async function errorToast() {
  return await page.evaluate(() => {
    const t = document.querySelector('.p-toast-message-error, [class*="toast"][class*="error"], [role="alert"]');
    return t ? t.innerText.trim().slice(0, 200) : '';
  });
}

test('"New session in <project>" creates a session without erroring', async () => {
  const btn = page.getByRole('button', { name: /^New session in / }).first();
  await expect(btn, 'no project row offered "New session in"').toBeVisible();

  const before = errors.length;
  await btn.click();

  // The exact regression: a toast reading "Could not start a session" plus
  // "openChat is not a function".
  await page.waitForTimeout(2000);
  expect(await errorToast(), 'session creation raised an error toast').toBe('');

  // A composer must be present and usable after the click.
  const composer = page.locator('textarea').first();
  await expect(composer).toBeVisible();

  expect(errors.slice(before), 'console errors during session creation').toEqual([]);
});

test('session creation works for a second, different project', async () => {
  // The original bug affected EVERY project; one row is not enough evidence.
  const buttons = page.getByRole('button', { name: /^New session in / });
  const n = await buttons.count();
  test.skip(n < 2, 'only one project with a "New session in" row');

  await buttons.nth(1).click();
  await page.waitForTimeout(2000);
  expect(await errorToast(), 'second project also failed').toBe('');
  await expect(page.locator('textarea').first()).toBeVisible();
});

test('the sidebar search filters sessions without erroring', async () => {
  // Cheap adjacent check: the same store drives search, and a missing method
  // there would look identical to the openChat bug.
  const before = errors.length;
  const search = page.getByRole('button', { name: /Search sessions/i }).first();
  if (await search.count()) {
    await search.click();
    const input = page.locator('input[type="search"], input[placeholder*="Search" i]').first();
    if (await input.count()) {
      await input.fill('a');
      await page.waitForTimeout(600);
      await input.fill('');
    }
    await page.keyboard.press('Escape');
  }
  expect(errors.slice(before), 'search produced errors').toEqual([]);
});
