// Cancellation must acknowledge teardown before the queued follow-up starts.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

class FakeEventSource {
  constructor(url) { this.url = url; this.closed = false; }
  addEventListener() {}
  close() { this.closed = true; }
}

let store;
let resolveCancel;
let messagePosts;

beforeEach(async () => {
  vi.resetModules();
  messagePosts = [];
  vi.stubGlobal('EventSource', FakeEventSource);
  vi.stubGlobal('crypto', { randomUUID: () => 'id-' + Math.random().toString(36).slice(2, 8) });
  const storeMap = new Map();
  vi.stubGlobal('localStorage', {
    getItem: key => storeMap.get(key) ?? null,
    setItem: (key, value) => storeMap.set(key, String(value)),
    removeItem: key => storeMap.delete(key),
  });
  vi.stubGlobal('fetch', vi.fn((url, init = {}) => {
    if (url.includes('/cancel')) {
      return new Promise(resolve => { resolveCancel = () => resolve(new Response(null, { status: 204 })); });
    }
    if (url.includes('/messages')) {
      messagePosts.push(JSON.parse(init.body));
      return Promise.resolve(new Response(JSON.stringify({ runId: 'run-2', chatId: 'chat-1' }), { status: 200 }));
    }
    return Promise.resolve(new Response('{}', { status: 200 }));
  }));
  setActivePinia(createPinia());
  const mod = await import('../stores/chat.js');
  store = mod.useChatStore();
  store.chatId = 'chat-1';
  store.isStreaming = true;
  store.queueFollowUp('follow up');
});

afterEach(() => vi.unstubAllGlobals());

describe('cancelStream', () => {
  it('waits for the cancellation response before draining the queue', async () => {
    store.cancelStream();
    await Promise.resolve();
    expect(messagePosts).toHaveLength(0);
    expect(store.queuedMessages).toHaveLength(1);

    resolveCancel();
    for (let i = 0; i < 5; i++) await new Promise(resolve => setTimeout(resolve, 0));
    expect(messagePosts).toHaveLength(1);
    expect(messagePosts[0].content).toBe('follow up');
    expect(store.queuedMessages).toHaveLength(0);
  });
});
