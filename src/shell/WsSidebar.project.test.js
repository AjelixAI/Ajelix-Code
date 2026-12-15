// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

const chatMock = vi.hoisted(() => ({
  chats: [], activeProject: { id: 'p1', name: 'Demo', colorHex: '#93C5FD' },
  projects: [
    { id: 'p1', name: 'Demo', colorHex: '#93C5FD' },
    { id: 'p2', name: 'Sales Agent', colorHex: '#86EFAC' },
  ],
  agents: [], isStreaming: false, pendingQuestions: [], runningChatIds: new Set(),
  meta: {}, projectId: null, chatId: null, chatsLoading: false, chatsError: '',
  pendingTodosOf: () => 0, toggleStar: vi.fn(), deleteChat: vi.fn(), renameChat: vi.fn(),
  loadChats: vi.fn(), switchProject: vi.fn(), openChat: vi.fn(),
  loadProjects: vi.fn(async () => {}), loadAgents: vi.fn(), loadModelCatalog: vi.fn(),
}));
const apiMock = vi.hoisted(() => vi.fn(async (path, init) =>
  path === '/api/projects' && init?.method === 'POST'
    ? { id: 'p3', name: 'Content', context: 'Friendly tone', colorHex: '#86EFAC' }
    : {}));

vi.mock('../stores/chat.js', () => ({ useChatStore: () => chatMock }));
vi.mock('../stores/session.js', () => ({
  useSessionStore: () => ({ user: { userName: 'A', email: 'a@b.c' }, logout: vi.fn(), workspaces: [], currentWorkspaceId: null }),
}));
const folderMock = vi.hoisted(() => vi.fn(async () => '/home/me/code/content'));
vi.mock('../utils/api.js', () => ({
  api: apiMock, ApiUnauthorized: class extends Error {}, friendlyError: (_e, f) => f,
  chooseProjectFolder: folderMock,
}));
vi.mock('../ui/toast.js', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('../ui/confirm.js', () => ({ useConfirm: () => ({ require: vi.fn() }) }));
vi.mock('./useShell.js', () => ({
  useShell: () => ({ resolvedTheme: { value: 'light' }, isMobile: { value: false }, setTheme: vi.fn() }),
}));

import WsSidebar from './WsSidebar.vue';
const { ref } = await import('vue');
chatMock.projectId = ref('p1');
chatMock.chatId = ref(null);
chatMock.chatsLoading = ref(false);
chatMock.chatsError = ref('');
chatMock.activeProject = ref({ id: 'p1', name: 'Demo', colorHex: '#93C5FD' });
chatMock.chats = [];
chatMock.projects = ref([
  { id: 'p1', name: 'Demo', colorHex: '#93C5FD' },
  { id: 'p2', name: 'Sales Agent', colorHex: '#86EFAC' },
]);

// The project menu is gone: a project is a folder, so adding one is a button
// and the tree below lists every folder. Selectors live here once.
const SELECTORS = {
  // Panel-level action is a menu with two intents: open an existing folder
  // (the common case) or create a new project.
  addFolder: 'button[aria-label="Add project"]',
  newProjectItem: '.ws-menu-item',
  // Project settings live in the tree header, which only exists for a
  // project that HAS sessions.
  editProject: '[aria-label^="Project options"]',
  chooseFolder: '[aria-label="Choose project folder"]',
};

/** Open the "Add project" menu and pick "New project…". */
async function openNewProject(w) {
  const item = w.findAll(SELECTORS.newProjectItem).find(i => i.text().startsWith('New project'));
  expect(item).toBeTruthy();
  await item.trigger('click');
  await new Promise(r => setTimeout(r, 10));
}

function mountSidebar() {
  setActivePinia(createPinia());
  return mount(WsSidebar, {
    props: { open: true },
    global: {
      stubs: {
        WsMenu: { template: '<div><slot name="trigger" :toggle="() => {}" :open="false" /><slot name="default" :close="() => {}" /></div>' },
        UiSpinner: true,
        WsDialog: {
          props: ['open', 'title'],
          template: '<section v-if="open" class="dialog-stub"><h2>{{ title }}</h2><slot /><footer><slot name="footer" /></footer></section>',
        },
        WsInput: {
          props: ['modelValue'], emits: ['update:modelValue'],
          template: '<input :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)" />',
        },
        WsButton: { template: '<button><slot /></button>' },
        WsMenuDivider: true, WsIcon: true, UiSpinner: true, WsPanelEmpty: true,
        WorkspaceMembersDialog: true, WsContextMenu: true,
      },
      directives: { tooltip: {} },
    },
  });
}

beforeEach(() => { apiMock.mockClear(); document.body.innerHTML = ''; });

describe('project selector and full project dialog', () => {
  it('renders one tree header per project, each with a folder icon and name', async () => {
    chatMock.projects.value = [
      { id: 'p1', name: 'Demo', colorHex: '#93C5FD' },
      { id: 'p2', name: 'Sales Agent', colorHex: '#86EFAC' },
    ];
    chatMock.chats = [
      { id: 'c1', projectId: 'p1', topic: 'one' },
      { id: 'c2', projectId: 'p2', topic: 'two' },
    ];
    const w = mountSidebar();
    await new Promise(r => setTimeout(r, 10));
    // One row per FOLDER plus one per session: assert the folder rows.
    const heads = w.findAll('.aj-tree-row[aria-level="1"]');
    expect(heads.length).toBe(2);
    // A project is a DIRECTORY: a folder glyph, not a coloured letter avatar.
    expect(w.findAll('.folder-icon').length).toBeGreaterThanOrEqual(2);
    const names = w.findAll('.aj-tree-row[aria-level="1"] .aj-tree-name').map(t => t.text());
    expect(names).toEqual(['Demo', 'Sales Agent']);
    // Sessions are nested under their project, not in date buckets.
    expect(w.findAll('.aj-tree-row[aria-level="2"]').length).toBe(2);
    w.unmount();
  });

  // A project IS a folder, so it must appear the moment it is added. It used
  // to be skipped while it had no sessions (`if (chats.length)`), which made a
  // newly added folder invisible until the first chat existed.
  it('lists a project that has no sessions yet', async () => {
    chatMock.projects.value = [{ id: 'p9', name: 'Freshly Added', path: '/code/fresh' }];
    chatMock.chats = [];
    const w = mountSidebar();
    await new Promise(r => setTimeout(r, 10));
    expect(w.findAll('.aj-tree-row').length).toBe(1);
    expect(w.text()).toContain('Freshly Added');
    // Empty is a state, not a gap: it says so and offers the action.
    
    expect(w.find('.aj-tree-kebab').exists()).toBe(true);
    w.unmount();
  });

  it('refuses to create a project until a folder is chosen', async () => {
    const w = mountSidebar();
    await openNewProject(w);
    await w.find('[aria-label="Project name"]').setValue('Content');

    // The regression this locks: creating a project used to invent a folder
    // under Documents. Nothing may be sent without a picked path.
    const create = w.findAll('button').find(b => b.text() === 'Create project');
    await create.trigger('click');
    await new Promise(r => setTimeout(r, 20));

    // The create button stays disabled until a folder exists, so no request is
    // even attempted — the failure mode is impossible, not merely rejected.
    const posts = apiMock.mock.calls.filter(([path, init]) => path === '/api/projects' && init?.method === 'POST');
    expect(posts).toHaveLength(0);
    expect(w.text()).toContain('Choose folder…');
    w.unmount();
  });

  it('shows the project folder in settings and does not offer to change it', async () => {
    chatMock.activeProject = ref({ id: 'p1', name: 'Demo', colorHex: '#93C5FD', path: '/home/me/code/demo' });
    // The tree header reads the PROJECTS list, so the path must live there.
    chatMock.projects.value = [{ id: 'p1', name: 'Demo', colorHex: '#93C5FD', path: '/home/me/code/demo' }];
    chatMock.chats = [{ id: 'c1', projectId: 'p1', topic: 'one' }];
    const w = mountSidebar();
    await w.find(SELECTORS.editProject).trigger('click');
    expect(w.text()).toContain('/home/me/code/demo');
    expect(w.find(SELECTORS.chooseFolder).exists()).toBe(false);
    w.unmount();
    chatMock.activeProject = ref({ id: 'p1', name: 'Demo', colorHex: '#93C5FD' });
    chatMock.projects.value = [
      { id: 'p1', name: 'Demo', colorHex: '#93C5FD' },
      { id: 'p2', name: 'Sales Agent', colorHex: '#86EFAC' },
    ];
    chatMock.chats = [];
  });

  it('opens the full settings form on plus and creates name, color and instructions together', async () => {
    const w = mountSidebar();
    await openNewProject(w);

    expect(w.find('.dialog-stub h2').text()).toBe('New project');
    expect(w.find('[aria-label="Project instructions"]').exists()).toBe(true);
    expect(w.findAll('.dlg-swatch')).toHaveLength(16);
    expect(w.text()).not.toContain('Delete project');

    await w.find('[aria-label="Project name"]').setValue('Content');
    await w.find('[aria-label="Project instructions"]').setValue('Friendly tone');
    await w.find('[aria-label="Green"]').trigger('click');
    // A project IS a folder: pick one before the dialog will create anything.
    await w.find(SELECTORS.chooseFolder).trigger('click');
    await new Promise(r => setTimeout(r, 10));
    expect(folderMock).toHaveBeenCalled();
    const create = w.findAll('button').find(b => b.text() === 'Create project');
    await create.trigger('click');
    await new Promise(r => setTimeout(r, 20));

    const call = apiMock.mock.calls.find(([path, init]) => path === '/api/projects' && init?.method === 'POST');
    expect(call).toBeTruthy();
    expect(call[1].body).toEqual({
      name: 'Content', context: 'Friendly tone', colorHex: '#86EFAC',
      path: '/home/me/code/content',
    });
    w.unmount();
  });

  it('sorts project folders and chats by latest message date without jumping on selection', async () => {
    chatMock.projects.value = [
      { id: 'p-old', name: 'Older Project', updatedAt: '2026-12-01T10:00:00Z' },
      { id: 'p-new', name: 'Recent Project', updatedAt: '2026-12-02T10:00:00Z' },
      { id: 'p-empty', name: 'Fresh Empty', updatedAt: '2026-12-08T10:00:00Z' },
    ];
    chatMock.chats = [
      { id: 'c-old', projectId: 'p-old', topic: 'Old chat', lastMessageAt: '2026-12-05T10:00:00Z' },
      { id: 'c-new-1', projectId: 'p-new', topic: 'Earlier in recent', lastMessageAt: '2026-12-07T10:00:00Z' },
      { id: 'c-new-2', projectId: 'p-new', topic: 'Latest in recent', lastMessageAt: '2026-12-09T12:00:00Z' },
    ];
    // Even when the older project is active, folders stay ordered by latest activity.
    chatMock.projectId.value = 'p-old';
    chatMock.activeProject.value = chatMock.projects.value[0];

    const w = mountSidebar();
    await new Promise(r => setTimeout(r, 10));

    const folderNames = () => w.findAll('.aj-tree-row[aria-level="1"] .aj-tree-name').map(t => t.text());
    const chatTitles = () => w.findAll('.aj-tree-row[aria-level="2"] .aj-tree-name').map(t => t.text());

    expect(folderNames()).toEqual(['Recent Project', 'Fresh Empty', 'Older Project']);
    expect(chatTitles()).toEqual(['Latest in recent', 'Earlier in recent', 'Old chat']);

    // Switching active project must NOT jump the folder order.
    chatMock.projectId.value = 'p-new';
    await new Promise(r => setTimeout(r, 10));
    expect(folderNames()).toEqual(['Recent Project', 'Fresh Empty', 'Older Project']);

    w.unmount();
  });

  it('collapses and expands all project folders from the Explorer header', async () => {
    chatMock.projects.value = [
      { id: 'p-1', name: 'Alpha', updatedAt: '2026-12-09T10:00:00Z' },
      { id: 'p-2', name: 'Beta', updatedAt: '2026-12-08T10:00:00Z' },
    ];
    chatMock.chats = [
      { id: 'c-1', projectId: 'p-1', topic: 'Alpha chat', lastMessageAt: '2026-12-09T10:00:00Z' },
      { id: 'c-2', projectId: 'p-2', topic: 'Beta chat', lastMessageAt: '2026-12-08T10:00:00Z' },
    ];
    const w = mountSidebar();
    await new Promise(r => setTimeout(r, 10));

    const collapseBtn = w.find('[aria-label="Collapse all projects"]');
    const expandBtn = w.find('[aria-label="Expand all projects"]');
    expect(collapseBtn.exists()).toBe(true);
    expect(expandBtn.exists()).toBe(true);
    expect(expandBtn.attributes('disabled')).toBeDefined();
    expect(w.findAll('.aj-tree-row[aria-level="2"]')).toHaveLength(2);

    await collapseBtn.trigger('click');
    expect(w.findAll('.aj-tree-row[aria-level="2"]')).toHaveLength(0);
    expect(collapseBtn.attributes('disabled')).toBeDefined();
    expect(expandBtn.attributes('disabled')).toBeUndefined();

    await expandBtn.trigger('click');
    expect(w.findAll('.aj-tree-row[aria-level="2"]')).toHaveLength(2);
    expect(expandBtn.attributes('disabled')).toBeDefined();

    w.unmount();
  });
});
