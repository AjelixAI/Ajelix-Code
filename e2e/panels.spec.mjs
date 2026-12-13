/**
 * Panels — every right-rail destination opens and renders real content.
 *
 * This is the cheapest high-value suite: eight buttons, and each one either
 * shows a working panel or a blank one. The assertion is deliberately weak on
 * CONTENT (panels legitimately differ by workspace) and strong on BEHAVIOUR:
 * the panel must show text, must not be an empty box, and must not throw.
 *
 * The dock is exclusive, so each test closes what the previous one opened.
 */
import { test, expect } from '@playwright/test';
import { launchApp, collectErrors, killApp } from './harness.mjs';

const PANELS = [
  { name: 'Workspace', heading: 'WORKSPACE' },
  { name: 'Changes', heading: 'CHANGES' },
  { name: 'Tasks', heading: 'TASKS' },
  { name: 'Skills', heading: 'SKILLS' },
  { name: 'Playbooks', heading: 'PLAYBOOKS' },
  { name: 'MCP', heading: 'MCP' },
  { name: 'Agents', heading: 'AGENTS' },
  { name: 'Permissions', heading: 'PERMISSIONS' },
];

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

/**
 * Close whatever the dock has open.
 *
 * Three mechanisms exist and only one works per situation:
 *   - panels render "Hide panel" in their own header (WsPanel:196)
 *   - the rail button toggles the dock
 *   - WsDock's floating close renders ONLY when no head/actions slot is passed,
 *     which the shell never does — so there is no generic close button.
 *
 * The previous helper pressed Escape and blindly re-clicked the rail button,
 * which toggled panels into an indeterminate state. Try the real affordances in
 * order and confirm against the dock's own `open` class.
 */
async function dockIsOpen() {
  return await page.evaluate(() => {
    const d = document.querySelector('.ws-dock');
    return !!d && d.classList.contains('open');
  });
}

async function closeDock() {
  for (let attempt = 0; attempt < 4; attempt++) {
    if (!(await dockIsOpen())) return;
    const hide = page.getByRole('button', { name: /Hide panel/i }).first();
    if (await hide.count()) {
      await hide.click().catch(() => {});
    } else {
      // Fallback: toggle whichever rail button reports itself pressed.
      for (const p of PANELS) {
        const b = page.getByRole('button', { name: p.name, exact: true }).first();
        if (await b.count() && (await b.getAttribute('aria-pressed')) === 'true') {
          await b.click().catch(() => {});
          break;
        }
      }
    }
    await page.waitForTimeout(400);
  }
}

for (const panel of PANELS) {
  test(`panel "${panel.name}" opens and renders`, async () => {
    const before = errors.length;
    await closeDock();

    const btn = page.getByRole('button', { name: panel.name, exact: true }).first();
    await expect(btn, `rail button for ${panel.name}`).toBeVisible();
    await btn.click();

    // The rail button must report itself pressed: that is the dock's own state,
    // independent of whatever the panel body happens to say.
    await expect(btn).toHaveAttribute('aria-pressed', 'true');

    // And the dock must contain readable text, not an empty shell.
    // `.ws-dock-body` is the panel's own content region. Assert on the panel's
    // own heading rather than a character count: a length threshold is a weak
    // proxy that also races the dock's open transition, which is why "MCP"
    // passed alone and failed in a full run. Every panel renders its title.
    await expect
      .poll(async () => {
        return await page.evaluate(() => {
          const body = document.querySelector('.ws-dock-body');
          return body ? body.innerText.trim() : '';
        });
      }, { message: `${panel.name} dock body stayed empty`, timeout: 10_000, intervals: [200] })
      .toContain(panel.heading);

    // No new console/page errors during this panel's open.
    expect(errors.slice(before), `${panel.name} produced errors`).toEqual([]);
  });
}

test('all panels leave the composer usable', async () => {
  // A dock that stays open over the composer is a harness-breaking bug: the
  // user cannot send the next message. This is exactly what blocked manual
  // testing of a real run.
  await closeDock();
  const composer = page.locator('textarea').first();
  await expect(composer).toBeVisible();
  const box = await composer.boundingBox();
  expect(box.width).toBeGreaterThan(100);
  expect(box.height).toBeGreaterThan(10);
});
