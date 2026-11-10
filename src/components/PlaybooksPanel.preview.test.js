// @vitest-environment happy-dom
// Playbooks open in the SHARED preview dock, like skills and workspace files.
//
// They used to open a bespoke modal (PlaybookContentDialog). The dock is now the
// one editor, but playbooks keep their own save contract: PUT
// /api/playbooks/{name} forks official content into the workspace, validates
// referenced files and rewrites the frontmatter name. So the preview payload
// carries a saveOverride rather than letting the dock write raw bytes.
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

const apiMock = vi.hoisted(() => vi.fn(async () => ({ items: [] })));
vi.mock('../utils/api.js', () => ({
  api: apiMock,
  ApiError: class E extends Error {},
  ApiUnauthorized: class E extends Error {},
  friendlyError: (_e, f) => f,
}));
vi.mock('primevue/usetoast', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('primevue/useconfirm', () => ({ useConfirm: () => ({ require: vi.fn() }) }));
const chatMock = vi.hoisted(() => ({ activeProject: { id: 'p1', name: 'Demo' } }));
vi.mock('../stores/chat.js', () => ({ useChatStore: () => chatMock }));

import PlaybooksPanel from './PlaybooksPanel.vue';

function mountPanel() {
  setActivePinia(createPinia());
  return mount(PlaybooksPanel, {
    props: { open: true },
    global: { stubs: { WsPanel: { template: '<div><slot /></div>' }, WsPanelEmpty: true, WsDialog: true } },
  });
}

beforeEach(() => { apiMock.mockClear(); });

describe('playbook preview', () => {
  it('emits a preview payload instead of opening a modal', async () => {
    apiMock.mockImplementation(async (url) => {
      const u = String(url);
      if (u.includes('/api/playbooks/')) {
        return { name: 'weekly', markdown: '# Weekly', workspaceId: 'ws-1' };
      }
      return { items: [] };
    });
    const w = mountPanel();
    await w.vm.$.setupState.viewPlaybook({ name: 'weekly' });
    const events = w.emitted('preview');
    expect(events).toBeTruthy();
    const [payload] = events[0];
    expect(payload.path).toBe('.playbooks/weekly/PLAYBOOK.md');
    expect(payload.name).toBe('PLAYBOOK.md');
    expect(payload.scope).toBe('workspace:ws-1');
    expect(payload.readOnly).toBe(false);
    expect(typeof payload.saveOverride).toBe('function');
    w.unmount();
  });

  it('saves through PUT /api/playbooks/{name}, not raw storage bytes', async () => {
    apiMock.mockImplementation(async (url) => {
      const u = String(url);
      if (u.includes('/api/playbooks/')) return { name: 'weekly', markdown: '# Weekly', workspaceId: 'ws-1' };
      return { items: [] };
    });
    const w = mountPanel();
    await w.vm.$.setupState.viewPlaybook({ name: 'weekly' });
    const [payload] = w.emitted('preview')[0];

    apiMock.mockClear();
    await payload.saveOverride('# Weekly\n\n## Steps\n- [ ] one');

    const put = apiMock.mock.calls.find(c => c[1]?.method === 'PUT');
    expect(put).toBeTruthy();
    expect(String(put[0])).toBe('/api/playbooks/weekly');
    expect(put[1].body.markdown).toContain('## Steps');
    expect(put[1].body.projectId).toBe('p1');
    // Must never fall back to the byte-level storage endpoint.
    expect(apiMock.mock.calls.some(c => String(c[0]).includes('/api/storage/upload'))).toBe(false);
    w.unmount();
  });

  it('refuses to open with no project (the read needs one)', async () => {
    const saved = chatMock.activeProject;
    chatMock.activeProject = null;
    try {
      const w = mountPanel();
      await w.vm.$.setupState.viewPlaybook({ name: 'weekly' });
      expect(w.emitted('preview')).toBeFalsy();
      w.unmount();
    } finally { chatMock.activeProject = saved; }
  });
});
