// @vitest-environment jsdom
// "Edit with AI" from the file context menu.
//
// Regression guard: right-click a file -> Edit with AI -> Start editing threw
// "Cannot read properties of undefined (reading 'replace')" from
// newChatForPath. The emit read `editAiTarget?.path` — a REF, not its value — so
// in <script> it produced undefined. The dialog still rendered the path because
// templates auto-unwrap, which is exactly what hid the bug.
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

const apiMock = vi.hoisted(() => vi.fn(async () => ({ files: [] })));
vi.mock('../utils/api.js', () => ({ api: apiMock, friendlyError: (_e, f) => f }));
vi.mock('../ui/toast.js', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('../ui/confirm.js', () => ({ useConfirm: () => ({ require: vi.fn() }) }));
vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({ activeProject: { id: 'p1', name: 'demo' }, todos: [] }),
}));

const mounted = [];
afterEach(() => {
  while (mounted.length) { try { mounted.pop().unmount(); } catch { /* gone */ } }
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

describe('Edit with AI emits the real target', () => {
  beforeEach(() => {
    apiMock.mockImplementation(async () => ({ files: [] }));
  });

  it('emits a path, not undefined, when the target is set', async () => {
    const w = await mountPanel();
    // Drive the same state the context-menu 'editai' action sets.
    const vm = w.vm;
    vm.$.setupState.editAiTarget = { path: 'reports/q1.md', name: 'q1.md', kind: 'file' };
    vm.$.setupState.editAiInstruction = 'shorten it';
    await new Promise(r => setTimeout(r, 10));

    vm.$.setupState.startEditAi();
    await new Promise(r => setTimeout(r, 10));

    const events = w.emitted('editai');
    expect(events).toBeTruthy();
    const [payload] = events[0];
    expect(payload.path).toBe('reports/q1.md');
    expect(payload.name).toBe('q1.md');
    expect(payload.instruction).toBe('shorten it');
  });

  it('emits nothing when no target was set', async () => {
    const w = await mountPanel();
    const vm = w.vm;
    vm.$.setupState.editAiTarget = null;
    await new Promise(r => setTimeout(r, 10));
    vm.$.setupState.startEditAi();
    await new Promise(r => setTimeout(r, 10));
    expect(w.emitted('editai')).toBeFalsy();
  });

  it('offers Edit with AI on app folders (apps/<name>) but not on apps/ root or plain folders', async () => {
    const w = await mountPanel();
    const { rowMenuItems } = w.vm.$.setupState;
    const appRow = { kind: 'folder', path: 'apps/invoice-tracker', name: 'invoice-tracker' };
    const rootRow = { kind: 'folder', path: 'apps', name: 'apps' };
    const plainRow = { kind: 'folder', path: 'reports', name: 'reports' };

    expect(rowMenuItems(appRow).some(i => i.a === 'editai')).toBe(true);
    expect(rowMenuItems(rootRow).some(i => i.a === 'editai')).toBe(false);
    expect(rowMenuItems(plainRow).some(i => i.a === 'editai')).toBe(false);
  });
});
