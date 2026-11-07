// @vitest-environment jsdom
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import ToastService from 'primevue/toastservice';
import MessageActions from './MessageActions.vue';
import { useChatStore } from '../stores/chat.js';

describe('message retry with stored attachments', () => {
  beforeEach(() => setActivePinia(createPinia()));

  it('resends an attachment-only user message with its stored files', async () => {
    const chat = useChatStore();
    chat.sendMessage = vi.fn();
    const original = {
      id: 'u1', role: 'user', content: '',
      files: [{ filename: 'invoice.pdf', storagePath: 'chat-attachments/invoice.pdf' }],
    };
    chat.messages = [original];
    const wrapper = mount(MessageActions, {
      props: { msg: original, variant: 'user' },
      global: { plugins: [ToastService], stubs: { Teleport: true } },
    });

    await wrapper.find('button[aria-label="Retry this message in a new version"]').trigger('click');

    expect(chat.sendMessage).toHaveBeenCalledWith('', {
      editOf: original,
      staged: [expect.objectContaining({
        filename: 'invoice.pdf',
        storagePath: 'chat-attachments/invoice.pdf',
        busy: false,
      })],
    });
  });

  it('resends an image-only message with its original base64 image data', async () => {
    const chat = useChatStore();
    chat.sendMessage = vi.fn();
    const original = {
      id: 'u2', role: 'user',
      content: [{ type: 'image_url', image_url: { url: 'data:image/png;base64,AAAA' } }],
    };
    chat.messages = [original];
    const wrapper = mount(MessageActions, {
      props: { msg: original, variant: 'user' },
      global: { plugins: [ToastService], stubs: { Teleport: true } },
    });

    await wrapper.find('button[aria-label="Retry this message in a new version"]').trigger('click');

    expect(chat.sendMessage).toHaveBeenCalledWith('', {
      editOf: original,
      staged: [expect.objectContaining({
        filename: 'image-1.png',
        contentType: 'image/png',
        data: 'AAAA',
        storagePath: null,
        busy: false,
      })],
    });
  });

  it('resends different attachment types from the same message', async () => {
    const chat = useChatStore();
    chat.sendMessage = vi.fn();
    const original = {
      id: 'u3', role: 'user',
      content: [
        { type: 'text', text: 'compare these' },
        { type: 'image_url', image_url: { url: 'data:image/png;base64,BBBB' } },
      ],
      files: [
        { filename: 'invoice.pdf', storagePath: 'chat-attachments/invoice.pdf' },
        { filename: 'lines.csv', storagePath: 'chat-attachments/lines.csv' },
      ],
    };
    chat.messages = [original];
    const wrapper = mount(MessageActions, {
      props: { msg: original, variant: 'user' },
      global: { plugins: [ToastService], stubs: { Teleport: true } },
    });

    await wrapper.find('button[aria-label="Retry this message in a new version"]').trigger('click');

    expect(chat.sendMessage).toHaveBeenCalledWith('compare these', {
      editOf: original,
      staged: [
        expect.objectContaining({ contentType: 'image/png', data: 'BBBB' }),
        expect.objectContaining({ filename: 'invoice.pdf', storagePath: 'chat-attachments/invoice.pdf' }),
        expect.objectContaining({ filename: 'lines.csv', storagePath: 'chat-attachments/lines.csv' }),
      ],
    });
  });

  it('steers save-as-playbook directives during an active run', async () => {
    const chat = useChatStore();
    chat.isStreaming = true;
    chat.steer = vi.fn();
    chat.sendMessage = vi.fn();
    const original = { id: 'a-steer', role: 'assistant', content: 'completed workflow' };
    chat.messages = [original];
    const wrapper = mount(MessageActions, {
      props: { msg: original, variant: 'assistant' },
      global: { plugins: [ToastService], stubs: { Teleport: true } },
    });

    await wrapper.find('button[aria-label="Save the full workflow as a reusable playbook"]').trigger('click');

    expect(chat.steer).toHaveBeenCalledWith(expect.stringContaining('[PLAYBOOK_CREATE]'));
    expect(chat.sendMessage).not.toHaveBeenCalled();
  });
});
