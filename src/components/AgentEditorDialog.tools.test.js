// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

const apiMock = vi.hoisted(() => vi.fn());
vi.mock('../utils/api.js', () => ({
  api: apiMock,
  ApiError: class E extends Error {},
  ApiUnauthorized: class E extends Error {},
  friendlyError: (_e, fallback) => fallback,
}));
vi.mock('primevue/usetoast', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('primevue/useconfirm', () => ({ useConfirm: () => ({ require: vi.fn() }) }));
vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({
    modelCatalog: [{ id: 'ajelix-amber', displayName: 'Amber' }],
    loadModelCatalog: vi.fn(),
  }),
}));

import AgentEditorDialog from './AgentEditorDialog.vue';

const TOOLS = {
  tools: [
    { token: 'bash', name: 'bash', category: 'built-in', description: 'Run commands' },
    { token: 'read_file', name: 'read_file', category: 'built-in', description: 'Read files' },
    { token: 'recall', name: 'recall', category: 'capability', description: 'Recall context' },
    { token: 'mcp:server-1', name: 'mcp:server-1', displayName: 'Docs', category: 'mcp', description: 'Docs server' },
  ],
};

function mountEditor(agent) {
  setActivePinia(createPinia());
  return mount(AgentEditorDialog, {
    props: { open: false, agent, existingKeys: [] },
    global: {
      stubs: {
        WsDialog: { template: '<div><slot /><slot name="footer" /></div>' },
        WsPanelEmpty: { props: ['label'], template: '<div class="empty">{{ label }}</div>' },
        WsIcon: true, WsChip: true, WsIconButton: true, WsButton: true,
        Switch: {
          props: ['modelValue'],
          emits: ['update:modelValue'],
          template: '<button class="sw" @click="$emit(\'update:modelValue\', !modelValue)" />',
        },
      },
      directives: { tooltip: {} },
    },
  });
}

beforeEach(() => {
  apiMock.mockReset();
  apiMock.mockImplementation(async (url) => {
    const path = String(url);
    if (path === '/api/agent-definitions/tools') return TOOLS;
    if (path.includes('/guardrails')) return { guardrails: [] };
    if (path.includes('/skills/directory')) return { items: [] };
    if (path.includes('/installed')) return [];
    if (path.startsWith('/api/agent-definitions/me/')) return { key: 'reviewer', name: 'Reviewer' };
    return {};
  });
});

describe('agent editor tools and capabilities', () => {
  it('renders built-in tools, capabilities, and MCP servers in the picker', async () => {
    const wrapper = mountEditor(null);
    await wrapper.setProps({ open: true });
    await new Promise(resolve => setTimeout(resolve, 50));
    const vm = wrapper.vm.$.setupState;

    vm.activeTab = 'tools';
    await wrapper.vm.$nextTick();
    expect(wrapper.text()).toContain('bash');
    expect(wrapper.text()).toContain('read_file');

    vm.activeTab = 'capability';
    await wrapper.vm.$nextTick();
    expect(wrapper.text()).toContain('recall');

    vm.activeTab = 'mcp';
    await wrapper.vm.$nextTick();
    expect(wrapper.text()).toContain('Docs');
    wrapper.unmount();
  });

  it('saves selected tools and capabilities through the editor PUT', async () => {
    const wrapper = mountEditor(null);
    await wrapper.setProps({ open: true });
    await new Promise(resolve => setTimeout(resolve, 50));
    const vm = wrapper.vm.$.setupState;
    vm.form.displayName = 'Capability agent';
    vm.toolSel = { bash: true, recall: true, 'mcp:server-1': true };

    await vm.save();
    await new Promise(resolve => setTimeout(resolve, 50));

    const put = apiMock.mock.calls.find(call => call[1]?.method === 'PUT');
    expect(put).toBeTruthy();
    expect(put[1].body).toMatchObject({
      displayName: 'Capability agent',
      tools: ['bash', 'recall', 'mcp:server-1'],
    });
    wrapper.unmount();
  });

  it('seeds an existing agent tool selection when reopened', async () => {
    const wrapper = mountEditor({
      key: 'reviewer',
      displayName: 'Reviewer',
      description: 'Reviews code',
      tools: ['read_file', 'recall'],
    });
    await wrapper.setProps({ open: true });
    await new Promise(resolve => setTimeout(resolve, 50));
    const vm = wrapper.vm.$.setupState;
    expect(vm.form.displayName).toBe('Reviewer');
    expect(vm.toolSel).toEqual({ read_file: true, recall: true });
    wrapper.unmount();
  });
});
