// @vitest-environment happy-dom
// Skills must be attachable while CREATING an agent, like MCP servers are.
//
// Regression guard: the skills tab showed "Skills attach after the agent
// exists. Create the agent first, then open it to attach skills." Two causes,
// both client-side:
//   1. loadAgentSkills bailed on `if (!key) return` — and the DIRECTORY load
//      lived inside that function, so create mode had no catalog to show.
//   2. save() only ran applySkillDelta when `editing`, so even a draft made in
//      create mode was thrown away.
// The directory endpoint is already workspace-scoped server-side
// (WorkspaceId == null || WorkspaceId == current), so nothing new is needed.
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

const apiMock = vi.hoisted(() => vi.fn(async () => ({})));
vi.mock('../utils/api.js', () => ({
  api: apiMock,
  ApiError: class E extends Error {},
  ApiUnauthorized: class E extends Error {},
  friendlyError: (_e, f) => f,
}));
vi.mock('../ui/toast.js', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('../ui/confirm.js', () => ({ useConfirm: () => ({ require: vi.fn() }) }));
vi.mock('../stores/chat.js', () => ({ useChatStore: () => ({ activeProject: { id: 'p1' }, modelCatalog: [], loadModelCatalog: vi.fn() }) }));

import AgentEditorDialog from './AgentEditorDialog.vue';

const DIR = { items: [
  { id: 's1', name: 'pdf', description: 'PDF tools' },
  { id: 's2', name: 'docx', description: 'Word tools' },
] };

// `reset()` runs on the open WATCHER, so mounting already-open skips seeding.
// Mount closed and open it, exactly like the panel does.
async function mountEditor(agent = null) {
  setActivePinia(createPinia());
  const w = mount(AgentEditorDialog, {
    props: { open: false, agent, existingKeys: [] },
    global: {
      stubs: {
        WsDialog: { template: '<div><slot /><slot name="footer" /></div>' },
        WsPanelEmpty: { props: ['label'], template: '<div class="empty">{{ label }}</div>' },
        WsIcon: true, WsChip: true, WsIconButton: true, WsButton: true,
        Switch: { props: ['modelValue'], template: '<button class="sw" @click="$emit(\'update:modelValue\', !modelValue)" />' },
        WsMenu: true,
      },
      directives: { tooltip: {} },
    },
  });
  await w.setProps({ open: true });
  await new Promise(r => setTimeout(r, 40));
  return w;
}

beforeEach(() => {
  apiMock.mockReset();
  apiMock.mockImplementation(async (url) => {
    const u = String(url);
    if (u.includes('/api/skills/directory')) return DIR;
    if (u.includes('/installed')) return [];
    if (u.includes('/catalog')) return { tools: [], guardrails: [] };
    return {};
  });
});

describe('skills during agent creation', () => {
  it('loads the workspace directory with no agent key', async () => {
    const w = await mountEditor(null);
    await new Promise(r => setTimeout(r, 40));
    // The catalog request must happen in CREATE mode too.
    expect(apiMock.mock.calls.some(c => String(c[0]).includes('/api/skills/directory'))).toBe(true);
    w.unmount();
  });

  it('does not show the "attach after the agent exists" dead end', async () => {
    const w = await mountEditor(null);
    await new Promise(r => setTimeout(r, 40));
    expect(w.text()).not.toContain('Skills attach after the agent exists');
    w.unmount();
  });

  it('applies the skills draft right after creating the agent', async () => {
    const w = await mountEditor(null);
    await new Promise(r => setTimeout(r, 40));

    const vm = w.vm.$.setupState;
    vm.activeTab = 'skills';
    vm.form.displayName = 'New Agent';
    vm.skillSel = { pdf: true };
    await new Promise(r => setTimeout(r, 10));

    await vm.save();
    await new Promise(r => setTimeout(r, 40));

    const put = apiMock.mock.calls.find(c => String(c[0]).includes('/skills') && c[1]?.method === 'PUT');
    expect(put).toBeTruthy();
    // The draft must ride along with the create, not wait for a second visit.
    expect(put[1].body.names).toEqual(['pdf']);
    w.unmount();
  });

  it('shows installed plugins even with zero own skills, filters by query, and saves plugin names', async () => {
    apiMock.mockImplementation(async (url) => {
      const u = String(url);
      if (u.includes('/api/skills/directory')) return { items: [] };
      if (u.includes('/api/plugins')) {
        return [{ id: 'plugin-abc123', name: 'remotion', version: '4.0.0', enabled: true, description: 'Video toolkit', skillIds: ['s1'] }];
      }
      if (u.includes('/installed')) return [];
      return {};
    });

    const w = await mountEditor(null);
    await new Promise(r => setTimeout(r, 40));

    const vm = w.vm.$.setupState;
    vm.activeTab = 'skills';
    vm.form.displayName = 'Video Agent';
    await new Promise(r => setTimeout(r, 10));

    // Must render Plugins section even when the user has 0 own skills.
    expect(w.text()).toContain('remotion');
    expect(w.text()).toContain('1 skill');

    // Searching filters plugins too.
    vm.skillQuery = 'nonexistent';
    await new Promise(r => setTimeout(r, 10));
    expect(w.text()).not.toContain('remotion');

    vm.skillQuery = 'video';
    await new Promise(r => setTimeout(r, 10));
    expect(w.text()).toContain('remotion');

    // Toggle plugin on and save: pluginIds stores canonical plugin NAME.
    vm.pluginSel = { remotion: true };
    await vm.save();
    await new Promise(r => setTimeout(r, 40));

    const agentPut = apiMock.mock.calls.find(c => String(c[0]).includes('/api/agent-definitions/me/') && c[1]?.method === 'PUT');
    expect(agentPut).toBeTruthy();
    expect(agentPut[1].body.pluginIds).toEqual(['remotion']);
    w.unmount();
  });
});
