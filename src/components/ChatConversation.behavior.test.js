// Conversation structure and scroll behavior around newly appended user rows.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { nextTick } from 'vue';
import ChatConversation from '../components/ChatConversation.vue';
import { useChatStore } from '../stores/chat.js';

const MessageRowStub = {
  props: ['msg'],
  template: '<div class="msg-row" :class="`row-${msg.role}`">{{ msg.content }}</div>',
};

let wrapper;
beforeEach(() => {
  setActivePinia(createPinia());
  localStorage.clear();
  document.body.innerHTML = '';
});
afterEach(() => wrapper?.unmount());

function mountConversation() {
  wrapper = mount(ChatConversation, {
    global: {
      stubs: {
        ChatMessageRow: MessageRowStub,
        ChatComposer: true,
        QuestionCard: true,
        ProgressBar: true,
        Teleport: true,
      },
    },
  });
  return wrapper;
}

describe('conversation rows', () => {
  it('renders role-aware rows as direct children of conversation-rows', async () => {
    const chat = useChatStore();
    chat.messages = [
      { id: 'u1', role: 'user', content: 'question' },
      { id: 'a1', role: 'assistant', content: 'answer' },
    ];
    const convo = mountConversation();
    await nextTick();

    const rows = convo.find('.conversation-rows');
    expect(rows.exists()).toBe(true);
    expect(rows.find('.conversation-swap').exists()).toBe(false);
    expect([...rows.element.children].map(row => row.className)).toEqual([
      'msg-row row-user',
      'msg-row row-assistant',
    ]);
  });

  it('re-arms stick and userScrolledUp when a new user row arrives', async () => {
    const chat = useChatStore();
    chat.messages = [{ id: 'a1', role: 'assistant', content: 'older answer' }];
    const convo = mountConversation();
    await nextTick();
    const scroller = convo.find('.overflow-y-auto');
    Object.defineProperties(scroller.element, {
      scrollHeight: { configurable: true, value: 1000 },
      clientHeight: { configurable: true, value: 200 },
      scrollTop: { configurable: true, writable: true, value: 100 },
    });

    await scroller.trigger('wheel', { deltaY: -100 });
    const jump = convo.find('button[aria-label="Jump to latest"]');
    expect(jump.element.style.display).not.toBe('none');

    chat.messages.push({ id: 'u2', role: 'user', content: 'new request', steered: true });
    await nextTick();
    await nextTick();

    expect(jump.element.style.display).toBe('none');
  });
});
