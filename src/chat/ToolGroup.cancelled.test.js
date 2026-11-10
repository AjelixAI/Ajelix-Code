// @vitest-environment happy-dom
// A cancelled run must stop animating.
//
// Reported 2026-11-09: after stopping mid-task the group header kept spinning
// with "Asking you · step 5 of 5". ToolGroup derives its header state from the
// tools' statuses, so a tool left in 'executing' kept runningIndex >= 0 and the
// spinner never settled. finalizePlaceholder now marks those 'cancelled'.
import { describe, it, expect, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({ chatId: 'c1', isStreaming: false }),
}));

import ToolGroup from './ToolGroup.vue';

const MSG = (tools, extra = {}) => ({ id: 'm1', role: 'assistant', content: 'x', tools, ...extra });

function mountGroup(tools, streaming = false, extra = {}) {
  setActivePinia(createPinia());
  return mount(ToolGroup, {
    props: { msg: MSG(tools, extra), streaming },
    global: {
      stubs: {
        WsStatusIcon: {
          props: ['state'],
          template: '<span class="st" :data-state="state" />',
        },
        WsCollapse: { template: '<div><slot /></div>' },
        WsIcon: true, WsChip: true, ToolBodyView: true,
      },
      directives: { tooltip: {} },
    },
  });
}

const headerState = (w) => w.find('.tcg-head .st').attributes('data-state');

describe('ToolGroup after a stop', () => {
  it('does not spin once the unfinished tool is cancelled', () => {
    const w = mountGroup([
      { id: 'a', name: 'bash', status: 'completed' },
      { id: 'b', name: 'ask_user', status: 'cancelled' },
    ]);
    expect(headerState(w)).not.toBe('running');
    expect(w.text()).toContain('Stopped');
    w.unmount();
  });

  it('still spins while a tool is genuinely executing', () => {
    const w = mountGroup([{ id: 'a', name: 'bash', status: 'executing' }], true);
    expect(headerState(w)).toBe('running');
    w.unmount();
  });

  it('never shows a success check for a cancelled tool row', () => {
    const w = mountGroup([{ id: 'a', name: 'bash', status: 'cancelled' }]);
    const rows = w.findAll('.tcg-row .st').map(e => e.attributes('data-state'));
    expect(rows).not.toContain('done');
    expect(w.text()).toContain('stopped');
    w.unmount();
  });
});
