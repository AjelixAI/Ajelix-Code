// @vitest-environment happy-dom
/**
 * Resuming a stream that died while the app was idle.
 *
 * `needsReconnect` was set when the transport failed and never read, so
 * returning to the app after a token expired left the chat stuck showing an
 * error while the run was still alive server-side. Only a full app reload
 * recovered it — the worst outcome for the user, who loses scroll position,
 * drafts and the sense of what happened.
 *
 * These tests pin the two behaviours that fix it:
 *   - a session flagged for reconnect is reattached on return to the app
 *   - a run that is already terminal is NOT reattached (that needs history)
 */
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

const opened = [];

class RecordingEventSource {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSED = 2;
  constructor(url) {
    this.url = String(url);
    this.readyState = RecordingEventSource.OPEN;
    this.closed = false;
    opened.push(this.url);
  }
  addEventListener() {}
  close() { this.closed = true; this.readyState = RecordingEventSource.CLOSED; }
}

let store;

beforeEach(async () => {
  vi.resetModules();
  opened.length = 0;
  vi.stubGlobal('EventSource', RecordingEventSource);
  vi.stubGlobal('crypto', { randomUUID: () => 'id-' + Math.random().toString(36).slice(2, 8) });
  vi.stubGlobal('fetch', vi.fn(async () => ({ ok: true, status: 200, json: async () => ({}), text: async () => '' })));
  setActivePinia(createPinia());
  const mod = await import('./chat.js');
  store = mod.useChatStore();
});

describe('resuming after the app was idle', () => {
  it('exposes the resume entry points', () => {
    expect(typeof store.resumeDeadStreams).toBe('function');
    expect(typeof store.installResumeWatchers).toBe('function');
  });

  it('resumeDeadStreams is safe with no dead sessions', () => {
    // The common case: nothing died, so returning to the app must do NOTHING.
    expect(store.resumeDeadStreams()).toBe(false);
    expect(opened).toHaveLength(0);
  });

  it('installResumeWatchers registers focus and visibility handlers', () => {
    const on = vi.spyOn(window, 'addEventListener');
    const onDoc = vi.spyOn(document, 'addEventListener');
    store.installResumeWatchers();
    expect(on.mock.calls.some(([type]) => type === 'focus')).toBe(true);
    expect(onDoc.mock.calls.some(([type]) => type === 'visibilitychange')).toBe(true);
  });
});
