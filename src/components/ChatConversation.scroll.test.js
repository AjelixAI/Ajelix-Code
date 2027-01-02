// Streaming auto-scroll must yield on the FIRST upward wheel tick. A scroll
// event near the bottom is not downward user intent and must not re-arm the pin.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { nextTick } from 'vue';
import { createPinia, setActivePinia } from 'pinia';
import { ToastService } from '../ui/toast.js';
import { ConfirmationService } from '../ui/confirm.js';
import ChatConversation from '../components/ChatConversation.vue';
import { useChatStore } from '../stores/chat.js';

// happy-dom's ResizeObserver never fires (verified: callback count stays 0),
// so every test that needs a pin drives the observer callback explicitly.
// This is the production signal — content growth — not a timing guess.
let observed = [];
class FakeResizeObserver {
  constructor(cb) { this.cb = cb; }
  observe(el) { observed.push({ el, cb: this.cb }); }
  disconnect() { observed = observed.filter(o => o.cb !== this.cb); }
}
async function grow() {
  for (const o of observed) o.cb([], o);
  await new Promise(r => requestAnimationFrame(r));
}

beforeEach(() => {
  setActivePinia(createPinia());
  document.body.innerHTML = '';
  observed = [];
  globalThis.ResizeObserver = FakeResizeObserver;
});

function mountStreaming() {
  const chat = useChatStore();
  chat.chatId = 'c1';
  chat.messages = [{ id: 'u1', role: 'user', content: 'work', parentMessageId: null }];
  chat.currentPlaceholder = {
    id: 'a1', role: 'assistant', content: 'streaming', reasoning: '',
    tools: [], isStreaming: true,
  };
  chat.isStreaming = true;
  const wrapper = mount(ChatConversation, {
    global: {
      plugins: [ToastService, ConfirmationService],
      stubs: { Teleport: true, ChatMessageRow: true },
    },
  });
  const scroller = wrapper.find('.absolute.inset-0.overflow-y-auto');
  Object.defineProperties(scroller.element, {
    scrollHeight: { value: 2000, configurable: true },
    clientHeight: { value: 400, configurable: true },
  });
  return { wrapper, scroller };
}

describe('streaming scroll release', () => {
  it('does not re-arm the pin on a near-bottom scroll event after wheel-up', async () => {
    const { wrapper, scroller } = mountStreaming();

    scroller.element.scrollTop = 1590; // 10px from bottom
    await scroller.trigger('wheel', { deltaY: -120 });
    expect(wrapper.vm.$.setupState.stick).toBe(false);
    scroller.element.scrollTop = 1595; // still 5px from bottom
    await scroller.trigger('scroll');
    expect(wrapper.vm.$.setupState.stick).toBe(false);
    await grow(); // subsequent growth must NOT yank back to bottom
    await new Promise(r => setTimeout(r, 50));

    expect(scroller.element.scrollTop).toBe(1595);
    wrapper.unmount();
  });

  it('explicit wheel-down near the bottom re-engages following', async () => {
    const { wrapper, scroller } = mountStreaming();

    scroller.element.scrollTop = 1500;
    await scroller.trigger('wheel', { deltaY: -120 });
    expect(wrapper.vm.$.setupState.stick).toBe(false);
    scroller.element.scrollTop = 1590;
    await scroller.trigger('wheel', { deltaY: 120 });
    expect(wrapper.vm.$.setupState.stick).toBe(true);

    await grow();   // next content growth pins to the bottom
    expect(scroller.element.scrollTop).toBe(1600);
    wrapper.unmount();
  });

  it('scrolls the conversation for vertical wheel gestures over a table', async () => {
    const { wrapper, scroller } = mountStreaming();
    await nextTick();
    useChatStore().isStreaming = false;
    const table = document.createElement('div');
    table.setAttribute('data-stream-markdown', 'table-inner-wrapper');
    scroller.element.append(table);

    scroller.element.scrollTop = 500;
    await scroller.find('[data-stream-markdown="table-inner-wrapper"]').trigger('wheel', { deltaY: 320 });

    expect(scroller.element.scrollTop).toBe(820);
    wrapper.unmount();
  });

  it('scrolls the conversation for vertical touch gestures over a table', async () => {
    const { wrapper, scroller } = mountStreaming();
    await nextTick();
    useChatStore().isStreaming = false;
    const table = document.createElement('div');
    table.setAttribute('data-stream-markdown', 'table-inner-wrapper');
    scroller.element.append(table);

    scroller.element.scrollTop = 500;
    await scroller.trigger('touchstart', { touches: [{ clientX: 20, clientY: 500 }] });
    await scroller.find('[data-stream-markdown="table-inner-wrapper"]').trigger('touchmove', { touches: [{ clientX: 20, clientY: 300 }] });

    expect(scroller.element.scrollTop).toBe(700);
    wrapper.unmount();
  });

  it('follows growth of ANY duration — no settle window to outlive', async () => {
    // The reported failure: opening a 249-row chat landed on a turn from an
    // hour earlier, ~521 KB above the real end. The old pin used a 16ms timer
    // plus a ~320ms settle window; Shiki/KaTeX/image decode kept expanding the
    // document long after that window closed, so the pin expired mid-document.
    // Growth is now an EVENT, so duration cannot matter.
    const chat = useChatStore();
    chat.chatId = 'c1';
    chat.messages = [{ id: 'u1', role: 'user', content: 'work', parentMessageId: null }];
    const wrapper = mount(ChatConversation, {
      global: {
        plugins: [ToastService, ConfirmationService],
        stubs: { Teleport: true, ChatMessageRow: true },
      },
    });
    const scroller = wrapper.find('.absolute.inset-0.overflow-y-auto');
    let height = 2000;
    Object.defineProperties(scroller.element, {
      scrollHeight: { get: () => height, configurable: true },
      clientHeight: { value: 400, configurable: true },
    });

    chat.loadingHistory = true;
    await nextTick();
    chat.loadingHistory = false;
    await nextTick();

    // Hydration arrives seconds later. Any single growth pins; nothing expires.
    height = 9000;
    await grow();
    expect(scroller.element.scrollTop).toBe(8600);

    height = 15000;
    await grow();
    expect(scroller.element.scrollTop).toBe(14600);

    // Once the user scrolls away, growth must NOT yank them back.
    scroller.element.scrollTop = 500;
    await scroller.trigger('wheel', { deltaY: -120 });
    height = 20000;
    await grow();
    expect(scroller.element.scrollTop).toBe(500);

    wrapper.unmount();
  });

  it('leaves horizontal table gestures with the table', async () => {
    const { wrapper, scroller } = mountStreaming();
    await nextTick();
    useChatStore().isStreaming = false;
    const table = document.createElement('div');
    table.setAttribute('data-stream-markdown', 'table-inner-wrapper');
    scroller.element.append(table);

    scroller.element.scrollTop = 500;
    await scroller.find('[data-stream-markdown="table-inner-wrapper"]').trigger('wheel', { deltaX: 120, deltaY: 10 });

    expect(scroller.element.scrollTop).toBe(500);
    wrapper.unmount();
  });
});
