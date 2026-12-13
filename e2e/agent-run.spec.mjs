/**
 * A real agent turn, end to end, in the installed app.
 *
 * This is the test that separates "the UI looks right" from "the harness
 * works". It sends a prompt that REQUIRES tools and asserts that the work
 * actually happened.
 *
 * It uses a UNIQUE marker per run. An earlier version used a fixed string and
 * passed in 5.7s without any model call at all: the marker was already on the
 * page, echoed from the user's own prompt in session history. A test that can
 * pass on stale text is worse than no test, so every assertion here is anchored
 * to a value that did not exist before this run.
 *
 * Preconditions: the app is installed and the account is signed in. Without a
 * session the test fails with that reason rather than a selector timeout.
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

test.setTimeout(240_000);

test('a real turn runs tools and reports a fresh marker', async () => {
  // Unique to this run: nothing else in the app can contain it.
  const marker = 'ui' + Date.now().toString(36) + Math.random().toString(36).slice(2, 6);
  const file = `verify_${marker}.txt`;

  await expect(page.locator('textarea').first(), 'app shell did not render (signed out?)')
    .toBeVisible();

  // Baseline BEFORE sending. Anything at or below this is pre-existing history,
  // not the work this test is about to trigger.
  const stepsBefore = await page.locator('.step-row, .tcg-row').count();

  // Start a session inside a real project.
  const newInProject = page.getByRole('button', { name: /^New session in / }).first();
  if (await newInProject.count()) {
    await newInProject.click();
    await page.waitForTimeout(1500);
  }

  const composer = page.locator('textarea').first();
  await composer.click();
  await composer.fill(
    `Create a file named ${file} in the workspace containing exactly: ${marker}. ` +
    `Then read it back and tell me its contents.`
  );

  const send = page.locator('button[aria-label*="Send" i], button[title*="Send" i]').first();
  if (await send.count()) await send.click();
  else await page.keyboard.press('Control+Enter');

  // 1. The run must produce NEW step rows. Counting is anchored to the baseline,
  //    so history cannot satisfy it.
  await expect
    .poll(async () => await page.locator('.step-row, .tcg-row').count(), {
      message: 'the agent never rendered a new tool step',
      timeout: 180_000,
      intervals: [2000],
    })
    .toBeGreaterThan(stepsBefore);

  // 2. The assistant's ANSWER must contain the marker. Counting occurrences in
  //    the whole page is ambiguous: the marker appears in the echoed prompt and
  //    in the tool arguments before the model has said anything. Read only the
  //    prose the assistant produced, which is the claim under test.
  await expect
    .poll(async () => {
      return await page.evaluate(() => {
        const nodes = document.querySelectorAll('.assistant-row, .prose-wrap, .steps-prose');
        return [...nodes].map((n) => n.innerText).join('\n');
      });
    }, {
      message: 'the assistant never reported the fresh marker in its answer',
      timeout: 180_000,
      intervals: [2000],
    })
    .toContain(marker);

  // 3. No console or page errors for the whole turn.
  expect(errors, 'console/page errors during a real turn').toEqual([]);
});
