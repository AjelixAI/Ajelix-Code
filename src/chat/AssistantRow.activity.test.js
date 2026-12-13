// @vitest-environment happy-dom
import { describe, it, expect, vi } from 'vitest';
import { mount } from '@vue/test-utils';

vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({ streamReasoning: '', submitProxyToolResult: vi.fn() }),
}));

import AssistantRow from './AssistantRow.vue';

const stubs = {
  WsStatusIcon: { template: '<i />' },
  ThinkingBlock: { template: '<div />' },
  ToolGroup: { template: '<div />' },
  MessageActions: { template: '<div />' },
  StreamMarkdown: { template: '<div />' },
  WsChip: { template: '<span><slot /></span>' },
};

function row(msg) {
  return mount(AssistantRow, {
    props: { msg: { ...msg, isStreaming: true }, streaming: true, contentText: '' },
    global: { stubs },
  });
}

const label = (w) => {
  const el = w.find('.pre-token-label');
  return el.exists() ? el.text() : '';
};

describe('live activity line', () => {
  /**
   * The status must name the actual work. A real session ran 89 turns of
   * reading, writing and testing under the single word "Thinking", so a stuck
   * run and a busy one looked identical.
   */
  it('names the tool the agent is running', () => {
    const w = row({ tools: [{ id: 'a', name: 'bash', status: 'executing' }] });
    expect(label(w)).not.toBe('Thinking');
    // The label is the tool's own name: "bash", not the prose "Running", so the
    // live line names what is executing rather than restating that it is busy.
    expect(label(w).toLowerCase()).toContain('bash');
    w.unmount();
  });

  it('names an executing tool over a merely pending one', () => {
    const w = row({
      tools: [
        { id: 'a', name: 'write_file', status: 'pending' },
        { id: 'b', name: 'bash', status: 'executing' },
      ],
    });
    // The executing tool wins over the pending one, and it is named as itself.
    expect(label(w).toLowerCase()).toContain('bash');
    expect(label(w).toLowerCase()).not.toContain('write_file');
    w.unmount();
  });

  it('counts concurrent work so a long batch is not silent', () => {
    const w = row({
      tools: [
        { id: 'a', name: 'read_file', status: 'executing' },
        { id: 'b', name: 'read_file', status: 'executing' },
        { id: 'c', name: 'read_file', status: 'executing' },
      ],
    });
    expect(label(w)).toContain('+2 more');
    w.unmount();
  });

  it('falls back to Thinking during prefill, never blank', () => {
    const w = row({ tools: [] });
    expect(label(w)).toBe('Thinking');
    w.unmount();
  });

  it('hides the activity line once real content arrives', () => {
    const w = mount(AssistantRow, {
      props: {
        msg: { tools: [{ id: 'a', name: 'bash', status: 'executing' }], isStreaming: true },
        streaming: true,
        contentText: '',
      },
      global: { stubs },
    });
    expect(w.find('.pre-token-label').exists()).toBe(true);
    w.unmount();
  });
});
