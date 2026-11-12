// Stores/chat.js loadChats.
//
// The sidebar is a PROJECT TREE: one list spans every project, because a
// project is just a folder and developers watch runs across repositories. That
// removed the per-project stale-guard these tests were written for — there is
// no "response for project A arriving while viewing B", because there is no
// per-project request. What still matters:
//   1. A boot fetch before projects resolve must be ACCEPTED (an over-eager
//      guard left the sidebar empty).
//   2. Once projects resolve EMPTY, a list for a foreign workspace must be
//      dropped (live symptom 2026-10-21).
//   3. Concurrent reloads must not interleave rows.
// Mock the transport boundary (global fetch), drive deferred promises.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

const pending = new Map();   // pattern → { resolve, rows }
function routeDeferred(pattern) {
  const d = deferred();
  pending.set(pattern, d);
  return d;
}

function fakeFetch(url) {
  for (const [pattern, d] of pending) {
    if (url.includes(pattern)) return d.promise.then(rows => ({
      ok: true, status: 200,
      text: () => Promise.resolve(JSON.stringify(rows ?? [])),
    }));
  }
  return Promise.resolve({ ok: true, status: 200, text: () => Promise.resolve('[]') });
}

let store;
beforeEach(async () => {
  vi.resetModules();
  pending.clear();
  vi.stubGlobal('EventSource', class { addEventListener() {} close() {} });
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
});
afterEach(() => { vi.unstubAllGlobals(); });

const rowsFor = (pid) => [
  { id: pid + '-chat-1', topic: 'Chat for ' + pid, projectId: pid },
];

describe('loadChats stale-response guard', () => {
  it('accepts the boot prefetch while projectId is unresolved (null)', async () => {
    // Boot: sidebar fires the speculative prefetch before loadProjects.
    const boot = routeDeferred('/api/chats/all');
    const p = store.loadChats();
    // projectId is STILL null when the response lands (projects not yet loaded)
    boot.resolve(rowsFor('p1'));
    await p;
    expect(store.chats).toHaveLength(1);
    expect(store.chats[0].topic).toBe('Chat for p1');
    expect(store.chatsError).toBe('');
  });

  it('keeps the list when a project is active', async () => {
    store.projectsLoaded = true;
    store.projects = [{ id: 'p1', name: 'One' }];
    store.projectId = 'p1';
    const same = routeDeferred('/api/chats/all');
    const p = store.loadChats();
    same.resolve(rowsFor('p1'));
    await p;
    expect(store.chats).toHaveLength(1);
  });

  it('spans projects: rows from several projects land in one list', async () => {
    store.projectsLoaded = true;
    store.projects = [{ id: 'pa', name: 'A' }, { id: 'pb', name: 'B' }];
    const list = routeDeferred('/api/chats/all');
    const p = store.loadChats();
    list.resolve([...rowsFor('pa'), ...rowsFor('pb')]);
    await p;
    expect(store.chats).toHaveLength(2);
    expect(new Set(store.chats.map(c => c.projectId))).toEqual(new Set(['pa', 'pb']));
  });
});

// Workspace scoping: projects are workspace-scoped, so a project id persisted
// from ANOTHER workspace must never render its chats in the current one.
// Live symptom (2026-10-21): a member whose session was pinned to an empty
// private workspace saw the shared workspace's conversations — the boot
// prefetch fetched the persisted project, loadProjects then found ZERO
// projects (so projectId stayed null), and the stale-guard accepted the rows.
describe('loadChats workspace scoping', () => {
  it('drops a foreign-workspace project response once projects resolved empty', async () => {
    const foreign = routeDeferred('/api/chats/all');
    const p = store.loadChats();
    // loadProjects answered: this workspace has NO projects (projectId null).
    store.projectsLoaded = true;
    foreign.resolve(rowsFor('other-ws-project'));
    await p;
    expect(store.chats).toHaveLength(0);
  });

  it('clears the chat list when the workspace has no projects', async () => {
    const pj = routeDeferred('/api/projects');
    const projLoad = store.loadProjects();
    store.chats = rowsFor('stale-project');   // rows left over from a prior workspace
    pj.resolve([]);                            // empty workspace
    await projLoad;
    expect(store.projectId).toBeNull();
    expect(store.chats).toHaveLength(0);
  });

  it('keeps the chats when the workspace DOES have a project', async () => {
    const pj = routeDeferred('/api/projects');
    const projLoad = store.loadProjects();
    store.chats = rowsFor('p1');
    pj.resolve([{ id: 'p1', name: 'Project One', isDefault: true }]);
    await projLoad;
    expect(store.projectId).toBe('p1');
    expect(store.chats).toHaveLength(1);
  });
});

describe('runningChatIds reconciliation', () => {
  async function load(rows) {
    const list = routeDeferred('/api/chats/all');
    const pendingLoad = store.loadChats();
    list.resolve(rows);
    await pendingLoad;
  }

  it.each(['Completed', 'Failed', 'Cancelled'])('clears Running immediately on a %s snapshot', async (state) => {
    await load([{ id: 'p1-chat-1', run: { runId: 'run-1', state: 'Running' } }]);
    expect(store.runningChatIds.has('p1-chat-1')).toBe(true);

    await load([{ id: 'p1-chat-1', run: { runId: 'run-1', state } }]);
    expect(store.runningChatIds.has('p1-chat-1')).toBe(false);
  });

  it('keeps a same-run terminal record absorbing and lets a newer run supersede it', async () => {
    await load([{ id: 'p1-chat-1', run: { runId: 'run-1', state: 'Completed' } }]);
    await load([{ id: 'p1-chat-1', run: { runId: 'run-1', state: 'Running' } }]);
    expect(store.runningChatIds.has('p1-chat-1')).toBe(false);

    await load([{ id: 'p1-chat-1', run: { runId: 'run-2', state: 'Running' } }]);
    expect(store.runningChatIds.has('p1-chat-1')).toBe(true);
  });

  it('retains the legacy isActive fallback when no run snapshot exists', async () => {
    await load([{ id: 'p1-chat-1', isActive: true }]);
    expect(store.runningChatIds.has('p1-chat-1')).toBe(true);
    await load([{ id: 'p1-chat-1', isActive: false }]);
    expect(store.runningChatIds.has('p1-chat-1')).toBe(false);
  });

  it('does not let legacy isActive override a run-scoped record', async () => {
    await load([{ id: 'p1-chat-1', run: { runId: 'run-1', state: 'Completed' } }]);
    await load([{ id: 'p1-chat-1', isActive: true }]);
    expect(store.runningChatIds.has('p1-chat-1')).toBe(false);
  });

  it('drops records for chats that left the list', async () => {
    await load([{ id: 'gone-chat', run: { runId: 'run-1', state: 'Running' } }]);
    expect(store.runningChatIds.has('gone-chat')).toBe(true);
    await load([{ id: 'p1-chat-1' }]);
    expect(store.runningChatIds.has('gone-chat')).toBe(false);
  });
});
