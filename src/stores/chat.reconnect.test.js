// Stores/chat.js reconnect-on-open contract (Tier 1 stability).
// GET /api/chats/:id returns isActive (camelCase — ChatsEndpoints.cs:190).
// loadHistory must attach SSE exactly when the run is live AND this tab is
// not already streaming it — never otherwise. Mock the transport boundary
// (EventSource + global fetch which utils/api.js drives), assert on attach.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

const eventSourceInstances = [];
class FakeEventSource {
  constructor(url) {
    this.url = url;
    this.listeners = {};
    this.closed = false;
    eventSourceInstances.push(this);
  }
  addEventListener(ev, fn) { (this.listeners[ev] ||= []).push(fn); }
  close() { this.closed = true; }
}

let fetchRoutes;
function route(pattern, handler) { fetchRoutes.push([pattern, handler]); }
function fakeFetch(url) {
  for (const [pattern, handler] of fetchRoutes) {
    if (url.includes(pattern)) {
      return Promise.resolve({
        ok: true, status: 200,
        text: () => Promise.resolve(JSON.stringify(handler())),
      });
    }
  }
  return Promise.resolve({ ok: false, status: 404, text: () => Promise.resolve('') });
}

let store;
beforeEach(async () => {
  vi.resetModules();
  eventSourceInstances.length = 0;
  fetchRoutes = [];
  vi.stubGlobal('EventSource', FakeEventSource);
  vi.stubGlobal('fetch', fakeFetch);
  vi.stubGlobal('crypto', { getRandomValues: () => new Uint8Array(16), randomUUID: () => 'u' + Math.random().toString(36).slice(2, 8) });
  const storeMap = new Map();
  vi.stubGlobal('localStorage', {
    getItem: (k) => storeMap.get(k) ?? null,
    setItem: (k, v) => storeMap.set(k, String(v)),
    removeItem: (k) => storeMap.delete(k),
  });
  setActivePinia(createPinia());
  const mod = await import('../stores/chat.js');
  store = mod.useChatStore();
  store.chats = [{ id: 'chat-1', topic: 'T' }];
});
afterEach(() => {
  // Restore EVERY stubbed global: under --isolate=false (or any shared
  // worker) the fake localStorage otherwise leaks into later files —
  // happy-dom suites then hit `localStorage.clear is not a function`.
  vi.unstubAllGlobals();
});

describe('reconnect-on-open', () => {
  it('attaches SSE when isActive is true and tab is not streaming', async () => {
    route('/api/chats/chat-1', () => ({ topic: 'T', todos: null, isActive: true, messages: [] }));
    await store.loadHistory('chat-1', 'T');
    expect(eventSourceInstances).toHaveLength(1);
    expect(eventSourceInstances[0].url).toContain('/api/agent/chat-1/stream');
  });

  it('does not attach when isActive is false', async () => {
    route('/api/chats/chat-1', () => ({ topic: 'T', todos: null, isActive: false, messages: [] }));
    await store.loadHistory('chat-1', 'T');
    expect(eventSourceInstances).toHaveLength(0);
  });

  it('does not attach when the tab is already streaming', async () => {
    route('/api/chats/chat-1', () => ({ topic: 'T', todos: null, isActive: true, messages: [] }));
    store.isStreaming = true;
    await store.loadHistory('chat-1', 'T');
    expect(eventSourceInstances).toHaveLength(0);
  });

  // The Tasks panel showed "No tasks yet" while a run was visibly working.
  // Todos hydration used to sit inside the !streamingNow block, so opening a
  // chat whose run was already going skipped it entirely — the list only
  // appeared later, when a todo_updated event happened to arrive.
  it('hydrates todos even while this tab is streaming', async () => {
    route('/api/chats/chat-1', () => ({
      topic: 'T', isActive: true, messages: [],
      todos: [
        { id: 't1', content: 'Renumber pages', status: 'completed', priority: 'medium' },
        { id: 't2', content: 'Ship the deck', status: 'in_progress', priority: 'high' },
      ],
    }));
    store.isStreaming = true;             // mid-run: the guard that used to skip todos
    await store.loadHistory('chat-1', 'T');

    expect(store.todos).toHaveLength(2);
    expect(store.todos[1].content).toBe('Ship the deck');
  });

  it('restores persisted history while streaming and preserves live-only rows', async () => {
    route('/api/chats/chat-1', () => ({
      topic: 'T', isActive: true,
      messages: [{ id: 'stale', role: 'assistant', content: 'from the GET' }],
      todos: [],
    }));
    store.isStreaming = true;
    store.messages = [{ id: 'live', role: 'assistant', content: 'from the stream' }];
    store.currentPlaceholder = { id: 'live-placeholder', role: 'assistant', content: 'working', tools: [] };

    await store.loadHistory('chat-1', 'T');

    expect(store.messages.map(m => m.id)).toEqual(['stale', 'live']);
    expect(store.currentPlaceholder.id).toBe('live-placeholder');
  });

  it('restores persisted tool cards while streaming', async () => {
    route('/api/chats/chat-1', () => ({
      topic: 'T', isActive: true,
      messages: [
        { Role: 'assistant', Content: 'step one', ToolCalls: [{ id: 'tc1', function: { name: 'read_file', arguments: '{}' } }], CreatedAt: '2026-09-08T12:00:00Z' },
        { Role: 'tool', ToolCallId: 'tc1', Content: 'image data', Name: 'read_file', CreatedAt: '2026-09-08T12:00:01Z' },
      ],
      todos: [],
    }));
    store.isStreaming = true;
    store.messages = [];
    store.currentPlaceholder = { id: 'live-placeholder', role: 'assistant', content: 'working', tools: [] };

    await store.loadHistory('chat-1', 'T');

    expect(store.messages).toHaveLength(1);
    expect(store.messages[0].tools[0].name).toBe('read_file');
    expect(store.messages[0].tools[0].result).toBe('image data');
    expect(store.currentPlaceholder.id).toBe('live-placeholder');
  });

  it('row swap still works without an isActive field (legacy wire)', async () => {
    route('/api/chats/chat-1', () => ({ topic: 'Legacy', messages: [] }));
    await store.loadHistory('chat-1', 'T');
    expect(eventSourceInstances).toHaveLength(0);
    expect(store.activeTopic).toBe('Legacy');
  });
});
