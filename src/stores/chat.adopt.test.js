// A run this window did not start — a finished background job waking the chat —
// must still be cancellable. Recording the run and opening the stream is not
// enough: the composer reads `isStreaming` to choose Stop-vs-Send, so without
// it the transcript filled in, no Stop button appeared, and the run could not be
// stopped from the UI at all.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

const eventSourceInstances = [];
class FakeEventSource {
  static CLOSED = 2;
  constructor(url) { this.url = url; this.readyState = 1; this.listeners = {}; this.closed = false; eventSourceInstances.push(this); }
  addEventListener(ev, fn) { (this.listeners[ev] ||= []).push(fn); }
  close() { this.closed = true; }
}

let fetchRoutes;
const route = (pattern, handler) => fetchRoutes.push([pattern, handler]);
const fakeFetch = (url) => {
  for (const [pattern, handler] of fetchRoutes) {
    if (url.includes(pattern)) {
      return Promise.resolve({ ok: true, status: 200, text: () => Promise.resolve(JSON.stringify(handler())) });
    }
  }
  return Promise.resolve({ ok: false, status: 404, text: () => Promise.resolve('') });
};

let store;
beforeEach(async () => {
  vi.resetModules();
  eventSourceInstances.length = 0;
  fetchRoutes = [];
  vi.stubGlobal('EventSource', FakeEventSource);
  vi.stubGlobal('fetch', fakeFetch);
  vi.stubGlobal('crypto', { getRandomValues: () => new Uint8Array(16), randomUUID: () => 'u' + Math.random().toString(36).slice(2, 8) });
  const map = new Map();
  vi.stubGlobal('localStorage', {
    getItem: (k) => map.get(k) ?? null,
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
  });
  setActivePinia(createPinia());
  const mod = await import('../stores/chat.js');
  store = mod.useChatStore();
  store.chats = [{ id: 'chat-1', topic: 'T' }];
});
afterEach(() => vi.unstubAllGlobals());

describe('adopting a run this window did not start', () => {
  it('marks the chat as streaming so the composer offers Stop', async () => {
    route('/api/chats/chat-1', () => ({ topic: 'T', todos: null, messages: [] }));
    await store.loadHistory('chat-1', 'T');
    expect(store.isStreaming).toBe(false);

    store.installResumeWatchers();
    window.dispatchEvent(new CustomEvent('ajelix:unclaimed-run', {
      detail: { chatId: 'chat-1', runId: 'run-from-a-job-completion' },
    }));
    await Promise.resolve();

    expect(store.isStreaming, 'composer would still show Send').toBe(true);
  });

  it('attaches a stream for the adopted run', async () => {
    route('/api/chats/chat-1', () => ({ topic: 'T', todos: null, messages: [] }));
    await store.loadHistory('chat-1', 'T');

    store.installResumeWatchers();
    window.dispatchEvent(new CustomEvent('ajelix:unclaimed-run', {
      detail: { chatId: 'chat-1', runId: 'run-abc' },
    }));
    await Promise.resolve();

    // Assert on the URL, not the count: loading history may already have opened
    // one stream, and what matters is that a source for THIS run exists.
    expect(eventSourceInstances.some((s) => s.url.includes('runId=run-abc'))).toBe(true);
  });

  it('ignores trailing events from a run the user already cancelled', async () => {
    route('/api/chats/chat-1', () => ({ topic: 'T', todos: null, messages: [] }));
    route('/api/agent/chat-1/cancel', () => ({}));
    await store.loadHistory('chat-1', 'T');
    store.installResumeWatchers();

    // Adopt a live run, then press Stop once.
    window.dispatchEvent(new CustomEvent('ajelix:unclaimed-run', {
      detail: { chatId: 'chat-1', runId: 'run-stop-once', event: 'delta' },
    }));
    await Promise.resolve();
    expect(store.isStreaming).toBe(true);

    store.cancelStream();
    expect(store.isStreaming).toBe(false);

    // Trailing token and done events from the cancelling run arrive after EventSource.close().
    window.dispatchEvent(new CustomEvent('ajelix:unclaimed-run', {
      detail: { chatId: 'chat-1', runId: 'run-stop-once', event: 'delta' },
    }));
    window.dispatchEvent(new CustomEvent('ajelix:unclaimed-run', {
      detail: { chatId: 'chat-1', runId: 'run-stop-once', event: 'done' },
    }));
    await Promise.resolve();

    expect(store.isStreaming, 'trailing events must not flip Stop back on').toBe(false);
  });
});
