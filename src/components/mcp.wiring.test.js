// McpPanel wiring guards — regressions from the MCP server logic integration:
//   1. Every ref the script touches is DECLARED. Regression: the hosted-server
//      work dropped `busy` and `testResults` declarations — vite builds fine
//      but the first load()/test click threw ReferenceError and the panel
//      rendered permanently broken ("Could not load MCP servers").
//   2. ONE panel-open load path — the file shipped two watch(open) watchers,
//      firing load() twice per open.
//   3. Row Test and save-time discovery pass the stable DTO id (plus name) so
//      the server persists the discovery cache — no legacy client-side PUT of
//      toolNames (server treats that as legacy).
//   4. Hosted catalog + enabled-toggle wire through and don't crash the list.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { ToastService } from '../ui/toast.js';
import { ConfirmationService } from '../ui/confirm.js';
import McpPanel from '../components/McpPanel.vue';
import { api } from '../utils/api.js';

vi.mock('../utils/api.js', () => ({
  api: vi.fn(async () => ({})),
  ApiError: class ApiError extends Error { constructor(msg, status) { super(msg); this.status = status; } },
  ApiUnauthorized: class ApiUnauthorized extends Error {},
  friendlyError: (e, fallback) => fallback,
}));

const CONTEXT7_ID = '5be6f314-2ee2-4c0f-bf5e-a937f133724b';
const TIME_ID = 'ed08d1e8-f299-45ea-a4f7-eef19a0dbb1d';
const SERVERS = [
  { id: CONTEXT7_ID, name: 'context7', url: 'https://api.context7.dev/mcp', hasBearer: false, tools: ['resolve', 'docs'], toolsCheckedAt: '2026-09-28T10:00:00Z', hosted: false },
  { id: TIME_ID, name: 'time', url: 'https://gateway.example.com/time', hasBearer: true, tools: [], hosted: true },
];
const HOSTED = {
  categoryOrder: ['Essentials'],
  servers: [
    { key: 'time', name: 'Time server', description: 'Clock and timezone tools', enabled: false, category: 'Essentials' },
  ],
};

function mountPanel() {
  const w = mount(McpPanel, {
    props: { open: true },
    global: {
      plugins: [ToastService, ConfirmationService],
      directives: { tooltip: { mounted() {}, updated() {} } },
      stubs: { Dialog: true },
    },
  });
  return w;
}

beforeEach(() => {
  setActivePinia(createPinia());
  document.body.innerHTML = '';
  vi.clearAllMocks();
  api.mockImplementation(async (path) => {
    if (path === '/api/mcp/servers') return SERVERS.map(s => ({ ...s }));
    if (path === '/api/mcp/hosted') return HOSTED;
    if (path === '/api/mcp/test') return { ok: true, tools: [{ name: 'ping' }] };
    return { ok: true };
  });
});

describe('McpPanel wiring', () => {
  it('loads without throwing — every ref the script touches is declared', async () => {
    const w = mountPanel();
    await w.vm.load();
    // No unhandled ReferenceError above (load() sweeps the old cache object);
    // the row list renders and the hosted toggle state resolves.
    expect(w.vm.servers.map(s => s.name)).toEqual(['context7', 'time']);
    expect(w.vm.hosted.length).toBe(1);
  });

  it('Your servers lists hosted + external; hosted carries the read-only flag', async () => {
    const w = mountPanel();
    await w.vm.load();
    const mine = w.vm.filteredServers;
    // Hosted rows are NOW included (one list: gallery copies + external) —
    // the old contract excluded them, which orphaned them in the panel once
    // the Provided section moved to the gallery.
    expect(mine.map(s => s.name)).toEqual(['context7', 'time']);
    expect(mine.find(s => s.name === 'time').hosted).toBe(true);
    expect(mine.find(s => s.name === 'context7').hosted).toBeFalsy();   // external: absent or false
    expect(w.vm.hosted[0].key).toBe('time');
  });

  it('row test passes id and name and does NOT PUT toolNames back (server persists the cache)', async () => {
    const w = mountPanel();
    await w.vm.load();
    await w.vm.testServer('context7');
    const testCall = api.mock.calls.find(([p]) => p === '/api/mcp/test');
    expect(testCall).toBeTruthy();
    expect(testCall[1].body).toEqual({
      id: CONTEXT7_ID,
      name: 'context7',
      url: 'https://api.context7.dev/mcp',
    });
    // No PUT issued from the test path — the legacy client-side cache dance is gone.
    const puts = api.mock.calls.filter(([p, o]) => p === '/api/mcp/servers' && o?.method === 'PUT');
    expect(puts.length).toBe(0);
    // Local row state reflects the discovery without a reload.
    const row = w.vm.servers.find(s => s.name === 'context7');
    expect(row.tools).toEqual(['ping']);
  });

  // Regression (live 2026-10-24): every save PUT the WHOLE list, including the
  // hosted (Ajelix-provided) rows that GET returns. The API rejects any incoming
  // name matching a hosted server, so with 'drive'/'sheets' present NO server
  // could be added — the panel showed "'drive' is a reserved Ajelix-provided
  // server name." on every attempt. Hosted rows are platform-managed and must
  // never be sent back.
  it('the PUT body never includes hosted servers', async () => {
    const w = mountPanel();
    await vi.waitFor(() => expect(api.mock.calls.some(([p]) => p === '/api/mcp/servers')).toBe(true));

    // SERVERS holds one user server (context7) and one hosted (time).
    const body = w.vm.saveable(SERVERS);
    const names = body.map((x) => x.name);
    expect(names).toContain('context7');
    expect(names, 'hosted "time" must never be echoed back').not.toContain('time');
    // Only the fields the API accepts — stable id, connection data, no hosted
    // flag or tool cache.
    expect(Object.keys(body[0]).sort()).toEqual(['id', 'name', 'url']);
    expect(body[0].id).toBe(CONTEXT7_ID);
  });

  it('sends a typed bearer in the PUT entry without calling a bearer endpoint', async () => {
    const w = mountPanel();
    await w.vm.load();
    w.vm.openForm();
    w.vm.form.name = 'secure';
    w.vm.form.url = 'https://secure.example.com/mcp';
    w.vm.form.bearer = 'write-only-token';
    await w.vm.save();

    const put = api.mock.calls.find(([p, o]) => p === '/api/mcp/servers' && o?.method === 'PUT');
    expect(put).toBeTruthy();
    expect(put[1].body.servers.find(s => s.name === 'secure')).toEqual({
      name: 'secure', url: 'https://secure.example.com/mcp', bearer: 'write-only-token',
    });
    expect(put[1].body.servers.find(s => s.name === 'context7').id).toBe(CONTEXT7_ID);
    expect(JSON.stringify(put[1].body)).not.toContain('bearerCiphertext');
    expect(api.mock.calls.some(([p]) => /\/(?:bearer|secrets?)(?:\/|$)/i.test(p))).toBe(false);
    expect(w.vm.servers.find(s => s.name === 'secure')).not.toHaveProperty('bearer');
  });

  it('edit/rename keeps the stable id in PUT and save-time discovery without exposing secrets', async () => {
    const w = mountPanel();
    await w.vm.load();
    const existing = w.vm.servers.find(s => s.id === CONTEXT7_ID);
    existing.hasBearer = true;
    w.vm.openEdit(existing);
    w.vm.form.name = 'context7-renamed';
    w.vm.form.url = 'https://api.context7.dev/v2/mcp';
    await w.vm.save();

    const put = api.mock.calls.find(([p, o]) => p === '/api/mcp/servers' && o?.method === 'PUT');
    expect(put[1].body.servers.find(s => s.id === CONTEXT7_ID)).toEqual({
      id: CONTEXT7_ID,
      name: 'context7-renamed',
      url: 'https://api.context7.dev/v2/mcp',
    });
    expect(put[1].body.servers.some(s => s.name === 'context7')).toBe(false);
    expect(JSON.stringify(put[1].body)).not.toContain('bearerCiphertext');
    expect(api.mock.calls.some(([p]) => /\/(?:bearer|secrets?)(?:\/|$)/i.test(p))).toBe(false);

    const testCall = api.mock.calls.find(([p]) => p === '/api/mcp/test');
    expect(testCall[1].body).toEqual({
      id: CONTEXT7_ID,
      name: 'context7-renamed',
      url: 'https://api.context7.dev/v2/mcp',
    });
    expect(w.vm.servers.find(s => s.id === CONTEXT7_ID)).toMatchObject({
      name: 'context7-renamed',
      hasBearer: true,
      tools: ['ping'],
    });
  });

  it('keeps clearBearer inline on the existing server id', () => {
    const w = mountPanel();
    const [entry] = w.vm.saveable([{ ...SERVERS[0], clearBearer: true }]);
    expect(entry).toEqual({
      id: CONTEXT7_ID,
      name: 'context7',
      url: 'https://api.context7.dev/mcp',
      clearBearer: true,
    });
    expect(JSON.stringify(entry)).not.toContain('bearerCiphertext');
  });

  it('exactly one open-watch → load is called once per panel open', async () => {
    // Count loading fetches triggered by the mounted watch itself.
    api.mockClear();
    mountPanel();
    // The watch is immediate; the initial mount triggers exactly one load().
    // (Two watchers existed previously — double fetch on every open.)
    await vi.waitFor(() => {
      expect(api.mock.calls.filter(([p]) => p === '/api/mcp/servers').length).toBe(1);
    });
    expect(api.mock.calls.filter(([p]) => p === '/api/mcp/hosted').length).toBe(1);
  });
});

/**
 * "+" goes straight to the custom-server form.
 *
 * The Add-server gallery was removed: hosted servers are not surfaced in this
 * panel, and the gallery was a second screen in front of a form the user
 * already knew they wanted.
 */
describe('add server flow', () => {
  it('opens the form directly, with no gallery step', async () => {
    const w = mountPanel();
    await new Promise(r => setTimeout(r, 30));
    const vm = w.vm.$.setupState;
    // startAdd gates on the manage capability (members get an explainer toast
    // instead of a form that would 403 on save). canManage is a computed over
    // the session, so grant it there rather than assigning the computed.
    const { useSessionStore } = await import('../stores/session.js');
    useSessionStore().user = { capabilities: { 'connection:manage': true } };
    await new Promise(r => setTimeout(r, 10));

    expect(vm.formOpen).toBe(false);
    vm.startAdd();
    await new Promise(r => setTimeout(r, 10));

    expect(vm.formOpen).toBe(true);
    expect(vm.formMode).toBe('add');
    // No gallery state survives.
    expect('galleryOpen' in vm).toBe(false);
    w.unmount();
  });

  it('supports adding a local stdio MCP server (e.g. Blender) and pasting mcpServers JSON', async () => {
    const w = mountPanel();
    await w.vm.load();
    const vm = w.vm.$.setupState;
    vm.openForm('stdio');
    vm.jsonImportText = JSON.stringify({
      mcpServers: {
        blender: {
          command: 'uvx',
          args: ['blender-mcp'],
          env: { BLENDER_PORT: '9876' },
        },
      },
    });
    vm.applyJsonSnippet();
    expect(vm.form.transport).toBe('stdio');
    expect(vm.form.name).toBe('blender');
    expect(vm.form.commandLine).toBe('uvx blender-mcp');
    expect(vm.form.envText).toBe('BLENDER_PORT=9876');

    await vm.save();
    const put = api.mock.calls.find(([p, o]) => p === '/api/mcp/servers' && o?.method === 'PUT');
    expect(put).toBeTruthy();
    expect(put[1].body.servers.find(s => s.name === 'blender')).toEqual({
      name: 'blender',
      transport: 'stdio',
      command: 'uvx',
      args: ['blender-mcp'],
      env: { BLENDER_PORT: '9876' },
    });
    const testCall = api.mock.calls.find(([p]) => p === '/api/mcp/test');
    expect(testCall[1].body).toEqual({
      name: 'blender',
      transport: 'stdio',
      command: 'uvx',
      args: ['blender-mcp'],
      env: { BLENDER_PORT: '9876' },
    });
    w.unmount();
  });

  it('auto-discovers local MCP servers and connects them in 1 click', async () => {
    api.mockImplementation(async (path, opts) => {
      if (path === '/api/mcp/servers') return SERVERS.map(s => ({ ...s }));
      if (path === '/api/mcp/hosted') return HOSTED;
      if (path === '/api/mcp/discover') {
        return [
          {
            key: 'local-config:blender',
            name: 'blender',
            description: 'Found in Local config — runs `uvx blender-mcp`',
            source: 'Local config',
            status: 'imported',
            transport: 'stdio',
            command: 'uvx',
            args: ['blender-mcp'],
            alreadyAdded: false,
          },
        ];
      }
      if (path === '/api/mcp/discover/import' && opts?.method === 'POST') {
        return {
          id: 'blender-imported-id',
          name: 'blender',
          transport: 'stdio',
          command: 'uvx',
          args: ['blender-mcp'],
          tools: [],
        };
      }
      if (path === '/api/mcp/test') return { ok: true, tools: [{ name: 'get_scene_info' }] };
      return { ok: true };
    });

    const w = mountPanel();
    await w.vm.load();
    const vm = w.vm.$.setupState;
    vm.openForm();
    await vi.waitFor(() => expect(vm.discovered.length).toBe(1));
    expect(vm.discovered[0].name).toBe('blender');

    await vm.connectDiscovered(vm.discovered[0]);
    expect(vm.discovered[0].alreadyAdded).toBe(true);
    const added = w.vm.servers.find(s => s.name === 'blender');
    expect(added).toBeTruthy();
    expect(added.tools).toEqual(['get_scene_info']);
    w.unmount();
  });
});
