// @vitest-environment jsdom
// Dropping onto a folder must show WHICH folder, like Windows Explorer.
//
// Reported 2026-11-09: dragging files onto a folder painted the whole tree
// violet — one boolean for the entire list — so nothing said where the drop
// would land, and on a long list the wash only reached the rows in view.
// Explorer highlights the target ROW and labels it ("Move to Success").
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { nextTick } from 'vue';
import { createPinia, setActivePinia } from 'pinia';

vi.mock('primevue/usetoast', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('primevue/useconfirm', () => ({ useConfirm: () => ({ require: vi.fn() }) }));
vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({ activeProject: { id: 'p1', name: 'demo' }, todos: [], previewFile: null }),
}));

const apiMock = vi.hoisted(() => vi.fn(async () => ({ folders: [], files: [] })));
vi.mock('../utils/api.js', () => ({
  api: apiMock,
  ApiError: class ApiError extends Error {},
  ApiUnauthorized: class ApiUnauthorized extends Error {},
  friendlyError: (_e, f) => f,
}));

const mounted = [];
afterEach(() => {
  while (mounted.length) { try { mounted.pop().unmount(); } catch { /* gone */ } }
  document.body.querySelectorAll('.files-menu').forEach(n => n.remove());
  apiMock.mockClear();
});

async function mountPanel() {
  setActivePinia(createPinia());
  apiMock.mockImplementation(async (url) => {
    const u = String(url);
    if (u.includes('/api/storage/list')) {
      return {
        folders: [{ name: 'Success', path: 'Success' }, { name: 'Video', path: 'Video' }],
        files: [{ name: 'a.txt', path: 'a.txt', size: 10 }],
      };
    }
    return {};
  });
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
  await new Promise(r => setTimeout(r, 40));
  return w;
}

/** A drag event carrying our own path payload (an internal move). */
/**
 * An INTERNAL row drag still populates `dataTransfer.items` (browsers add a
 * text/plain entry), which is exactly why the panel's drop handler routed every
 * internal drop into the external-upload branch and silently did nothing.
 * The mock now models that, so the tests can catch it.
 */
function dragEvent(payload, { items = [{ kind: 'string', type: 'text/plain' }] } = {}) {
  return {
    preventDefault: () => {}, stopPropagation: () => {},
    dataTransfer: {
      // External drops carry NO payload: an empty string, not the string "null".
      getData: () => (payload == null ? '' : JSON.stringify(payload)), setData: () => {},
      items, effectAllowed: '', dropEffect: '',
    },
    currentTarget: null, relatedTarget: null,
  };
}

describe('upload progress semantics', () => {
  // Reported 2026-11-09: the bar hit 100% almost immediately and then sat
  // there, and the label read "0 of 39 files". Measured on the live API: XHR
  // finished reporting at 1.6 s while the request completed at 3.3 s — the
  // server spends as long writing as the browser spends sending.
  it('switches to an indeterminate Saving phase once the bytes are out', async () => {
    // Measured on the live API: transport finishes at 1.6 s, the request at
    // 3.3 s. There is no number for the second half, so none is claimed — the
    // label says Saving and the bar sweeps instead of parking at 100% or 90%.
    const w = await mountPanel();
    const vm = w.vm.$.setupState;
    vm.ops.progress.value = { total: 39, done: 39, bytesSent: 100, bytesTotal: 100, label: '39 files' };
    await nextTick();
    expect(vm.uploadSaving).toBe(true);
    expect(vm.uploadLabel).toBe('Saving…');
    expect(vm.uploadAria).toContain('Saving 39 files');
    w.unmount();
  });

  it('combines real transport bytes with server-written files', async () => {
    const w = await mountPanel();
    const vm = w.vm.$.setupState;
    vm.ops.progress.value = { total: 39, done: 12, bytesSent: 50, bytesTotal: 100, label: '39 files' };
    await nextTick();
    expect(vm.uploadSaving).toBe(false);
    // 50% transport contributes 25 points; 12/39 saved contributes ~15.
    expect(vm.uploadPct).toBe(40);
    expect(vm.uploadLabel).toBe('12 of 39 files');
    expect(vm.uploadAria).toBe('Uploading 40% — 12 of 39 files');
    w.unmount();
  });

  it('never drops from 100% transport back to a lower save percentage', async () => {
    const w = await mountPanel();
    const vm = w.vm.$.setupState;
    vm.ops.progress.value = { total: 4, done: 0, serverDone: 0, bytesSent: 100, bytesTotal: 100, label: '4 files' };
    await nextTick();
    expect(vm.uploadPct).toBe(50);
    vm.ops.progress.value = { ...vm.ops.progress.value, done: 1, serverDone: 1 };
    await nextTick();
    expect(vm.uploadPct).toBe(63);
    vm.ops.progress.value = { ...vm.ops.progress.value, done: 4, serverDone: 4 };
    await nextTick();
    expect(vm.uploadPct).toBe(100);
    w.unmount();
  });
});

describe('delete then recreate a folder', () => {
  // Reported 2026-11-09: after deleting an uploaded folder and recreating an
  // empty one of the same name, every old file row reappeared — and each 404'd
  // when opened. The delete patch removed keys UNDER the folder but left the
  // folder's OWN cache entry holding its file list; the create patch reused it.
  it('shows an EMPTY folder after delete + recreate', async () => {
    const w = await mountPanel();
    const vm = w.vm.$.setupState;

    // Seed a populated folder in the client tree.
    vm.tree['mic-latvia'] = {
      folders: [], files: [{ name: 'favicon.svg', path: 'mic-latvia/favicon.svg', size: 10 }], fetched: true,
    };
    vm.tree[''].folders.push({ name: 'mic-latvia', path: 'mic-latvia' });
    vm.tree[''].folders.sort((a, b) => a.name.localeCompare(b.name));
    await new Promise(r => setTimeout(r, 10));

    // Delete it (server call is stubbed by the api mock).
    vm.patchTree({ type: 'delete', from: 'mic-latvia', entry: { kind: 'folder' } });
    await new Promise(r => setTimeout(r, 10));

    // Recreate an empty folder of the same name.
    vm.patchTree({ type: 'create', dir: '', to: 'mic-latvia', entry: { name: 'mic-latvia' } });
    await new Promise(r => setTimeout(r, 10));

    expect(vm.tree['mic-latvia']?.files ?? []).toHaveLength(0);
    w.unmount();
  });
});

describe('folder drop target', () => {
  it('highlights only the folder under the pointer', async () => {
    const w = await mountPanel();
    const rows = w.findAll('.file-tree-item');
    expect(rows.length).toBeGreaterThan(1);

    // Hover the FIRST folder row.
    const folderRow = rows.find(r => r.text().includes('Success'));
    expect(folderRow).toBeTruthy();
    await folderRow.trigger('dragover', dragEvent({ path: 'a.txt', kind: 'file' }));
    await new Promise(r => setTimeout(r, 10));

    const targets = w.findAll('.file-tree-item.drop-target');
    expect(targets).toHaveLength(1);
    expect(targets[0].text()).toContain('Success');
    w.unmount();
  });

  it('labels an INTERNAL drag "Move to <folder>"', async () => {
    // An existing row being dragged carries our payload, so the drop moves it.
    const w = await mountPanel();
    const rows = w.findAll('.file-tree-item');
    const source = rows.find(r => r.text().includes('a.txt'));
    await source.trigger('dragstart', dragEvent({ path: 'a.txt', kind: 'file' }));
    const folderRow = rows.find(r => r.text().includes('Success'));
    await folderRow.trigger('dragover', dragEvent({ path: 'a.txt', kind: 'file' }));
    await new Promise(r => setTimeout(r, 10));

    expect(w.find('.drop-label').text()).toBe('Move to Success');
    w.unmount();
  });

  it('labels an EXTERNAL (OS) drag "Copy to <folder>"', async () => {
    // Files dragged in from the desktop never fire dragstart, so nothing is
    // being moved — they are uploaded INTO the folder. Saying "Move" there
    // would promise a relocation that is really a copy.
    const w = await mountPanel();
    const folderRow = w.findAll('.file-tree-item').find(r => r.text().includes('Success'));
    await folderRow.trigger('dragover', dragEvent({ path: '', kind: '' }));
    await new Promise(r => setTimeout(r, 10));

    expect(w.find('.drop-label').text()).toBe('Copy to Success');
    w.unmount();
  });

  it('never targets a FILE row', async () => {
    const w = await mountPanel();
    const fileRow = w.findAll('.file-tree-item').find(r => r.text().includes('a.txt'));
    await fileRow.trigger('dragover', dragEvent({ path: 'Success', kind: 'folder' }));
    await new Promise(r => setTimeout(r, 10));

    expect(w.findAll('.file-tree-item.drop-target')).toHaveLength(0);
    w.unmount();
  });

  it('shows empty space as a drop target WITHOUT any decoration', async () => {
    // Three affordances in a row caused trouble: the tree-wide violet wash, a
    // sticky hint that reflowed the list, and an inset frame that PERSISTED when
    // a drag was cancelled (dragleave does not fire for Esc or an outside drop),
    // painting the top of the list violet. The label is the only signal now.
    const w = await mountPanel();
    await w.find('.files-tree').trigger('dragover', dragEvent({ path: 'a.txt', kind: 'file' }));
    await new Promise(r => setTimeout(r, 10));

    expect(w.find('.files-tree').classes()).not.toContain('over-space');
    expect(w.find('.space-drop-hint').exists()).toBe(false);
    w.unmount();
  });

  it('clears the drag state when a drag is CANCELLED', async () => {
    // Esc / drop-outside fires dragend with no dragleave on the panel, which is
    // how the old highlight stayed painted over the list forever.
    const w = await mountPanel();
    const vm = w.vm.$.setupState;
    const folderRow = w.findAll('.file-tree-item').find(r => r.text().includes('Success'));
    await folderRow.trigger('dragover', dragEvent({ path: 'a.txt', kind: 'file' }));
    await new Promise(r => setTimeout(r, 10));
    expect(w.find('.drop-target').exists()).toBe(true);

    await folderRow.trigger('dragend');
    await new Promise(r => setTimeout(r, 10));
    expect(w.find('.drop-target').exists()).toBe(false);
    expect(vm.overPanelSpace).toBe(false);
    w.unmount();
  });

  it('moves a file dropped onto a FILE row to the root', async () => {
    // A file row is not a target, so the event must bubble to the panel. The
    // old handler called stopPropagation() before checking the row kind, which
    // killed this path whenever a file row was under the pointer.
    const w = await mountPanel();
    const vm = w.vm.$.setupState;
    const moveCalls = [];
    vm.ops.move = async (from, to, kind) => { moveCalls.push({ from, to, kind }); };

    const fileRow = w.findAll('.file-tree-item').find(r => r.text().includes('a.txt'));
    const ev = dragEvent({ path: 'mic-latvia/favicon.svg', kind: 'file' });
    ev.preventDefault = () => {};
    await fileRow.trigger('drop', ev);
    await new Promise(r => setTimeout(r, 10));

    expect(moveCalls).toEqual([{ from: 'mic-latvia/favicon.svg', to: 'favicon.svg', kind: 'file' }]);
    w.unmount();
  });

  it('moves a file to the root when dropped on empty space', async () => {
    const w = await mountPanel();
    const vm = w.vm.$.setupState;
    const moveCalls = [];
    // Stub the store move so the assertion is about the TARGET, not transport.
    vm.ops.move = async (from, to, kind) => { moveCalls.push({ from, to, kind }); };

    const ev = dragEvent({ path: 'mic-latvia/favicon.svg', kind: 'file' });
    ev.preventDefault = () => {};
    await w.find('.files-tree').trigger('drop', ev);
    await new Promise(r => setTimeout(r, 10));

    expect(moveCalls).toEqual([{ from: 'mic-latvia/favicon.svg', to: 'favicon.svg', kind: 'file' }]);
    w.unmount();
  });

  it('does nothing when the file is already at the root', async () => {
    const w = await mountPanel();
    const vm = w.vm.$.setupState;
    const moveCalls = [];
    vm.ops.move = async (...a) => { moveCalls.push(a); };

    const ev = dragEvent({ path: 'a.txt', kind: 'file' });
    ev.preventDefault = () => {};
    await w.find('.files-tree').trigger('drop', ev);
    await new Promise(r => setTimeout(r, 10));

    expect(moveCalls).toHaveLength(0);
    w.unmount();
  });

  it('still uploads a genuine EXTERNAL drop', async () => {
    // No DRAG_MIME payload = a file from the OS; that must reach uploadDropped.
    const w = await mountPanel();
    const vm = w.vm.$.setupState;
    let uploaded = 0;
    vm.ops.uploadDropped = async () => { uploaded++; };

    const ev = dragEvent(null, { items: [{ kind: 'file' }] });
    ev.preventDefault = () => {};
    await w.find('.files-tree').trigger('drop', ev);
    await new Promise(r => setTimeout(r, 10));

    expect(uploaded).toBe(1);
    w.unmount();
  });

  it('clears the highlight when the drag leaves the row', async () => {
    const w = await mountPanel();
    const folderRow = w.findAll('.file-tree-item').find(r => r.text().includes('Success'));
    await folderRow.trigger('dragover', dragEvent({ path: 'a.txt', kind: 'file' }));
    await new Promise(r => setTimeout(r, 10));
    expect(w.find('.drop-target').exists()).toBe(true);

    await folderRow.trigger('dragleave', { currentTarget: { contains: () => false }, relatedTarget: null });
    await new Promise(r => setTimeout(r, 10));
    expect(w.find('.drop-target').exists()).toBe(false);
    w.unmount();
  });
});
