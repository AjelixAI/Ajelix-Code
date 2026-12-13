// @vitest-environment happy-dom
// The model catalog must contain each model ONCE.
//
// Both catalog surfaces now read the same platform catalog: the per-provider
// list and the official list return the same rows. Concatenating them put every
// model in the picker twice ("Amber", "Amber · official"), which reads as a bug
// and makes the Agentic filter impossible to trust.
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

const MODELS = [
  { modelId: 'ajelix-amber', displayName: 'Amber', category: 'Agentic', contextWindow: 1048576 },
  { modelId: 'ajelix-asr', displayName: 'ASR', category: 'Audio', contextWindow: null },
];
const OFFICIAL = { cacheDiscountPercent: 10, models: [
  { modelId: 'ajelix-amber', displayName: 'Amber', category: 'Agentic', enabled: true, defaultMaxContextTokens: 1048576 },
  { modelId: 'ajelix-asr', displayName: 'ASR', category: 'Audio', enabled: true },
] };

let store;
beforeEach(async () => {
  vi.resetModules();
  globalThis.__urls = [];
  vi.stubGlobal('fetch', (url, init) => {
    globalThis.__urls.push(String(url));
    // Order matters: '/llm/providers/ajelix/models' ALSO contains '/models', so
    // the per-provider case must be matched before the providers list.
    const u = String(url);
    const body = u.endsWith('/llm/official') ? OFFICIAL
      : u.includes('/providers/') && u.endsWith('/models') ? MODELS
      : [{ id: 'ajelix', displayName: 'Ajelix Cloud' }];
    return Promise.resolve({ ok: true, status: 200, text: () => Promise.resolve(JSON.stringify(body)) });
  });
  const map = new Map();
  vi.stubGlobal('localStorage', {
    getItem: (k) => map.get(k) ?? null, setItem: (k, v) => map.set(k, String(v)), removeItem: (k) => map.delete(k),
  });
  // Force the browser fetch path: api.js prefers the Tauri dispatcher when
  // __TAURI_INTERNALS__ exists, and the dispatcher has no handler under jsdom.
  delete window.__TAURI_INTERNALS__;
  setActivePinia(createPinia());
  const mod = await import('../stores/chat.js');

  store = mod.useChatStore();
});
afterEach(() => vi.unstubAllGlobals());

describe('model catalog', () => {
  it('lists each model once even though both surfaces return it', async () => {
    await store.loadModelCatalog();
    const ids = store.modelCatalog.map(m => m.id);
    expect(ids).toEqual([...new Set(ids)]);
    expect(ids).toContain('ajelix-amber');
  });

  it('keeps the category so pickers can filter to Agentic', async () => {
    await store.loadModelCatalog();
    const amber = store.modelCatalog.find(m => m.id === 'ajelix-amber');
    expect(amber.category).toBe('Agentic');
    const asr = store.modelCatalog.find(m => m.id === 'ajelix-asr');
    expect(asr.category).toBe('Audio');
  });
});
