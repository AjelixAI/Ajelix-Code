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
vi.mock('primevue/usetoast', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('primevue/useconfirm', () => ({ useConfirm: () => ({ require: vi.fn() }) }));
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
chatMock.projects = ref([
  { id: 'p1', name: 'Demo', colorHex: '#93C5FD' },
  { id: 'p2', name: 'Sales Agent', colorHex: '#86EFAC' },
]);

function mountSidebar() {
  setActivePinia(createPinia());
  return mount(WsSidebar, {
    props: { open: true },
    global: {
      stubs: {
        WsMenu: { template: '<div><slot name="trigger" :toggle="() => {}" :open="false" /><slot name="default" :close="() => {}" /></div>' },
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
  it('renders a colored initial tile for every project menu row', () => {
    const w = mountSidebar();
    const tiles = w.findAll('.sb-menu-project-tile');
    expect(tiles.map(t => t.text())).toEqual(['D', 'S']);
    expect(tiles[0].attributes('style')).toContain('background-color');
    expect(tiles[1].attributes('style')).toContain('background-color');
    w.unmount();
  });

  it('refuses to create a project until a folder is chosen', async () => {
    const w = mountSidebar();
    await w.find('button[aria-label="New project"]').trigger('click');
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
    const w = mountSidebar();
    await w.find('button[aria-label="Edit project"]').trigger('click');
    expect(w.text()).toContain('/home/me/code/demo');
    expect(w.find('[aria-label="Choose project folder"]').exists()).toBe(false);
    w.unmount();
    chatMock.activeProject = ref({ id: 'p1', name: 'Demo', colorHex: '#93C5FD' });
  });

  it('opens the full settings form on plus and creates name, color and instructions together', async () => {
    const w = mountSidebar();
    await w.find('button[aria-label="New project"]').trigger('click');

    expect(w.find('.dialog-stub h2').text()).toBe('New project');
    expect(w.find('[aria-label="Project instructions"]').exists()).toBe(true);
    expect(w.findAll('.dlg-swatch')).toHaveLength(16);
    expect(w.text()).not.toContain('Delete project');

    await w.find('[aria-label="Project name"]').setValue('Content');
    await w.find('[aria-label="Project instructions"]').setValue('Friendly tone');
    await w.find('[aria-label="Green"]').trigger('click');
    // A project IS a folder: pick one before the dialog will create anything.
    await w.find('[aria-label="Choose project folder"]').trigger('click');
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
});
