// @vitest-environment jsdom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { reactive, nextTick } from 'vue';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { revealFileLabel } from '../utils/platform.js';

const apiMock = vi.hoisted(() => vi.fn());
vi.mock('../utils/api.js', () => ({ api: apiMock, friendlyError: (_e, f) => f }));
vi.mock('../ui/toast.js', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('../ui/confirm.js', () => ({ useConfirm: () => ({ require: vi.fn() }) }));

let chatState;
vi.mock('../stores/chat.js', () => ({
  useChatStore: () => chatState,
}));

const mounted = [];
beforeEach(() => {
  sessionStorage.clear();
  chatState = reactive({
    activeProject: { id: 'proj-a', name: 'Alpha' },
    previewFile: null,
    todos: [],
  });
  apiMock.mockReset();
});

afterEach(() => {
  while (mounted.length) {
    try { mounted.pop().unmount(); } catch { /* gone */ }
  }
});

async function mountPanel() {
  setActivePinia(createPinia());
  const FilePanel = (await import('./FilePanel.vue')).default;
  const w = mount(FilePanel, {
    props: { open: true },
    global: {
      stubs: {
        WsPanel: { template: '<div @contextmenu="$emit(\'contextmenu\', $event)"><slot /><slot name="footer-portal" /></div>' },
        WsPanelEmpty: true,
        WsDialog: true,
        WsButton: true,
        PromptDialog: true,
        ShareDialog: true,
        TransferDialog: true,
      },
    },
  });
  mounted.push(w);
  await new Promise(r => setTimeout(r, 20));
  return w;
}

describe('FilePanel project sync, live disk refresh, and Open in Explorer', () => {
  it('reloads files immediately when chat.activeProject switches', async () => {
    apiMock.mockImplementation(async (url) => {
      if (url.includes('scope=project%3Aproj-a')) {
        return { folders: [], files: [{ name: 'alpha.txt', path: 'alpha.txt', size: 12 }] };
      }
      if (url.includes('scope=project%3Aproj-b')) {
        return { folders: [], files: [{ name: 'beta.txt', path: 'beta.txt', size: 34 }] };
      }
      return { folders: [], files: [] };
    });

    const w = await mountPanel();
    expect(w.vm.visibleRows.map(r => r.name)).toEqual(['alpha.txt']);

    chatState.activeProject = { id: 'proj-b', name: 'Beta' };
    await nextTick();
    await new Promise(r => setTimeout(r, 25));

    expect(w.vm.visibleRows.map(r => r.name)).toEqual(['beta.txt']);
  });

  it('picks up externally added files silently on window focus', async () => {
    let externalAdded = false;
    apiMock.mockImplementation(async (url) => {
      if (url.includes('/api/storage/list')) {
        return {
          folders: [],
          files: externalAdded
            ? [
                { name: 'existing.txt', path: 'existing.txt', size: 10 },
                { name: 'dropped-in-explorer.txt', path: 'dropped-in-explorer.txt', size: 25 },
              ]
            : [{ name: 'existing.txt', path: 'existing.txt', size: 10 }],
        };
      }
      return {};
    });

    const w = await mountPanel();
    expect(w.vm.visibleRows.map(r => r.name)).toEqual(['existing.txt']);

    externalAdded = true;
    window.dispatchEvent(new Event('focus'));
    await new Promise(r => setTimeout(r, 25));

    expect(w.vm.visibleRows.map(r => r.name)).toEqual(['existing.txt', 'dropped-in-explorer.txt']);
  });

  it('exposes Open in Explorer on file rows and root menu and calls /reveal with the target path', async () => {
    apiMock.mockImplementation(async (url) => {
      if (url.includes('/api/storage/list')) {
        return { folders: [], files: [{ name: 'notes.md', path: 'docs/notes.md', size: 42 }] };
      }
      return {};
    });

    const w = await mountPanel();
    const fileRow = { kind: 'file', name: 'notes.md', path: 'docs/notes.md', size: 42 };
    const fileItems = w.vm.$.setupState.rowMenuItems(fileRow);
    const revealFile = fileItems.find(i => i.a === 'reveal');
    expect(revealFile).toBeTruthy();
    expect(revealFile.label).toBe(revealFileLabel());

    await w.vm.$.setupState.runAction('reveal', fileRow);
    expect(apiMock).toHaveBeenCalledWith('/api/projects/proj-a/reveal', {
      method: 'POST',
      body: { path: 'docs/notes.md' },
    });

    const rootItems = w.vm.$.setupState.rootMenuItems();
    const revealRoot = rootItems.find(i => i.a === 'revealRoot');
    expect(revealRoot).toBeTruthy();
    expect(revealRoot.label).toBe(revealFileLabel());

    await w.vm.$.setupState.runAction('revealRoot', null);
    expect(apiMock).toHaveBeenCalledWith('/api/projects/proj-a/reveal', {
      method: 'POST',
      body: { path: null },
    });
  });
});
