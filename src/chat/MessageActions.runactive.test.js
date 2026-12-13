// @vitest-environment happy-dom
// Retry / Edit must be hidden while an agent run is working.
//
// Regression guard: MessageActions previously gated those two buttons on `streaming`,
// which is per-ROW: MessageRow derives it as
// `liveStreaming && currentPlaceholder === msg`, so a finished USER row was
// always streaming=false and kept both buttons while a run was in flight.
// Pressing them forked a branch mid-run.
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({
    isStreaming: false,
    retryFrom: vi.fn(),
    sendMessage: vi.fn(),
    goToVersion: vi.fn(),
  }),
}));
vi.mock('../utils/globalToast.js', () => ({ emitGlobalToast: vi.fn() }));
vi.mock('../utils/richCopy.js', () => ({ copyMessageAsRich: vi.fn() }));

import MessageActions from './MessageActions.vue';

const MSG = { id: 'm1', role: 'user', content: 'hello' };

function mountActions(props = {}) {
  setActivePinia(createPinia());
  return mount(MessageActions, {
    props: { msg: MSG, text: 'hello', variant: 'user', ...props },
    global: {
      stubs: {
        // Mirrors WsIconButton's real contract: `disabled` is a declared prop
        // that natively disables the button and blocks the click emit.
        WsIconButton: {
          props: ['icon', 'label', 'disabled'],
          emits: ['click'],
          template: '<button class="act" :data-icon="icon" :aria-label="label" :disabled="disabled" @click="$emit(\'click\')"><slot /></button>',
        },
        WsStatusIcon: true,
      },
    },
  });
}

const icons = (w) => w.findAll('.act').map(b => b.attributes('data-icon'));

beforeEach(() => { setActivePinia(createPinia()); });

const btn = (w, icon) => w.findAll('.act').find(b => b.attributes('data-icon') === icon);

describe('row actions while a run is active', () => {
  it('keeps retry and edit VISIBLE but disabled on a finished user row', () => {
    // streaming=false is correct for a finished row — runActive is the gate.
    // Disabled, not hidden: the layout stays stable and the affordance is still
    // discoverable.
    const w = mountActions({ streaming: false, runActive: true });
    expect(btn(w, 'replay')).toBeTruthy();
    expect(btn(w, 'pencil')).toBeTruthy();
    expect(btn(w, 'replay').attributes('disabled')).toBeDefined();
    expect(btn(w, 'pencil').attributes('disabled')).toBeDefined();
    w.unmount();
  });

  it('does not emit edit when the pencil is disabled', async () => {
    const w = mountActions({ streaming: false, runActive: true });
    await btn(w, 'pencil').trigger('click');
    expect(w.emitted('edit')).toBeFalsy();
    w.unmount();
  });

  it('enables them again once the run is idle', () => {
    const w = mountActions({ streaming: false, runActive: false });
    expect(btn(w, 'replay').attributes('disabled')).toBeUndefined();
    expect(btn(w, 'pencil').attributes('disabled')).toBeUndefined();
    w.unmount();
  });

  it('disables retry on an assistant row during a run too', () => {
    const w = mountActions({ variant: 'assistant', streaming: false, runActive: true });
    expect(btn(w, 'replay').attributes('disabled')).toBeDefined();
    w.unmount();
  });

  it('treats the live row as busy on its own', () => {
    const w = mountActions({ streaming: true, runActive: false });
    expect(btn(w, 'replay').attributes('disabled')).toBeDefined();
    expect(btn(w, 'pencil').attributes('disabled')).toBeDefined();
    w.unmount();
  });

  it('leaves read-only actions enabled during a run', () => {
    const w = mountActions({ streaming: false, runActive: true });
    expect(btn(w, 'copy').attributes('disabled')).toBeUndefined();
    w.unmount();
  });
});
