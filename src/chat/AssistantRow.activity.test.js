// @vitest-environment happy-dom
import { describe, it, expect, vi } from 'vitest';
import { mount } from '@vue/test-utils';

vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({ streamReasoning: 'Planning the fix carefully.', submitProxyToolResult: vi.fn() }),
}));

import AssistantRow from './AssistantRow.vue';

const stubs = {
  ThinkingBlock: { template: '<div class="stub-thinking" />' },
  ToolGroup: { template: '<div />' },
  StepStream: { template: '<div />' },
  MessageActions: { template: '<div />' },
  ProseBody: { template: '<div />' },
};

describe('AssistantRow single thinking surface', () => {
  it('omits duplicate loader and ThinkingBlock while streaming, showing Ghost Ink Lines instead', () => {
    const w = mount(AssistantRow, {
      props: {
        msg: { tools: [], isStreaming: true, reasoning: 'Planning the fix carefully.' },
        streaming: true,
        contentText: '',
      },
      global: { stubs },
    });
    expect(w.find('.pre-token').exists()).toBe(false);
    expect(w.find('.stub-thinking').exists()).toBe(false);
    expect(w.find('.ghost-presence').exists()).toBe(true);
    w.unmount();
  });

  it('hides Ghost Ink Lines while a tool is actively running or composing', () => {
    const w = mount(AssistantRow, {
      props: {
        msg: { tools: [{ id: 't1', name: 'apply_patch', status: 'pending' }], isStreaming: true },
        streaming: true,
        contentText: '',
      },
      global: { stubs },
    });
    expect(w.find('.ghost-presence').exists()).toBe(false);
    w.unmount();
  });

  it('renders the collapsed ThinkingBlock once the turn finalizes', () => {
    const w = mount(AssistantRow, {
      props: {
        msg: { tools: [], isStreaming: false, reasoning: 'Planning the fix carefully.' },
        streaming: false,
        contentText: 'Done.',
      },
      global: { stubs },
    });
    expect(w.find('.stub-thinking').exists()).toBe(true);
    w.unmount();
  });
});
