// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

/**
 * The user's own bubble leaked internals (reported 2026-10-29):
 *
 *   [Attached files — read them with your file tools]
 *   /mnt/workspace/chat-attachments/doc…pdf (doc…pdf)
 *
 * That note is an instruction to the MODEL carrying the sandbox path it must
 * read. It was pushed into the message's `parts` as a text part, and MessageRow
 * renders every text part — so the transcript showed sandbox paths and prompt
 * scaffolding as though the user had typed them.
 *
 * These tests drive the REAL sendMessage and assert on both sides of the split:
 *   • the stored row's `content` (what renders) has no paths
 *   • the wire body's `content` DOES have them (the agent must still find them)
 *
 * A source-regex test was written first and PASSED against a reintroduced leak —
 * it only matched one exact line shape. Driving the store is the only assertion
 * that actually holds.
 */

let bodies;
let fetchCalls;

function fakeFetch(url) {
  fetchCalls.push(String(url));
  const ok = (obj) => Promise.resolve({
    ok: true, status: 200,
    text: () => Promise.resolve(JSON.stringify(obj)),
    json: () => Promise.resolve(obj),
  });
  if (String(url).includes('/api/projects')) return ok([{ id: 'p1', name: 'P' }]);
  if (String(url).includes('/chats') && String(url).includes('POST')) return ok({ id: 'chat-1', topic: 'T' });
  if (String(url).includes('/messages')) {
    // The enqueue body is what the agent will read.
    bodies.push(JSON.parse(arguments[1]?.body ?? '{}'));
    return ok({ runId: 'r1' });
  }
  return ok({});
}

let store;
beforeEach(async () => {
  vi.resetModules();
  bodies = [];
  fetchCalls = [];
  vi.stubGlobal('fetch', (url, init) => {
    fetchCalls.push(String(url));
    const ok = (obj) => Promise.resolve({
      ok: true, status: 200,
      text: () => Promise.resolve(JSON.stringify(obj)),
      json: () => Promise.resolve(obj),
    });
    if (String(url).includes('/messages')) {
      bodies.push(JSON.parse(init?.body ?? '{}'));
      return ok({ runId: 'r1' });
    }
    if (String(url).includes('/api/projects')) return ok([{ id: 'p1', name: 'P' }]);
    if (String(url).includes('/chats')) return ok({ id: 'chat-1', topic: 'T' });
    return ok({});
  });
  vi.stubGlobal('EventSource', class { constructor() {} addEventListener() {} close() {} });
  vi.stubGlobal('crypto', { randomUUID: () => 'u' + Math.random().toString(36).slice(2, 8), getRandomValues: () => new Uint8Array(16) });
  const map = new Map();
  vi.stubGlobal('localStorage', {
    getItem: (k) => map.get(k) ?? null,
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
  });
  setActivePinia(createPinia());
  const mod = await import('../stores/chat.js');
  store = mod.useChatStore();
  store.chatId = 'chat-1';
  store.activeProject = { id: 'p1', name: 'P' };
});

afterEach(() => vi.unstubAllGlobals());

/** Stage a file attachment that has already uploaded (storagePath set). */
function stageUploaded(store, filename = 'Sales data - Sheet1.csv') {
  store.pendingFiles.push({
    filename,
    contentType: 'text/csv',
    size: 10,
    data: null,
    storagePath: `chat-attachments/${filename}`,
    uploadError: null,
    previewUrl: null,
    busy: false,
  });
}

describe('attachment note is wire-only, never rendered', () => {
  it('the stored row content has no sandbox paths or model instructions', async () => {
    stageUploaded(store);

    await store.sendMessage('summarise this');

    const row = store.messages.find(m => m.role === 'user');
    expect(row).toBeTruthy();
    const rendered = typeof row.content === 'string'
      ? row.content
      : row.content.filter(p => p?.type === 'text').map(p => p.text).join('\n');

    expect(rendered).toContain('summarise this');
    expect(rendered).not.toContain('/mnt/workspace');
    expect(rendered).not.toContain('read them with your file tools');
    expect(row.files).toEqual([{
      filename: 'Sales data - Sheet1.csv',
      storagePath: 'chat-attachments/Sales data - Sheet1.csv',
    }]);
  });

  it('the WIRE content still carries the paths so the agent can read them', async () => {
    stageUploaded(store);

    await store.sendMessage('summarise this');

    expect(bodies.length).toBeGreaterThan(0);
    const wire = bodies[bodies.length - 1];
    expect(wire.content).toContain('/mnt/workspace/chat-attachments/Sales data - Sheet1.csv');
    expect(wire.content).toContain('summarise this');
  });

  it('a FILES-ONLY send is allowed and sends the paths as the content', async () => {
    // Attaching a sheet and pressing send with no words: the server used to
    // reject this with 400 "content required".
    stageUploaded(store);

    await store.sendMessage('');

    const wire = bodies[bodies.length - 1];
    expect(wire.content).toContain('/mnt/workspace/chat-attachments/');
    expect(wire.content.trim().length).toBeGreaterThan(0);
  });
});
