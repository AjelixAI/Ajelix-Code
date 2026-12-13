// Per-chat composer draft lifecycle, including the send/chat-id transition.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { ToastSymbol as PrimeVueToastSymbol } from '../ui/toast.js';
import { ConfirmSymbol as PrimeVueConfirmSymbol } from '../ui/confirm.js';
import { createPinia, setActivePinia } from 'pinia';
import { nextTick } from 'vue';
import ChatComposer from '../components/ChatComposer.vue';
import { useChatStore } from '../stores/chat.js';

const storage = new Map();
const draftOf = (key) => {
  const raw = storage.get('aj.drafts.' + key);
  return raw ? JSON.parse(raw) : null;
};

function mountComposer() {
  return mount(ChatComposer, {
    global: {
      provide: {
        [PrimeVueToastSymbol]: { add() {} },
        [PrimeVueConfirmSymbol]: { require() {} },
      },
    },
  });
}

beforeEach(() => {
  storage.clear();
  setActivePinia(createPinia());
  document.body.innerHTML = '';
  vi.stubGlobal('localStorage', {
    getItem: (key) => storage.get(key) ?? null,
    setItem: (key, value) => storage.set(key, String(value)),
    removeItem: (key) => storage.delete(key),
    clear: () => storage.clear(),
  });
  vi.stubGlobal('crypto', {
    getRandomValues: () => new Uint8Array(16),
    randomUUID: () => 'u-' + Math.random().toString(36).slice(2, 8),
  });
});

afterEach(() => vi.unstubAllGlobals());

async function typeInto(wrapper, value) {
  const box = wrapper.find('textarea');
  box.element.value = value;
  await box.trigger('input');
  await nextTick();
}

describe('composer draft lifecycle', () => {
  it('restores an unsent draft after a reload', async () => {
    useChatStore().chatId = null;
    const first = mountComposer();
    await typeInto(first, 'half-written thought');
    first.unmount();

    setActivePinia(createPinia());
    useChatStore().chatId = null;
    const second = mountComposer();
    await nextTick();

    expect(second.find('textarea').element.value).toBe('half-written thought');
  });

  it('hydrates independent shards when the active chat changes', async () => {
    const chat = useChatStore();
    chat.chatId = 'chat-a';
    const wrapper = mountComposer();
    await typeInto(wrapper, 'draft for A');

    chat.chatId = 'chat-b';
    await nextTick();
    expect(wrapper.find('textarea').element.value).toBe('');
    await typeInto(wrapper, 'draft for B');

    chat.chatId = 'chat-a';
    await nextTick();
    expect(wrapper.find('textarea').element.value).toBe('draft for A');
    expect(draftOf('chat-b')?.text).toBe('draft for B');
  });

  it('clears the old shard synchronously before send changes the chat id', async () => {
    const chat = useChatStore();
    vi.spyOn(chat, 'sendMessage').mockImplementation(async () => {
      chat.chatId = 'server-chat-1';
    });
    const wrapper = mountComposer();
    await typeInto(wrapper, 'build me a website');

    await wrapper.find('textarea').trigger('keydown', { key: 'Enter' });
    await nextTick();

    expect(draftOf('new')?.text ?? '').toBe('');
    expect(draftOf('server-chat-1')?.text ?? '').toBe('');
    expect(wrapper.find('textarea').element.value).toBe('');
  });

  it('does not restore sent text on a fresh composer', async () => {
    const chat = useChatStore();
    vi.spyOn(chat, 'sendMessage').mockResolvedValue(undefined);
    const first = mountComposer();
    await typeInto(first, 'hello world');
    await first.find('textarea').trigger('keydown', { key: 'Enter' });
    await nextTick();
    first.unmount();

    setActivePinia(createPinia());
    useChatStore().chatId = null;
    const second = mountComposer();
    await nextTick();
    expect(second.find('textarea').element.value).toBe('');
  });
});
