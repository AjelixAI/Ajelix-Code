// Queue display and stop-flag synchronization for client-FIFO steering.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';
import { nextTick } from 'vue';

let store;
let calls;
let box;
const tick = async () => {
  await nextTick();
  await new Promise(resolve => setTimeout(resolve, 0));
};
const flagCalls = () => calls.filter(call => call.url.includes('/steer') && call.init.method === 'PUT');

beforeEach(async () => {
  vi.resetModules();
  calls = [];
  vi.stubGlobal('EventSource', class { addEventListener() {} close() {} });
  vi.stubGlobal('fetch', vi.fn(async (url, init) => {
    calls.push({ url, init });
    return {
      ok: true,
      status: 200,
      text: () => Promise.resolve(JSON.stringify({ chatId: 'chat-1', messages: [], todos: [] })),
    };
  }));
  vi.stubGlobal('crypto', {
    getRandomValues: () => new Uint8Array(16),
    randomUUID: () => 'u-' + Math.random().toString(36).slice(2, 8),
  });
  box = new Map();
  vi.stubGlobal('localStorage', {
    getItem: key => box.get(key) ?? null,
    setItem: (key, value) => box.set(key, String(value)),
    removeItem: key => box.delete(key),
  });
  setActivePinia(createPinia());
  const mod = await import('../stores/chat.js');
  store = mod.useChatStore();
  store.chatId = 'chat-1';
});

afterEach(() => vi.unstubAllGlobals());

describe('client FIFO stop-flag display', () => {
  it('sets the flag once for a non-empty queue and clears it after the last removal', async () => {
    const first = store.queueFollowUp('first');
    await tick();
    expect(flagCalls()).toHaveLength(1);
    expect(flagCalls()[0].url).toBe('/api/agent/chat-1/steer');
    expect(JSON.parse(flagCalls()[0].init.body)).toEqual({ pending: true });

    const second = store.queueFollowUp('second');
    await tick();
    expect(flagCalls()).toHaveLength(1);
    expect(store.queuedMessages.map(item => item.text)).toEqual(['first', 'second']);

    store.removeQueued(first.id);
    await tick();
    expect(flagCalls()).toHaveLength(1);
    store.removeQueued(second.id);
    await tick();
    expect(flagCalls()).toHaveLength(2);
    expect(JSON.parse(flagCalls()[1].init.body)).toEqual({ pending: false });
    expect(store.queuedMessages).toHaveLength(0);
  });

  it('preserves independent queues and stop flags across chat switches', async () => {
    const original = store.queueFollowUp('old chat only');
    await tick();
    expect(flagCalls()).toHaveLength(1);

    await store.loadHistory('chat-2', 'Second chat');
    await tick();
    expect(store.queuedMessages).toHaveLength(0);
    expect(flagCalls().some(call => JSON.parse(call.init.body).pending === false)).toBe(false);

    store.queueFollowUp('second chat item');
    await tick();
    expect(flagCalls().some(call => call.url === '/api/agent/chat-2/steer')).toBe(true);

    vi.stubGlobal('fetch', vi.fn(async (url, init) => {
      calls.push({ url, init });
      return {
        ok: true,
        status: 200,
        text: () => Promise.resolve(JSON.stringify({
          chatId: 'chat-1', messages: [], todos: [],
          run: { runId: 'run-old', state: 'Running' },
        })),
      };
    }));
    await store.loadHistory('chat-1', 'First chat');
    await tick();
    expect(store.queuedMessages.map(item => item.text)).toEqual(['old chat only']);

    store.removeQueued(original.id);
    await tick();
    const clears = flagCalls().filter(call => JSON.parse(call.init.body).pending === false);
    expect(clears).toHaveLength(1);
    expect(clears[0].url).toBe('/api/agent/chat-1/steer');
  });

  it('restores and drains a persisted queue with the original request ID', async () => {
    store.model = 'ajelix-amber';
    const item = store.queueFollowUp('persist me');
    await tick();

    vi.resetModules();
    setActivePinia(createPinia());
    const mod = await import('../stores/chat.js');
    store = mod.useChatStore();
    await store.loadHistory('chat-1', 'Restored chat');
    await tick();

    expect(store.queuedMessages).toHaveLength(0);
    const sends = calls.filter(call => call.url.includes('/messages'));
    expect(sends).toHaveLength(1);
    const body = JSON.parse(sends[0].init.body);
    expect(body.content).toBe('persist me');
    expect(body.clientRequestId).toBe(item.id);
  });
});
