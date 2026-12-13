// @vitest-environment happy-dom
// Right-click a chat row opens the same actions the ellipsis menu offers.
//
// WsMenu anchors to its TRIGGER element, so it cannot open at the pointer. The
// shared WsContextMenu primitive is cursor-anchored; the sidebar feeds it the
// same item list so the two entry points cannot drift.
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

// storeToRefs only returns REAL refs, so these are created after the imports
// below and attached to the mock (vi.hoisted runs before them).
const chatMock = vi.hoisted(() => ({
  chats: [{ id: 'c1', topic: 'First chat', starred: false }],
  activeProject: { id: 'p1', name: 'Demo' },
  projects: [{ id: 'p1', name: 'Demo' }],
  agents: [],
  isStreaming: false,
  pendingTodosOf: () => 0,
  pendingQuestions: [],
  runningChatIds: new Set(),
  toggleStar: vi.fn(),
  deleteChat: vi.fn(),
  renameChat: vi.fn(),
  loadChats: vi.fn(),
  loadProjects: vi.fn(async () => []),
  loadAgents: vi.fn(),
  loadModelCatalog: vi.fn(),
  meta: { projectId: 'p1' },
  switchProject: vi.fn(),
  openChat: vi.fn(),
}));

vi.mock('../stores/chat.js', () => ({ useChatStore: () => chatMock }));

// Real refs, created after hoisting so storeToRefs can unwrap them.
const { ref } = await import('vue');
chatMock.projectId = ref('p1');
chatMock.projects = ref([{ id: 'p1', name: 'Demo' }]);
chatMock.chatId = ref('c1');
chatMock.chatsLoading = ref(false);
chatMock.chatsError = ref('');
vi.mock('../stores/session.js', () => ({
  useSessionStore: () => ({ user: { userName: 'A', email: 'a@b.c' }, logout: vi.fn(), workspaces: [], currentWorkspaceId: null }),
}));
const apiMock = vi.hoisted(() => vi.fn(async () => ({})));
vi.mock('../utils/api.js', () => ({ api: apiMock, friendlyError: (_e, f) => f, ApiUnauthorized: class extends Error {} }));
vi.mock('../ui/toast.js', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('../ui/confirm.js', () => ({ useConfirm: () => ({ require: vi.fn() }) }));
vi.mock('./useShell.js', () => ({
  useShell: () => ({ resolvedTheme: { value: 'light' }, isMobile: { value: false }, setTheme: vi.fn() }),
}));

import WsSidebar from './WsSidebar.vue';

function mountSidebar() {
  setActivePinia(createPinia());
  return mount(WsSidebar, {
    props: { open: true },
    global: {
      stubs: {
        WsMenu: { template: '<div><slot name="trigger" :toggle="() => {}" :open="false" /><slot name="default" :close="() => {}" /></div>' },
        WsMenuItem: { template: '<div><slot /></div>' },
        WsMenuDivider: true, WsDialog: true, WsInput: true, WsButton: true,
        WsIcon: true, UiSpinner: true, WsPanelEmpty: true, WorkspaceMembersDialog: true,
        WsContextMenu: {
          props: ['open', 'x', 'y', 'items', 'label'],
          emits: ['select', 'close'],
          template: '<div v-if="open" class="ctx-stub"><button v-for="i in items.filter(x => !x.separator)" :key="i.key" class="ctx-item" @click="$emit(\'select\', i)">{{ i.label }}</button></div>',
        },
      },
      directives: { tooltip: {} },
    },
  });
}

beforeEach(() => { chatMock.toggleStar.mockClear(); chatMock.deleteChat.mockClear(); apiMock.mockClear(); });

describe('chat row context menu', () => {
  it('opens on right-click and lists the row actions', async () => {
    const w = mountSidebar();
    const row = w.find('.aj-tree-row[aria-level="2"]');
    expect(row.exists()).toBe(true);
    await row.trigger('contextmenu', { clientX: 40, clientY: 60 });
    await new Promise(r => setTimeout(r, 10));
    const ctx = w.find('.ctx-stub');
    expect(ctx.exists()).toBe(true);
    expect(ctx.text()).toContain('Rename');
    expect(ctx.text()).toContain('Star');
    expect(ctx.text()).toContain('Export as Markdown');
    expect(ctx.text()).toContain('Delete');
    w.unmount();
  });

  it('does not open a chat or navigate on right-click', async () => {
    const w = mountSidebar();
    chatMock.openChat.mockClear();
    await w.find('.aj-tree-row[aria-level="2"]').trigger('contextmenu', { clientX: 10, clientY: 10 });
    await new Promise(r => setTimeout(r, 10));
    expect(chatMock.openChat).not.toHaveBeenCalled();
    w.unmount();
  });

  it('runs the action from the context menu', async () => {
    const w = mountSidebar();
    await w.find('.aj-tree-row[aria-level="2"]').trigger('contextmenu', { clientX: 10, clientY: 10 });
    await new Promise(r => setTimeout(r, 10));
    const star = w.findAll('.ctx-item').find(b => b.text().includes('Star'));
    await star.trigger('click');
    expect(chatMock.toggleStar).toHaveBeenCalledWith('c1');
    w.unmount();
  });

  it('right-clicking a project row offers Open in Explorer and invokes reveal', async () => {
    const w = mountSidebar();
    const projectRow = w.find('.aj-tree-row[aria-level="1"]');
    expect(projectRow.exists()).toBe(true);
    await projectRow.trigger('contextmenu', { clientX: 24, clientY: 32 });
    await new Promise(r => setTimeout(r, 10));
    const ctx = w.find('.ctx-stub');
    expect(ctx.exists()).toBe(true);
    expect(ctx.text()).toContain('Open in Explorer');
    const openBtn = w.findAll('.ctx-item').find(b => b.text().includes('Open in Explorer'));
    await openBtn.trigger('click');
    expect(apiMock).toHaveBeenCalledWith('/api/projects/p1/reveal', { method: 'POST', body: { path: null } });
    w.unmount();
  });
});
