// @vitest-environment jsdom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

/**
 * Workspace search must reach files in COLLAPSED folders.
 *
 * Reported 2026-11-08: "workspace search doesn't search items from the folders
 * if they are stacked; after expanding the folders the search finds the files."
 *
 * The tree loads one directory at a time, so the old client-side filter walked
 * only expanded folders and could never see an unloaded one. Search is now a
 * server call over the whole project tree; these pin the wiring: the request is
 * made, its hits become rows, and a stale response cannot overwrite a newer
 * query.
 */

const apiMock = vi.hoisted(() => vi.fn(async () => ({ files: [] })));
vi.mock('../utils/api.js', () => ({
  api: apiMock,
  friendlyError: (_e, f) => f,
}));
vi.mock('primevue/usetoast', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('primevue/useconfirm', () => ({ useConfirm: () => ({ require: vi.fn() }) }));
vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({ activeProject: { id: 'p1', name: 'demo' }, todos: [] }),
}));

const mounted = [];
afterEach(() => {
  while (mounted.length) { try { mounted.pop().unmount(); } catch { /* gone */ } }
  document.body.querySelectorAll('.files-menu').forEach(n => n.remove());
  apiMock.mockClear();
});

async function mountPanel() {
  setActivePinia(createPinia());
  const FilePanel = (await import('./FilePanel.vue')).default;
  const w = mount(FilePanel, {
    props: { open: true },
    global: {
      stubs: {
        WsPanel: { template: '<div><slot /><slot name="footer-portal" /></div>' },
        WsPanelEmpty: true, WsDialog: true, WsButton: true,
      },
    },
  });
  mounted.push(w);
  return w;
}

const flush = (ms = 250) => new Promise(r => setTimeout(r, ms));

describe('workspace search reaches collapsed folders', () => {
  beforeEach(() => {
    // Root listing: one folder, never expanded by the test.
    apiMock.mockImplementation(async (url) => {
      if (url.includes('/api/storage/search')) {
        return { files: [{ name: 'budget.xlsx', path: 'reports/2026/q1/budget.xlsx', size: 10 }] };
      }
      if (url.includes('/api/storage/list')) return { folders: [{ name: 'reports', path: 'reports' }], files: [] };
      return {};
    });
  });

  it('queries the server instead of filtering loaded rows', async () => {
    const w = await mountPanel();
    await flush(50);
    apiMock.mockClear();

    w.vm.search = 'budget';
    await flush();

    const call = apiMock.mock.calls.find(c => String(c[0]).includes('/api/storage/search'));
    expect(!!call).toBe(true);
    expect(String(call[0])).toContain('q=budget');
    expect(String(call[0])).toContain('scope=project%3Ap1');
  });

  it('renders a file from an UNEXPANDED folder as a search row', async () => {
    const w = await mountPanel();
    await flush(50);
    w.vm.search = 'budget';
    await flush();

    // 'reports' was never expanded — the old walk could not have produced this.
    const rows = w.vm.visibleRows;
    expect(rows.length).toBe(1);
    expect(rows[0].name).toBe('budget.xlsx');
    expect(rows[0].path).toBe('reports/2026/q1/budget.xlsx');
    expect(rows[0].fromSearch).toBe(true);
  });

  it('shows the parent directory so duplicate names are distinguishable', async () => {
    apiMock.mockImplementation(async (url) => url.includes('/api/storage/search')
      ? { files: [
          { name: 'config.json', path: 'alpha/config.json', size: 1 },
          { name: 'config.json', path: 'beta/config.json', size: 1 },
        ] }
      : { folders: [], files: [] });
    const w = await mountPanel();
    await flush(50);
    w.vm.search = 'config';
    await flush();

    const rows = w.vm.visibleRows;
    expect(rows.map(r => r.path)).toEqual(['alpha/config.json', 'beta/config.json']);
  });

  it('clears results when the query is emptied', async () => {
    const w = await mountPanel();
    await flush(50);
    w.vm.search = 'budget';
    await flush();
    expect(w.vm.visibleRows.length).toBe(1);

    w.vm.search = '';
    await flush();
    // Back to the (unexpanded) tree: just the folder row.
    expect(w.vm.visibleRows.every(r => r.fromSearch !== true)).toBe(true);
  });

  it('a stale response cannot overwrite a newer query', async () => {
    let resolveFirst;
    const first = new Promise(r => { resolveFirst = r; });
    let n = 0;
    apiMock.mockImplementation(async (url) => {
      if (!url.includes('/api/storage/search')) return { folders: [], files: [] };
      n++;
      if (n === 1) { await first; return { files: [{ name: 'STALE.txt', path: 'old/STALE.txt', size: 1 }] }; }
      return { files: [{ name: 'fresh.txt', path: 'new/fresh.txt', size: 1 }] };
    });

    const w = await mountPanel();
    await flush(50);
    w.vm.search = 'aaa';
    await flush(220);          // first request is now in flight
    w.vm.search = 'bbb';
    await flush(260);
    resolveFirst();            // stale response lands LAST
    await flush(50);

    expect(w.vm.visibleRows.map(r => r.name)).toEqual(['fresh.txt']);
  });
});
