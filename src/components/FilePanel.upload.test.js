// @vitest-environment jsdom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

/**
 * The hidden inputs are the WHOLE upload surface — a wrong attribute here is
 * invisible in a diff and fatal in use.
 *
 * Reported 2026-10-28: "I can't upload multiple files or a folder."
 *
 *  • The only input had `multiple` but no `webkitdirectory`, so the browser
 *    could never offer a directory pick. Folder upload did not exist.
 *  • Both inputs must be `display:none` and triggered by `.click()`; a visible
 *    native input inside the panel renders a stray control.
 *  • `webkitdirectory` and `multiple` cannot share an element: setting
 *    webkitdirectory makes the browser ignore `multiple` and pick a directory.
 *    Hence two inputs, which is exactly what a careless "simplify" would merge.
 *
 * These assertions are attribute-level on purpose: they pin the contract with
 * the BROWSER, which no amount of reducer testing can cover.
 */

vi.mock('primevue/usetoast', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('primevue/useconfirm', () => ({ useConfirm: () => ({ require: vi.fn() }) }));
vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({
    activeProject: { id: 'p1', name: 'demo' },
    todos: [],
  }),
}));

async function mountPanel() {
  setActivePinia(createPinia());
  const FilePanel = (await import('./FilePanel.vue')).default;
  return mount(FilePanel, {
    props: { open: true },
    global: {
      stubs: {
        WsPanel: { template: '<div><slot /><slot name="footer-portal" /></div>' },
        WsPanelEmpty: true, WsDialog: true, WsButton: true,
      },
    },
  });
}

function mockUploadXhr() {
  const batches = [];
  class FakeXhr {
    constructor() { this.upload = {}; }
    open() {}
    setRequestHeader() {}
    send(body) {
      batches.push(body);
      this.status = 200;
      this.responseText = JSON.stringify({ done: true, uploaded: [], failed: [], total: 0 });
      this.onload?.();
    }
  }
  vi.stubGlobal('XMLHttpRequest', FakeXhr);
  return batches;
}

afterEach(() => vi.unstubAllGlobals());

describe('FilePanel upload inputs', () => {
  let wrapper;
  beforeEach(async () => { wrapper = await mountPanel(); });

  it('offers a multi-file picker', () => {
    const input = wrapper.find('input[type="file"]:not([webkitdirectory])');
    expect(input.exists()).toBe(true);
    expect(input.attributes('multiple')).toBeDefined();
  });

  it('offers a folder picker via webkitdirectory', () => {
    // Without this attribute the browser shows a FILE dialog, so the user can
    // never select a directory — the reported symptom.
    const dir = wrapper.find('input[webkitdirectory]');
    expect(dir.exists()).toBe(true);
  });

  it('hides both inputs from layout', () => {
    for (const i of wrapper.findAll('input[type="file"]')) {
      expect(i.classes()).toContain('files-file-input');
    }
  });

  it('posts a folder pick as ONE batch with per-file directories', async () => {
    // The behavioural half: a folder pick must produce ONE request carrying
    // every file plus its own target directory — not one request per file.
    const batches = mockUploadXhr();

    const dir = wrapper.find('input[webkitdirectory]');
    const mk = (rel, name) => {
      const f = new File(['x'], name, { type: 'text/plain' });
      Object.defineProperty(f, 'webkitRelativePath', { value: rel });
      return f;
    };
    Object.defineProperty(dir.element, 'files', {
      value: [mk('docs/a.txt', 'a.txt'), mk('docs/sub/b.txt', 'b.txt')],
      configurable: true,
    });
    await dir.trigger('change');
    await new Promise(r => setTimeout(r, 60));

    expect(batches).toHaveLength(1);
    const batch = batches[0];
    expect(batch.getAll('dirs')).toEqual(['docs', 'docs/sub']);
    expect(batch.getAll('filePath')).toEqual(['docs', 'docs/sub']);
  });
});

describe('FilePanel folder drop', () => {
  it('uploads a dropped folder instead of showing Operation failed', async () => {
    const wrapper = await mountPanel();
    const batches = mockUploadXhr();

    const fileEntry = { name: 'a.txt', isFile: true, isDirectory: false,
      file: (res) => res(new File(['x'], 'a.txt')) };
    const dirEntry = {
      name: 'docs', isFile: false, isDirectory: true,
      createReader() {
        let sent = false;
        return { readEntries(cb) { if (sent) return cb([]); sent = true; cb([fileEntry]); } };
      },
    };

    const tree = wrapper.find('[data-testid], .files-tree, [role="tree"]');
    const host = tree.exists() ? tree : wrapper.find('div');
    await host.trigger('drop', {
      dataTransfer: {
        items: [{ webkitGetAsEntry: () => dirEntry, getAsFile: () => null }],
        getData: () => '',
        types: [],
      },
    });
    await new Promise(r => setTimeout(r, 60));

    // One batch request, with the dropped folder as the file's directory.
    expect(batches).toHaveLength(1);
    const batch = batches[0];
    expect(batch.getAll('dirs')).toEqual(['docs']);
    expect(batch.getAll('filePath')).toEqual(['docs']);

    // And no error toast.
    const text = wrapper.text();
    expect(text).not.toContain('Operation failed');
  });
});

/**
 * The header Upload button must OFFER both choices.
 *
 * It used to call `fileInput.click()` directly, so the one visible upload
 * affordance meant "files only" — folder upload existed but only behind a
 * right-click, which reads as absent (reported 2026-10-29: "when I click
 * upload, I cant select folder").
 */
describe('FilePanel Upload button', () => {
  it('opens a menu offering files AND folder', async () => {
    const wrapper = await mountPanel();
    // The button lives in the stubbed header; drive the same handler the
    // template binds so the assertion is about behaviour, not markup plumbing.
    wrapper.vm.openUploadMenu?.({ currentTarget: null });
    await wrapper.vm.$nextTick();

    // The context menu is teleported to <body> (the panel card uses transform,
    // which broke fixed positioning), so it is no longer inside `wrapper`.
    const items = Array.from(document.body.querySelectorAll('.files-menu-item')).map(b => b.textContent.trim());
    expect(items).toContain('Upload files…');
    expect(items).toContain('Upload folder…');
  });
});

/**
 * Two UI reports from 2026-10-29:
 *   "There is absolutely no response that files are uploading"
 *   "the drag and drop box stays only within height of that one file"
 */
describe('FilePanel transfer feedback and drop target', () => {
  it('draws EXACTLY ONE loading indicator during an upload', async () => {
    // Reported 2026-11-01: uploading showed TWO stacked violet sweeps. The
    // panel's own WsPanel bar (`:busy`, fed by `uploading`) was already the
    // app-wide indicator; a second `aj-hairline` was added here for the same
    // operation. One operation, one indicator.
    const wrapper = await mountPanel();
    wrapper.vm.ops.progress.value = { total: 10, done: 3, bytesSent: 300, bytesTotal: 1000, label: '10 files' };
    await wrapper.vm.$nextTick();

    // No panel-local hairline: the WsPanel stub owns the busy bar.
    expect(wrapper.find('.aj-hairline').exists()).toBe(false);
    // No bespoke transfer card either.
    expect(wrapper.find('.files-transfer').exists()).toBe(false);
  });

  it('still announces the count to screen readers', async () => {
    // The sweep is indeterminate (one batch request cannot report per-file
    // progress), so the count must remain available non-visually.
    const wrapper = await mountPanel();
    wrapper.vm.ops.progress.value = { total: 10, done: 3, bytesSent: 0, bytesTotal: 0, label: '10 files' };
    await wrapper.vm.$nextTick();
    expect(wrapper.text()).toContain('Uploading 3 of 10');
  });

  it('accepts a drop on the PANEL, not only on the row list', async () => {
    // The dashed target used to be the tree element, which is only as tall as
    // the rows — one file meant a 34px sliver.
    const wrapper = await mountPanel();
    let dropped = false;
    const ops = wrapper.vm.ops;
    const orig = ops.uploadDropped;
    ops.uploadDropped = async () => { dropped = true; return { uploaded: [], failed: [] }; };

    await wrapper.trigger('drop', { dataTransfer: { items: [{}], getData: () => '', types: [] } });
    await new Promise(r => setTimeout(r, 30));

    ops.uploadDropped = orig;
    expect(dropped).toBe(true);
  });
});

/**
 * The Upload menu opened in the TOP-LEFT CORNER of the window (reported
 * 2026-10-29, with a screenshot).
 *
 * `openUploadMenu` read `event.currentTarget`. The click travels
 * WsIconButton → WsPanel → this handler, so by the time the handler runs the
 * browser has finished dispatching and `currentTarget` is null — the anchor
 * fell back to (0,0).
 *
 * Verified in a real browser: with the handler deferred (exactly like the emit
 * hop), `currentTarget` is null while `target.closest('button')` still yields
 * the button's rect. The fix resolves the button from `event.target`.
 */
describe('Upload menu anchors to its button', () => {
  it('never emits NaN coordinates when the anchor is unresolvable', async () => {
    // NaNpx is silently dropped by the browser, which would put the menu back at
    // 0,0 — the original bug, just reached a different way.
    const wrapper = await mountPanel();
    wrapper.vm.openUploadMenu({ target: null, currentTarget: null });
    await wrapper.vm.$nextTick();

    const style = document.body.querySelector('.files-menu')?.getAttribute('style') || '';
    expect(style).not.toContain('NaN');
  });
});
