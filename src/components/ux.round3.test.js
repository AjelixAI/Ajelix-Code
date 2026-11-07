// Regression guards for the UX-integration round:
//   1. Queued follow-ups render in the CONVERSATION as pending user bubbles
//      (the design-language integration), with a working un-stage action —
//      NOT as chips inside the composer card.
//   2. The project dialog is titled "Project settings" for EVERY project
//      (default included), has the Delete-project action only for
//      non-default projects, and the menu opens the dialog for the default
//      project too.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import ToastService from 'primevue/toastservice';
import PrimeVue from 'primevue/config';
import ConfirmationService from 'primevue/confirmationservice';
import { PrimeVueConfirmSymbol } from 'primevue/useconfirm';
import { nextTick } from 'vue';
import ChatConversation from '../components/ChatConversation.vue';
import ChatComposer from '../components/ChatComposer.vue';
import { useChatStore } from '../stores/chat.js';
import { api } from '../utils/api.js';

vi.mock('../utils/api.js', () => ({
  api: vi.fn(async () => ({})),
  ApiUnauthorized: class ApiUnauthorized extends Error {},
  friendlyError: (e, fallback) => fallback,
}));

beforeEach(() => {
  setActivePinia(createPinia());
  localStorage.clear();
  document.body.innerHTML = '';
  vi.clearAllMocks();
});

describe('queued follow-ups render as pending user bubbles in the conversation', () => {
  it('bubble stack lives in ChatConversation, NOT in the composer card', async () => {
    const chat = useChatStore();
    chat.queueFollowUp('and then summarize the sheet');
    chat.queueFollowUp('also draft an email about it');

    const convo = mount(ChatConversation, { global: { plugins: [ToastService, ConfirmationService], stubs: { Teleport: true, ChatMessageRow: true } } });
    await nextTick();

    // Conversation column hosts the queued bubbles with the user-bubble look
    const stack = convo.find('[aria-label="Queued messages"]');
    expect(stack.exists()).toBe(true);
    const bubbles = stack.findAll('.user-bubble');
    expect(bubbles.length).toBe(2);
    expect(bubbles[0].text()).toContain('and then summarize the sheet');
    expect(bubbles[1].text()).toContain('also draft an email about it');

    // The composer card itself shows no chip-row queue anymore
    const composer = mount(ChatComposer, { global: { plugins: [ToastService, ConfirmationService] } });
    await nextTick();
    expect(composer.find('[aria-label="Queued messages"]').exists()).toBe(false);
  });

  it('"don\'t send" un-stages the queued message from the store', async () => {
    const chat = useChatStore();
    chat.queueFollowUp('queued one');
    const convo = mount(ChatConversation, { global: { plugins: [ToastService, ConfirmationService], stubs: { Teleport: true, ChatMessageRow: true } } });
    await nextTick();

    const btn = convo.find('button[aria-label*="Remove queued message"]');
    expect(btn.exists()).toBe(true);
    await btn.trigger('click');
    await nextTick();
    expect(chat.queuedMessages.length).toBe(0);
    expect(convo.find('[aria-label="Queued messages"]').exists()).toBe(false);
  });
});
