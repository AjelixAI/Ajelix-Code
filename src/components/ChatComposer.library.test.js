// Library chain contract — fixture-driven suite covering the slash-reactive
// behavior + the button path:
//   1. real composer button click → .prompt-pop exists in the document
//   2. typing "/" (v-model update, REAL character lands) → opens
//   3. typing past the slash ("hi") → closes automatically
//   4. mid-word slash ("https://") → does NOT open (word-adjacent guard)
// The Popover teleports to <body>, so visibility is asserted on the DOCUMENT.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import ToastService from 'primevue/toastservice';
import ConfirmationService from 'primevue/confirmationservice';
import { createPinia, setActivePinia } from 'pinia';
import { nextTick } from 'vue';
import ChatComposer from '../components/ChatComposer.vue';
import { useChatStore } from '../stores/chat.js';

// Network inert; the REAL panel component passes through.
vi.mock('../composables/usePromptLibrary.js', async (orig) => {
  const mod = await orig();
  return { ...mod, usePromptLibrary: () => ({
    mine: { value: [] }, shared: { value: [] },
    loading: { value: false }, error: { value: null },
    ensureLoaded: vi.fn(), refresh: vi.fn(),
    add: vi.fn(async () => true), update: vi.fn(async () => true), remove: vi.fn(async () => true), setShared: vi.fn(async () => true),
    noteRecent: vi.fn(), savedCount: { value: 0 },
  }) };
});

describe('slash-reactive prompt library (full chain)', () => {
  let pinia;
  beforeEach(() => { pinia = createPinia(); setActivePinia(pinia); localStorage.clear(); document.body.innerHTML = ''; });

  function mountComposer() {
    return mount(ChatComposer, { props: { disabled: false }, global: { plugins: [pinia, ToastService, ConfirmationService] } });
  }
  // type a character the way a real input does: value change + input event
  async function type(wrapper, value) {
    const box = wrapper.find('textarea');
    box.element.value = value;
    await box.trigger('input');
    await nextTick(); await nextTick();
  }
  const popOpen = () => Boolean(document.querySelector('.prompt-pop'));

  it('BUTTON: clicking the library button renders the popover in the document', async () => {
    useChatStore().chatId = null;
    const wrapper = mountComposer();
    const btn = wrapper.find('button[aria-label="Open prompt library"]');
    expect(btn.exists()).toBe(true);
    await btn.trigger('click');
    await nextTick(); await nextTick();
    expect(popOpen()).toBe(true);
  });

  it('SLASH: typing "/" opens while the slash stays typed in the composer', async () => {
    useChatStore().chatId = null;
    const wrapper = mountComposer();
    await type(wrapper, '/');
    expect(popOpen()).toBe(true);
    expect(wrapper.find('textarea').element.value).toBe('/');   // char NOT swallowed
  });

  it('CONTINUE: typing the next word closes the panel automatically', async () => {
    useChatStore().chatId = 'c1';
    const wrapper = mountComposer();
    await type(wrapper, '/');
    expect(popOpen()).toBe(true);
    await type(wrapper, '/h');
    expect(popOpen()).toBe(false);
  });

  it('GUARD: mid-word slash (URLs, and/or) never opens the panel', async () => {
    useChatStore().chatId = 'c1';
    const wrapper = mountComposer();
    await type(wrapper, 'https://');
    expect(popOpen()).toBe(false);
    await type(wrapper, 'road and/or');
    expect(popOpen()).toBe(false);
  });

  it('PIPE: a prompt pick replaces the whole text and closes', async () => {
    useChatStore().chatId = 'c1';
    const wrapper = mountComposer();
    await type(wrapper, '/');
    expect(popOpen()).toBe(true);
    // the panel emits pick → composer inserts entry.body
    wrapper.vm.onPromptPick({ title: 'T', body: 'Prompt body' });
    await nextTick(); await nextTick();
    expect(wrapper.find('textarea').element.value).toBe('Prompt body');
    expect(popOpen()).toBe(false);
  });
});
