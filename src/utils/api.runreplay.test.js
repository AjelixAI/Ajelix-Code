// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';

const { invokeMock, listeners } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  listeners: {},
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: invokeMock }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name, handler) => {
    listeners[name] = handler;
    return () => {};
  }),
}));

import { installDesktopTransport } from './api.js';

const originalFetch = window.fetch;
const originalEventSource = window.EventSource;
const flush = async () => {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
};

beforeEach(() => {
  invokeMock.mockReset();
  window.__TAURI_INTERNALS__ = {};
  installDesktopTransport();
});

afterEach(() => {
  delete window.__TAURI_INTERNALS__;
  delete window.__ajelixDesktopFetch;
  window.fetch = originalFetch;
  window.EventSource = originalEventSource;
});

describe('desktop native run replay', () => {
  it('replays after the cursor before releasing buffered live events', async () => {
    let resolveReplay;
    invokeMock.mockImplementation((name, args) => {
      if (name === 'run_events') {
        expect(args).toEqual({ chatId: 'chat-1', runId: 'run-1', after: '2-0' });
        return new Promise(resolve => { resolveReplay = resolve; });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const source = new window.EventSource('/api/agent/chat-1/stream?runId=run-1&after=2-0');
    const received = [];
    source.addEventListener('content', event => received.push(JSON.parse(event.data).content));
    await flush();

    listeners['run-event']({ payload: {
      chatId: 'chat-1', runId: 'run-1', event: 'content', sequence: '4-0',
      data: JSON.stringify({ content: 'live-buffered' }),
    } });
    listeners['run-event']({ payload: {
      chatId: 'chat-1', runId: 'old-run', event: 'content', sequence: '1-0',
      data: JSON.stringify({ content: 'wrong-run' }),
    } });
    resolveReplay([{
      chatId: 'chat-1', runId: 'run-1', event: 'content', sequence: '3-0',
      data: JSON.stringify({ content: 'replayed' }),
    }]);
    await flush();
    expect(received).toEqual(['replayed', 'live-buffered']);

    listeners['run-event']({ payload: {
      chatId: 'chat-1', runId: 'run-1', event: 'content', sequence: '5-0',
      data: JSON.stringify({ content: 'live-next' }),
    } });
    expect(received).toEqual(['replayed', 'live-buffered', 'live-next']);
    source.close();
  });

  it('does not release late live events after a replayed terminal event', async () => {
    let resolveReplay;
    invokeMock.mockImplementation(name => {
      if (name === 'run_events') return new Promise(resolve => { resolveReplay = resolve; });
      throw new Error(`unexpected command ${name}`);
    });
    const source = new window.EventSource('/api/agent/chat-1/stream?runId=run-1');
    const received = [];
    source.addEventListener('content', event => received.push(JSON.parse(event.data).content));
    source.addEventListener('done', event => received.push(JSON.parse(event.data).state));
    await flush();

    listeners['run-event']({ payload: {
      chatId: 'chat-1', runId: 'run-1', event: 'content', sequence: '5-0',
      data: JSON.stringify({ content: 'too-late' }),
    } });
    resolveReplay([{
      chatId: 'chat-1', runId: 'run-1', event: 'done', sequence: '4-0',
      data: JSON.stringify({ runId: 'run-1', sequence: '4-0', state: 'Completed' }),
    }]);
    await flush();

    expect(received).toEqual(['Completed']);
    expect(source.readyState).toBe(window.EventSource.CLOSED);
  });
});
