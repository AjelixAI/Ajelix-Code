/**
 * Launches the installed AjelixCode and attaches Playwright to its WebView.
 *
 * The app is a Tauri window: its frontend calls Rust through `invoke`, which no
 * plain browser provides. Driving a browser against the Vite dev server would
 * exercise fixtures and never the shipped binary, so this launches the real
 * executable with `--remote-debugging-port` and attaches over CDP.
 *
 * Requirements:
 *   - the app is installed (LOCALAPPDATA/AjelixCode/ajelix-code.exe)
 *   - the account is signed in (the shell is gated by an auth probe)
 *   - nothing else is listening on the debug port
 */
import { chromium } from '@playwright/test';
import { spawn, execSync } from 'node:child_process';
import path from 'node:path';
import fs from 'node:fs';

export const PORT = Number(process.env.AJELIX_CDP_PORT || 9333);

export function appExe() {
  const override = process.env.AJELIX_APP_EXE;
  if (override) return override;
  const local = process.env.LOCALAPPDATA;
  if (!local) throw new Error('LOCALAPPDATA is not set; pass AJELIX_APP_EXE');
  const exe = path.join(local, 'AjelixCode', 'ajelix-code.exe');
  if (!fs.existsSync(exe)) {
    throw new Error(
      `The app is not installed at ${exe}.\n` +
      `Install it, or set AJELIX_APP_EXE to a built binary.`
    );
  }
  return exe;
}

async function debuggerUp(timeoutMs = 45_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/version`);
      if (r.ok) return true;
    } catch { /* not up yet */ }
    await new Promise((r) => setTimeout(r, 500));
  }
  return false;
}

/** Kill any running instance: the debug port is per-process, and a second
 *  instance would only focus the first. */
export function killApp() {
  // Wait for the process to actually disappear AND for the debug port to stop
  // answering. Returning as soon as `Stop-Process` is issued left the previous
  // WebView attached, so a later spec connected to the OLD window: tests passed
  // alone and failed in a full run, which reads as a product bug and is not.
  try {
    execSync(
      'powershell -NoProfile -Command "' +
      'Get-Process ajelix-code -ErrorAction SilentlyContinue | Stop-Process -Force; ' +
      'for (\$i=0; \$i -lt 40; \$i++) { ' +
      '  if (-not (Get-Process ajelix-code -ErrorAction SilentlyContinue)) { break }; ' +
      '  Start-Sleep -Milliseconds 250 }' +
      '"',
      { stdio: 'ignore' }
    );
  } catch { /* nothing running */ }
  // The port must be free before the next launch claims it.
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    try {
      execSync(`powershell -NoProfile -Command "(Test-NetConnection -ComputerName 127.0.0.1 -Port ${PORT} -InformationLevel Quiet -WarningAction SilentlyContinue) | Out-Null; exit 0"`,
        { stdio: 'ignore' });
      break;
    } catch { /* retry */ }
  }
}

/**
 * Launch, attach, return { browser, page }.
 *
 * The page is the app window itself (`http://tauri.localhost/`), so selectors
 * match what a user sees.
 */
export async function launchApp() {
  killApp();
  await new Promise((r) => setTimeout(r, 1500));

  const child = spawn(appExe(), [], {
    detached: true,
    stdio: 'ignore',
    env: {
      ...process.env,
      // WebView2 reads this and forwards it to the renderer.
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}`,
    },
  });
  child.unref();

  if (!(await debuggerUp())) {
    throw new Error(`The app did not expose a debugger on ${PORT}. Is it installed and launchable?`);
  }

  const browser = await chromium.connectOverCDP(`http://127.0.0.1:${PORT}`);
  const ctx = browser.contexts()[0];
  // Wait for the app window rather than a devtools target.
  let page = null;
  for (let i = 0; i < 40; i++) {
    const pages = ctx.pages().filter((p) => !p.url().startsWith('devtools://'));
    page = pages.find((p) => p.url().includes('tauri.localhost')) || pages[0];
    if (page) break;
    await new Promise((r) => setTimeout(r, 500));
  }
  if (!page) throw new Error('No app window appeared');

  await page.waitForLoadState('domcontentloaded').catch(() => {});
  page.setDefaultTimeout(15_000);
  return { browser, page };
}

/** Collect console/page errors for the length of a test, so a broken render
 *  fails the test instead of passing silently. */
export function collectErrors(page) {
  const errors = [];
  page.on('pageerror', (e) => errors.push('pageerror: ' + e.message));
  page.on('console', (m) => {
    if (m.type() === 'error') errors.push('console: ' + m.text());
  });
  return errors;
}
