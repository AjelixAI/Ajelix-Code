// Issue #7 regression — Cloud chat versioning/branching. The walk classifies
// edit siblings by `version != null`; the live send path must stamp the
// version on BOTH the optimistic row and the enqueue WIRE, keyed by the
// persisted id, or edited turns render as appended continuations after reload.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

let store;
let capturedBody;

beforeEach(async () => {
  vi.resetModules();
  vi.stubGlobal('EventSource', class { addEventListener() {} close() {} });
  vi.stubGlobal('crypto', { getRandomValues: () => new Uint8Array(16), randomUUID: () => 'u' + Math.random().toString(36).slice(2, 8) });
  const storeMap = new Map();
  vi.stubGlobal('localStorage', {
    getItem: (k) => storeMap.get(k) ?? null,
    setItem: (k, v) => storeMap.set(k, String(v)),
    removeItem: (k) => storeMap.delete(k),
    clear: () => storeMap.clear(),
  });
  capturedBody = null;
  vi.stubGlobal('fetch', vi.fn(async (url, init) => {
    capturedBody = init?.body ? JSON.parse(init.body) : null;
    if (String(url).includes('/messages')) {
      return { ok: true, status: 202, text: () => Promise.resolve(JSON.stringify({ chatId: 'chat-1', jobId: 'j1' })) };
    }
    return { ok: true, status: 200, text: () => Promise.resolve(JSON.stringify({})) };
  }));
  setActivePinia(createPinia());
  const mod = await import('../stores/chat.js');
  store = mod.useChatStore();
});
afterEach(() => {
  // Restore stubbed globals — under --isolate=false the fake localStorage
  // otherwise leaks into later files (localStorage.clear is not a function).
  vi.unstubAllGlobals();
});

describe('edit-resend version stamping', () => {
  it('stamps version 1 on the edit row AND the enqueue wire', async () => {
    store.chatId = 'chat-1';
    store.messages = [
      { id: 'srv-u1', role: 'user', content: 'orig', createdAt: 1, parentMessageId: null, serverId: 'srv-u1' },
      { id: 'srv-a1', role: 'assistant', content: 'reply', createdAt: 2, parentMessageId: 'srv-u1' },
    ];
    await store.sendMessage('edited text', { editOf: { id: 'srv-u1', role: 'user', content: 'orig' } });

    // Resend content is a parts array (text + optional images), not a bare
    // string — compare the rendered text part.
    const editRow = store.messages.find(m =>
      Array.isArray(m.content) ? m.content.some(p => p.text === 'edited text') : m.content === 'edited text');
    expect(editRow).toBeTruthy();
    expect(editRow.version).toBe(1);                       // walk edit-slot gate
    expect(editRow.parentMessageId).toBe('srv-u1');        // fork from the slot root
    expect(capturedBody.version).toBe(1);                  // the SERVER row must persist it
    expect(capturedBody.parentMessageId).toBe('srv-u1');
    // Selection keyed by the persisted slot id (survives reload):
    expect(store.selectedVersions['srv-u1']).toBe(editRow.id);
  });

  it('increments the version when the DISPLAYED version is edited again', async () => {
    store.chatId = 'chat-1';
    const u1 = { id: 'srv-u1', role: 'user', content: 'orig', createdAt: 1, parentMessageId: null, serverId: 'srv-u1' };
    const e1 = { id: 'srv-e1', role: 'user', content: 'v1', createdAt: 2, parentMessageId: 'srv-u1', version: 1, serverId: 'srv-e1' };
    store.messages = [u1, e1];
    store.selectedVersions['srv-u1'] = 'srv-e1';
    // The conversation passes the selected CLONE (displayOf = slot root id):
    await store.sendMessage('v2 text', { editOf: { ...e1, displayOf: 'srv-u1' } });
    expect(capturedBody.version).toBe(2);
  });

  it('plain sends carry no version on the wire (B2C parity)', async () => {
    store.chatId = 'chat-1';
    store.messages = [
      { id: 'srv-u1', role: 'user', content: 'orig', createdAt: 1, parentMessageId: null, serverId: 'srv-u1' },
    ];
    await store.sendMessage('follow-up');
    expect(capturedBody.version).toBeUndefined();
    expect(capturedBody.parentMessageId).toBe('srv-u1');   // names the tip on the wire
  });
});
