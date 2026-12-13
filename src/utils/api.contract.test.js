// Contract gate between the Vue transport shim (`src/utils/api.js`), the
// Rust Tauri command registry (`src-tauri/src/lib.rs`), and the desktop CSP
// (`src-tauri/tauri.conf.json`). Prevents silent IPC drift and CSP regressions.
import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const repoRoot = path.resolve(import.meta.dirname, '..', '..');

describe('Desktop IPC & CSP contract', () => {
  it('every Tauri command invoked by api.js is registered in src-tauri/src/lib.rs', () => {
    const apiSrc = readFileSync(path.join(repoRoot, 'src', 'utils', 'api.js'), 'utf8');
    const libSrc = readFileSync(path.join(repoRoot, 'src-tauri', 'src', 'lib.rs'), 'utf8');

    const registered = new Set();
    const handlerBlock = libSrc.match(/tauri::generate_handler!\[([\s\S]*?)\]/);
    expect(handlerBlock).toBeTruthy();
    for (const m of handlerBlock[1].matchAll(/(?:commands|preview)::([a-z0-9_]+)/g)) {
      registered.add(m[1]);
    }

    const invoked = new Set();
    for (const m of apiSrc.matchAll(/\bcommand\(\s*['"]([a-z0-9_]+)['"]/g)) {
      invoked.add(m[1]);
    }
    expect(invoked.size).toBeGreaterThan(20);

    const missing = [...invoked].filter(name => !registered.has(name));
    expect(missing).toEqual([]);
  });

  it('tauri.conf.json CSP permits PDF worker, blob fetches, and WASM decoders', () => {
    const conf = JSON.parse(
      readFileSync(path.join(repoRoot, 'src-tauri', 'tauri.conf.json'), 'utf8'),
    );
    const csp = conf?.app?.security?.csp || '';
    expect(csp).toContain("worker-src 'self' blob:");
    expect(csp).toContain("'wasm-unsafe-eval'");
    expect(csp).toMatch(/connect-src[^;]*'self'/);
    expect(csp).toMatch(/connect-src[^;]*blob:/);
  });
});
