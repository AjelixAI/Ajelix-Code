// Graceful steering: the active run receives only a stop signal while text
// waits in the local FIFO. Each done drains one item as an ordinary user run.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

let store;
let calls;
let sources;
let steerResponse;
let historyMessages;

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
  emit(type, data = '{}') {
    for (const handler of this.listeners.get(type) || []) handler({ data });
  }
  close() {}
}

beforeEach(async () => {
  vi.resetModules();
  calls = [];
  sources = [];
  steerResponse = { chatId: 'chat-1', status: 'steered' };
  historyMessages = [];
  vi.stubGlobal('EventSource', FakeEventSource);
  vi.stubGlobal('fetch', vi.fn(async (url, init) => {
    calls.push({ url, init });
    if (url.includes('/steer')) {
      return new Response(JSON.stringify(steerResponse), { status: 202 });
    }
    if (url.includes('/messages')) {
      return new Response(JSON.stringify({ chatId: 'chat-1', runId: 'run-1', status: 'running' }), { status: 202 });
    }
    if (url === '/api/chats/chat-1') {
      return new Response(JSON.stringify({
        id: 'chat-1', topic: 'Chat', messages: historyMessages,
        isActive: true, hasMore: false, todos: [],
      }), { status: 200 });
    }
    return new Response(JSON.stringify({}), { status: 200 });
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

describe('graceful steering queue', () => {
  it('queues trimmed text and posts only the stop signal, without a premature user row', async () => {
    store.chatId = 'chat-1';

    const result = await store.steer('  use a different layout  ');

    expect(result).toMatchObject({ text: 'use a different layout', started: false });
    expect(store.queuedMessages.map(q => q.text)).toEqual(['use a different layout']);
    expect(store.messages).toHaveLength(0);
    expect(calls.filter(call => call.url.includes('/messages'))).toHaveLength(0);
    const post = calls.find(call => call.url.includes('/steer'));
    expect(post).toBeTruthy();
    expect(post.url).toBe('/api/agent/chat-1/steer');
    expect(post.init.method).toBe('POST');
    expect(JSON.parse(post.init.body)).toEqual({ content: 'use a different layout' });
  });

  it('ignores empty messages without queueing or posting', async () => {
    store.chatId = 'chat-1';

    expect(await store.steer('   ')).toBeNull();

    expect(store.queuedMessages).toHaveLength(0);
    expect(calls).toHaveLength(0);
  });

  it('rolls back only its queued item and surfaces a stop-signal failure', async () => {
    store.chatId = 'chat-1';
    store.queueFollowUp('keep this item');
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify({ error: 'boom' }), { status: 500 })));

    expect(await store.steer('hello')).toBeNull();

    expect(store.queuedMessages.map(q => q.text)).toEqual(['keep this item']);
    expect(store.messages).toHaveLength(0);
    expect(store.error).toBe('boom');
  });

  it('attaches to an already-ended fallback run without double-sending', async () => {
    store.chatId = 'chat-1';
    steerResponse = { chatId: 'chat-1', runId: 'run-fallback', status: 'running' };
    historyMessages = [{
      id: 'server-user-1', role: 'user', content: 'start now',
      parentMessageId: null, createdAt: 1,
    }];

    const result = await store.steer('start now');

    expect(result).toMatchObject({ text: 'start now', started: true });
    expect(store.queuedMessages).toHaveLength(0);
    expect(calls.filter(call => call.url.includes('/messages'))).toHaveLength(0);
    expect(calls.some(call => call.url === '/api/chats/chat-1')).toBe(true);
    expect(store.messages.filter(m => m.role === 'user')).toHaveLength(1);
    expect(store.messages[0].steered).toBeUndefined();
    expect(sources).toHaveLength(1);
    expect(store.isStreaming).toBe(true);
  });

  it('drains exactly one ordinary user item per done and preserves alternation', async () => {
    store.chatId = 'chat-1';
    store.queueFollowUp('first');
    store.queueFollowUp('second');

    await store.drainQueue();

    expect(store.queuedMessages.map(q => q.text)).toEqual(['second']);
    expect(store.messages.filter(m => m.role === 'user').map(m => m.content[0].text)).toEqual(['first']);
    expect(store.messages[0].steered).toBeUndefined();
    expect(store.isStreaming).toBe(true);
    expect(JSON.parse(calls.find(call => call.url.includes('/messages')).init.body).steered).toBeUndefined();

    // The same run cannot drain the next item; it waits for its own done.
    await store.drainQueue();
    expect(store.queuedMessages.map(q => q.text)).toEqual(['second']);
    expect(store.messages.filter(m => m.role === 'user')).toHaveLength(1);

    sources[0].emit('content', JSON.stringify({ content: 'answer one' }));
    sources[0].emit('done');
    await vi.waitFor(() => {
      expect(sources).toHaveLength(2);
      expect(store.queuedMessages).toHaveLength(0);
    });
    expect(store.messages.map(m => m.role)).toEqual(['user', 'assistant', 'user']);
    expect(store.messages[2].content[0].text).toBe('second');
    expect(store.isStreaming).toBe(true);

    sources[1].emit('content', JSON.stringify({ content: 'answer two' }));
    sources[1].emit('done');
    await vi.waitFor(() => expect(store.currentPlaceholder).toBeNull());
    expect(store.messages.map(m => m.role)).toEqual(['user', 'assistant', 'user', 'assistant']);
    expect(store.messages.map(m => m.content)).toEqual([
      [{ type: 'text', text: 'first' }],
      'answer one',
      [{ type: 'text', text: 'second' }],
      'answer two',
    ]);
  });
});
