// Stores/chat.js reconnect-on-open contract (Tier 1 stability).
// GET /api/chats/:id returns run snapshots (and legacy isActive).
// loadHistory must attach SSE exactly when the run is live AND this tab is
// not already streaming it — never otherwise. Mock the transport boundary
// (EventSource + global fetch which utils/api.js drives), assert on attach.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

const eventSourceInstances = [];
class FakeEventSource {
  static CLOSED = 2;
  constructor(url) {
    this.url = url;
    this.readyState = 1;
    this.listeners = {};
    this.closed = false;
    eventSourceInstances.push(this);
  }
  addEventListener(ev, fn) { (this.listeners[ev] ||= []).push(fn); }
  emit(ev, data, lastEventId = '') {
    for (const fn of this.listeners[ev] || []) fn({ data, lastEventId });
  }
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
  vi.useRealTimers();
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

describe('run-scoped stream state', () => {
  function routeHistory(getRun) {
    route('/api/chats/chat-1', () => ({
      topic: 'T', messages: [], todos: [], run: getRun(),
    }));
  }

  it.each(['Completed', 'Failed', 'Cancelled'])('applies a %s snapshot immediately with a fresh source', async (state) => {
    routeHistory(() => ({ runId: 'run-1', state: 'Running' }));
    route('/api/chats/all', () => [{ id: 'chat-1', projectId: 'p1', run: { runId: 'run-1', state } }]);
    await store.loadHistory('chat-1', 'T');
    const source = eventSourceInstances[0];
    expect(store.runningChatIds.has('chat-1')).toBe(true);

    await store.loadChats();

    expect(store.runningChatIds.has('chat-1')).toBe(false);
    expect(source.closed).toBe(false);
  });

  it('reconciles a terminal history snapshot with a live source', async () => {
    let run = { runId: 'run-1', state: 'Running' };
    routeHistory(() => run);
    await store.loadHistory('chat-1', 'T');
    const source = eventSourceInstances[0];

    run = { runId: 'run-1', state: 'Failed' };
    await store.loadHistory('chat-1', 'T', { clearQueue: false });

    expect(store.runningChatIds.has('chat-1')).toBe(false);
    expect(source.closed).toBe(false);
  });

  it('deduplicates replay and out-of-order Redis IDs while accepting forward jumps', async () => {
    routeHistory(() => ({ runId: 'run-1', state: 'Running' }));
    await store.loadHistory('chat-1', 'T');
    const source = eventSourceInstances[0];

    source.emit('content', JSON.stringify({ runId: 'run-1', content: 'hello' }), '10-1');
    source.emit('content', JSON.stringify({ runId: 'run-1', content: 'hello' }), '10-1');
    source.emit('content', JSON.stringify({ runId: 'run-1', content: ' stale' }), '9-9');
    source.emit('content', JSON.stringify({ runId: 'run-1', content: ' world' }), '12-0');
    source.emit('done', JSON.stringify({ runId: 'run-1', sequence: '13-0', state: 'Completed' }), '13-0');

    expect(store.messages.map(m => m.content)).toEqual(['hello world']);
    expect(store.runningChatIds.has('chat-1')).toBe(false);
    expect(store.isStreaming).toBe(false);
  });

  it('ignores an old source and old-run done after a newer run supersedes it', async () => {
    let run = { runId: 'run-1', state: 'Running' };
    routeHistory(() => run);
    await store.loadHistory('chat-1', 'T');
    const oldSource = eventSourceInstances[0];
    oldSource.emit('content', JSON.stringify({ runId: 'run-1', content: 'old' }), '1-0');

    run = { runId: 'run-2', state: 'Running' };
    await store.loadHistory('chat-1', 'T', { clearQueue: false });
    const newSource = eventSourceInstances[1];
    oldSource.emit('done', JSON.stringify({ runId: 'run-1', sequence: '99-0', state: 'Completed' }), '99-0');

    expect(store.isStreaming).toBe(true);
    expect(store.runningChatIds.has('chat-1')).toBe(true);
    expect(store.messages).toHaveLength(0);
    expect(newSource.closed).toBe(false);

    newSource.emit('done', JSON.stringify({ runId: 'run-2', sequence: '2-0', state: 'Completed' }), '2-0');
    expect(store.isStreaming).toBe(false);
    expect(store.runningChatIds.has('chat-1')).toBe(false);
  });

  it.each(['Completed', 'Failed', 'Cancelled'])('clears the spinner on terminal done state %s', async (state) => {
    routeHistory(() => ({ runId: 'run-1', state: 'Running' }));
    await store.loadHistory('chat-1', 'T');
    eventSourceInstances[0].emit('done',
      JSON.stringify({ runId: 'run-1', sequence: '1-0', state }), '1-0');
    expect(store.runningChatIds.has('chat-1')).toBe(false);
  });

  it('carries after and runId across a manual reconnect without marking transport failure terminal', async () => {
    routeHistory(() => ({ runId: 'run-1', state: 'Running' }));
    route('/api/me', () => ({}));
    await store.loadHistory('chat-1', 'T');
    const oldSource = eventSourceInstances[0];
    oldSource.emit('content', JSON.stringify({ runId: 'run-1', content: 'hello' }), '10-2');

    oldSource.readyState = FakeEventSource.CLOSED;
    await oldSource.onerror();

    expect(eventSourceInstances).toHaveLength(2);
    const reconnectUrl = new URL(eventSourceInstances[1].url, 'http://localhost');
    expect(reconnectUrl.searchParams.get('after')).toBe('10-2');
    expect(reconnectUrl.searchParams.get('runId')).toBe('run-1');
    expect(store.runningChatIds.has('chat-1')).toBe(true);
  });

  it('treats a raw [DONE] as Completed and finalizes once', async () => {
    routeHistory(() => ({ runId: 'run-1', state: 'Running' }));
    await store.loadHistory('chat-1', 'T');
    const source = eventSourceInstances[0];
    source.emit('content', JSON.stringify({ runId: 'run-1', content: 'once' }), '1-0');
    source.emit('done', '[DONE]', '2-0');
    source.emit('done', '[DONE]', '3-0');

    expect(store.messages.map(m => m.content)).toEqual(['once']);
    expect(store.runningChatIds.has('chat-1')).toBe(false);
  });

  it('clears isStreaming when loadHistory receives a terminal snapshot for a stale live stream', async () => {
    let run = { runId: 'run-1', state: 'Running' };
    routeHistory(() => run);
    await store.loadHistory('chat-1', 'T');
    expect(store.isStreaming).toBe(true);

    run = { runId: 'run-1', state: 'Completed' };
    await store.loadHistory('chat-1', 'T', { clearQueue: false });

    expect(store.runningChatIds.has('chat-1')).toBe(false);
    expect(store.isStreaming).toBe(false);
  });

  it('clears a background chat spinner on an unclaimed ajelix:run-done event', async () => {
    route('/api/chats/all', () => [{ id: 'bg-chat', projectId: 'p1', run: { runId: 'run-bg', state: 'Running' } }]);
    store.installResumeWatchers();
    await store.loadChats();
    expect(store.runningChatIds.has('bg-chat')).toBe(true);

    window.dispatchEvent(new CustomEvent('ajelix:run-done', {
      detail: { chatId: 'bg-chat', runId: 'run-bg', state: 'Completed', sequence: '5-0' },
    }));

    expect(store.runningChatIds.has('bg-chat')).toBe(false);
  });
});
