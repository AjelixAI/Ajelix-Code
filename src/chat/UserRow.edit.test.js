// @vitest-environment happy-dom
import { describe, it, expect, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

/**
 * The pencil must actually open the editor.
 *
 * MessageActions emits `edit`; UserRow owns the textarea and the save path. The
 * binding between them was missing, so the button fired into the void and
 * editing was dead (reported 2026-11-09). This pins the wiring, not the styling.
 */

const sendMessage = vi.fn();
vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({
    chatId: 'c1',
    isStreaming: false,
    todos: [],
    sendMessage,
    goToVersion: vi.fn(),
    versionsOf: () => [],
    currentVersionIndex: () => 0,
    selectVersion: vi.fn(),
  }),
}));

import UserRow from './UserRow.vue';

const MSG = { id: 'm1', role: 'user', content: 'original prompt', createdAt: 1 };

function mountRow() {
  setActivePinia(createPinia());
  return mount(UserRow, {
    props: { msg: MSG, streaming: false, contentText: 'original prompt' },
    global: {
      stubs: {
        MessageActions: {
          template: '<button class="stub-edit" @click="$emit(\'edit\')">edit</button>',
          emits: ['edit'],
        },
        FileAttachmentChip: true,
        WsIcon: true,
        WsIconButton: true,
        WsMenu: true,
      },
    },
  });
}

describe('user message editing', () => {
  it('opens the editor when MessageActions emits edit', async () => {
    const w = mountRow();
    expect(w.find('textarea.user-edit').exists()).toBe(false);

    await w.find('.stub-edit').trigger('click');

    const ta = w.find('textarea.user-edit');
    expect(ta.exists()).toBe(true);
    expect(ta.element.value).toBe('original prompt');
  });

  it('saves an edit as a FORK of this message (not a plain send)', async () => {
    const w = mountRow();
    await w.find('.stub-edit').trigger('click');
    await w.find('textarea.user-edit').setValue('edited prompt');
    await w.find('.user-save').trigger('click');

    expect(sendMessage).toHaveBeenCalledWith('edited prompt', { editOf: MSG });
    expect(w.find('textarea.user-edit').exists()).toBe(false);
  });

  it('cancel closes without sending', async () => {
    sendMessage.mockClear();
    const w = mountRow();
    await w.find('.stub-edit').trigger('click');
    await w.find('.user-cancel').trigger('click');

    expect(sendMessage).not.toHaveBeenCalled();
    expect(w.find('textarea.user-edit').exists()).toBe(false);
  });

  it('an unchanged edit sends nothing', async () => {
    sendMessage.mockClear();
    const w = mountRow();
    await w.find('.stub-edit').trigger('click');
    await w.find('.user-save').trigger('click');

    expect(sendMessage).not.toHaveBeenCalled();
  });
});

/**
 * Edit-with-AI must render as a CHIP, not the raw prompt paragraph.
 *
 * Reported 2026-11-09: the user saw the whole "Work on the file … Read it
 * before making changes …" text as their own message. The chat now sends a
 * tagged one-liner (utils/editRequestTag.js) and this row must recognise it —
 * the same way it already recognises [PLAYBOOK_PLAY].
 */
describe('Edit-with-AI directive renders as a chip', () => {
  const tagged = [
    '[EDIT_REQUEST] path=notes.md|kind=file|name=notes.md',
    "Work on the file notes.md in this project's workspace. Read it before making changes. add content",
  ].join('\n');

  function mountTagged() {
    setActivePinia(createPinia());
    return mount(UserRow, {
      props: { msg: { ...MSG, id: 'm2', content: tagged }, streaming: false, contentText: tagged },
      global: {
        stubs: {
          MessageActions: true, FileAttachmentChip: true,
          WsIcon: true, WsIconButton: true, WsMenu: true,
        },
      },
    });
  }

  it('shows the chip and hides the prompt text', () => {
    const w = mountTagged();
    expect(w.find('.playbook-chip').exists()).toBe(true);
    // The framing prose must NOT reach the bubble.
    expect(w.text()).not.toContain('Read it before making changes');
    expect(w.text()).toContain('notes.md');
    expect(w.text()).toContain('add content');
    w.unmount();
  });

  it('still renders an ordinary message as a normal bubble', () => {
    const w = mountRow();
    expect(w.find('.playbook-chip').exists()).toBe(false);
    expect(w.text()).toContain('original prompt');
    w.unmount();
  });
});
