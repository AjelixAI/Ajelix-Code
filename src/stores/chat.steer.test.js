// Active-run steering transport and server-echoed user rows.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

let store;
let calls;
let sources;

class FakeEventSource {
  constructor(url) {
    this.url = url;
    this.listeners = new Map();
    sources.push(this);
  }
  addEventListener(type, handler) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push(handler);
  }
  emit(type, data) {
    for (const handler of this.listeners.get(type) || []) handler({ data });
  }
  close() {}
}

beforeEach(async () => {
  vi.resetModules();
  calls = [];
  sources = [];
  vi.stubGlobal('EventSource', FakeEventSource);
  vi.stubGlobal('fetch', vi.fn(async (url, init) => {
    calls.push({ url, init });
    const body = url.includes('/messages')
      ? { chatId: 'chat-1', runId: 'run-1' }
      : { status: 'steered' };
    return new Response(JSON.stringify(body), { status: 200 });
  }));
  vi.stubGlobal('crypto', {
    getRandomValues: () => new Uint8Array(16),
    randomUUID: () => 'u-' + Math.random().toString(36).slice(2, 8),
  });
  const box = new Map();
  vi.stubGlobal('localStorage', {
    getItem: (key) => box.get(key) ?? null,
    setItem: (key, value) => box.set(key, String(value)),
    removeItem: (key) => box.delete(key),
  });
  setActivePinia(createPinia());
  const mod = await import('../stores/chat.js');
  store = mod.useChatStore();
});

afterEach(() => vi.unstubAllGlobals());

describe('chat.steer', () => {
  it('POSTs trimmed text to the chat steering endpoint', async () => {
    store.chatId = 'chat-1';

    await store.steer('  use a different layout  ');

    const post = calls.find(call => call.url.includes('/steer'));
    expect(post).toBeTruthy();
    expect(post.url).toBe('/api/agent/chat-1/steer');
    expect(post.init.method).toBe('POST');
    expect(JSON.parse(post.init.body)).toEqual({ content: 'use a different layout' });
  });

  it('ignores empty messages', async () => {
    store.chatId = 'chat-1';
    await store.steer('   ');
    expect(calls).toHaveLength(0);
  });

  it('surfaces transport failure in the store error', async () => {
    store.chatId = 'chat-1';
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify({ error: 'boom' }), { status: 500 })));

    await expect(store.steer('hello')).resolves.toBeUndefined();
    expect(store.error).toBe('boom');
  });

  it('appends the complete supplied user_message row with steered=true', async () => {
    store.chatId = 'chat-1';
    await store.sendMessage('start the run');
    const source = sources.at(-1);
    expect(source).toBeTruthy();
    const supplied = {
      id: 'server-steer-1',
      role: 'user',
      content: 'actually use the compact layout',
      createdAt: 12345,
      parentMessageId: 'server-parent-1',
      version: null,
    };

    source.emit('user_message', JSON.stringify(supplied));

    expect(store.messages.at(-1)).toEqual({ ...supplied, steered: true });
    expect(store.messages.at(-1).id).toBe('server-steer-1');
  });
});
