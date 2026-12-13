// Graceful steering: the active run receives a STOP-AT-BOUNDARY signal while
// the text waits in the local FIFO. Each queued item later goes through the
// ordinary sendMessage path as its own user turn and agent run.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

let store;
let calls;
let responseStatus;

beforeEach(async () => {
  vi.resetModules();
  calls = [];
  responseStatus = 'steered';
  vi.stubGlobal('EventSource', class { addEventListener() {} close() {} });
  vi.stubGlobal('fetch', vi.fn(async (url, init) => {
    calls.push({ url, init });
    return {
      ok: true, status: 202,
      text: () => Promise.resolve(JSON.stringify({ chatId: 'chat-1', status: responseStatus })),
    };
  }));
  vi.stubGlobal('crypto', {
    getRandomValues: () => new Uint8Array(16),
    randomUUID: () => 'u-' + Math.random().toString(36).slice(2, 8),
  });
  const box = new Map();
  vi.stubGlobal('localStorage', {
    getItem: (k) => box.get(k) ?? null,
    setItem: (k, v) => box.set(k, String(v)),
    removeItem: (k) => box.delete(k),
  });
  setActivePinia(createPinia());
  const mod = await import('../stores/chat.js');
  store = mod.useChatStore();
});

afterEach(() => vi.unstubAllGlobals());

describe('graceful steering queue', () => {
  it('hands the text to the server and KEEPS the pending chip visible', async () => {
    store.chatId = 'chat-1';
    store.model = 'ajelix-amber';

    const result = await store.steer('use a different layout');

    expect(result.started).toBe(false);
    // Only the stop flag is raised. Text remains exclusively in the client
    // FIFO until a terminal event drains it through the ordinary send path.
    expect(store.queuedMessages.map(q => q.text)).toEqual(['use a different layout']);
    expect(store.messages).toHaveLength(0); // no premature user bubble
    const post = calls.find(c => c.url.includes('/messages'));
    expect(post).toBeTruthy();
    const body = JSON.parse(post.init.body);
    expect(body.content).toBe('use a different layout');
    expect(body.chatId).toBe('chat-1');
    expect(body.model).toBe('ajelix-amber');
    expect(body.clientRequestId).toBe(result.id);
  });

  it('trims and ignores an empty message', async () => {
    store.chatId = 'chat-1';
    expect(await store.steer('   ')).toBeNull();
    expect(store.queuedMessages).toHaveLength(0);
    expect(calls.filter(c => c.url.includes('/messages'))).toHaveLength(0);
  });

  it('removes the queued item and surfaces a transport failure', async () => {
    store.chatId = 'chat-1';
    vi.stubGlobal('fetch', vi.fn(async () => ({
      ok: false, status: 500,
      text: () => Promise.resolve(JSON.stringify({ error: 'boom' })),
    })));

    expect(await store.steer('hello')).toBeNull();
    expect(store.queuedMessages).toHaveLength(0);
    expect(store.error).toBeTruthy();
  });

  it('attaches without double-sending when the previous run already ended', async () => {
    store.chatId = 'chat-1';
    responseStatus = 'running';
    const result = await store.steer('start now');
    expect(result.started).toBe(true);
    expect(store.queuedMessages).toHaveLength(0);
    expect(calls.some(c => c.url === '/api/chats/chat-1')).toBe(true);
  });

  it('drains one queued item per run and re-arms only while more remain', async () => {
    store.chatId = 'chat-1';
    store.model = 'ajelix-amber';
    responseStatus = 'running';
    store.queueFollowUp('first');
    store.queueFollowUp('second');

    await store.drainQueue();

    expect(store.queuedMessages.map(q => q.text)).toEqual(['second']);
    const sends = calls.filter(c => c.url.includes('/messages'));
    expect(sends).toHaveLength(1);
    expect(JSON.parse(sends[0].init.body).steerAfter).toBe(true);

    // The active run blocks the next item. Its terminal path flips streaming
    // false and calls drainQueue again.
    await store.drainQueue();
    expect(calls.filter(c => c.url.includes('/messages'))).toHaveLength(1);
    store.isStreaming = false;
    await store.drainQueue();

    const allSends = calls.filter(c => c.url.includes('/messages'));
    expect(allSends).toHaveLength(2);
    expect(JSON.parse(allSends[1].init.body).steerAfter).toBeUndefined();
    expect(store.queuedMessages).toHaveLength(0);
  });
});
