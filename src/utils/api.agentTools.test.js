// @vitest-environment node
// The agent tool contract, both directions.
//
// Opt-out means `disabledTools` is the ONLY thing that decides which tools an
// agent cannot call, so it must survive editor → api.js → Rust and back.
//
// NODE environment on purpose: api.js installs a desktop transport at module
// scope. Under happy-dom that install leaks into later test files and broke
// FilePanel's upload/search tests in the full run — they passed alone and
// failed together. Node has no `window`, so the install is a no-op.
import { describe, it, expect, vi } from 'vitest';

vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));
vi.mock('@tauri-apps/plugin-updater', () => ({ check: vi.fn() }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn() }));

const { __agentMappers } = await import('./api.js');

describe('agent tool mapping', () => {
  it('carries disabledTools to the backend', () => {
    const out = __agentMappers.nativeAgent({ displayName: 'X', disabledTools: ['Bash', 'web_search'] }, 'id-1');
    expect(out.disabledTools).toEqual(['bash', 'web_search']);
  });

  it('defaults to no denials, so every tool is enabled', () => {
    const out = __agentMappers.nativeAgent({ displayName: 'X' }, 'id-2');
    expect(out.disabledTools).toEqual([]);
  });

  it('keeps an existing denial list when the payload omits it', () => {
    const out = __agentMappers.nativeAgent({ displayName: 'X' }, 'id-3', { disabledTools: ['write_file'] });
    expect(out.disabledTools).toEqual(['write_file']);
  });

  it('surfaces disabledTools back to the editor', () => {
    const body = __agentMappers.agentBody({ id: 'a', name: 'A', tools: ['bash'], disabledTools: ['bash'] });
    expect(body.disabledTools).toEqual(['bash']);
  });
});
