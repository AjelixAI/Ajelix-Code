// Slash command palette & prompt library chain tests.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { ToastService } from '../ui/toast.js';
import { ConfirmationService } from '../ui/confirm.js';
import { createPinia, setActivePinia } from 'pinia';
import { nextTick, ref } from 'vue';
import ChatComposer from '../components/ChatComposer.vue';
import { useChatStore } from '../stores/chat.js';
import { parseSlashInput, filterSlashCommands, resolveEffortArg } from '../utils/slashCommands.js';

vi.mock('../composables/usePromptLibrary.js', async (orig) => {
  const mod = await orig();
  return {
    ...mod,
    usePromptLibrary: () => ({
      mine: { value: [{ id: 'p1', title: 'Review PR', body: 'Review this pull request carefully.' }] },
      shared: { value: [] },
      loading: { value: false },
      error: { value: null },
      ensureLoaded: vi.fn(),
      refresh: vi.fn(),
      add: vi.fn(async () => true),
      update: vi.fn(async () => true),
      remove: vi.fn(async () => true),
      setShared: vi.fn(async () => true),
      noteRecent: vi.fn(),
      savedCount: { value: 1 },
    }),
  };
});

describe('slash command parser helpers', () => {
  it('parses leading slash commands and ignores URLs or paths', () => {
    expect(parseSlashInput('/plan')).toEqual({ command: 'plan', args: '', rawToken: 'plan', hasSpace: false });
    expect(parseSlashInput('/plan refactor auth')).toEqual({
      command: 'plan',
      args: 'refactor auth',
      rawToken: 'plan',
      hasSpace: true,
    });
    expect(parseSlashInput('https://example.com')).toBeNull();
    expect(parseSlashInput('road and/or lane')).toBeNull();
    expect(parseSlashInput('/usr/local/bin')).toBeNull();
  });

  it('filters commands by query and effort availability', () => {
    const withoutEffort = filterSlashCommands('', { effortAvailable: false });
    expect(withoutEffort.some((c) => c.name === 'effort')).toBe(false);
    const withEffort = filterSlashCommands('eff', { effortAvailable: true });
    expect(withEffort.map((c) => c.name)).toEqual(['effort']);
  });

  it('resolves valid reasoning effort values', () => {
    expect(resolveEffortArg('default')).toBeNull();
    expect(resolveEffortArg('high')).toBe('high');
    expect(resolveEffortArg('invalid')).toBeUndefined();
  });
});

describe('composer slash commands & prompt library', () => {
  let pinia;
  let mockShell;

  beforeEach(() => {
    pinia = createPinia();
    setActivePinia(pinia);
    localStorage.clear();
    document.body.innerHTML = '';
    const dockPanel = ref(null);
    mockShell = {
      dockPanel,
      openDock: vi.fn((name) => { dockPanel.value = dockPanel.value === name ? null : name; }),
      closeDock: vi.fn(() => { dockPanel.value = null; }),
    };
  });

  function mountComposer() {
    return mount(ChatComposer, {
      props: { disabled: false },
      global: {
        plugins: [pinia, ToastService, ConfirmationService],
        provide: { 'ws-shell': mockShell },
      },
    });
  }

  async function type(wrapper, value) {
    const box = wrapper.find('textarea');
    box.element.value = value;
    await box.trigger('input');
    await nextTick();
    await nextTick();
  }

  const popOpen = () => Boolean(document.querySelector('.prompt-pop'));
  const slashMenu = (wrapper) => wrapper.find('.ws-slash-menu');

  it('BUTTON: clicking the library button renders the prompt popover', async () => {
    useChatStore().chatId = null;
    const wrapper = mountComposer();
    const btn = wrapper.find('button[aria-label="Open prompt library"]');
    expect(btn.exists()).toBe(true);
    await btn.trigger('click');
    await nextTick();
    await nextTick();
    expect(popOpen()).toBe(true);
  });

  it('SLASH: typing "/" opens the inline slash palette with built-in commands & saved prompts', async () => {
    const wrapper = mountComposer();
    await type(wrapper, '/');
    expect(slashMenu(wrapper).exists()).toBe(true);
    expect(slashMenu(wrapper).text()).toContain('/plan');
    expect(slashMenu(wrapper).text()).toContain('/code');
    expect(slashMenu(wrapper).text()).toContain('/rewind');
    expect(slashMenu(wrapper).text()).toContain('Review PR');
    expect(wrapper.find('textarea').element.value).toBe('/');
  });

  it('FILTER & ESC: typing "/pl" filters to /plan and Escape dismisses without clearing text', async () => {
    const wrapper = mountComposer();
    await type(wrapper, '/pl');
    const rows = wrapper.findAll('.ws-slash-row');
    expect(rows.length).toBe(1);
    expect(rows[0].text()).toContain('/plan');

    await wrapper.find('textarea').trigger('keydown', { key: 'Escape' });
    await nextTick();
    expect(slashMenu(wrapper).exists()).toBe(false);
    expect(wrapper.find('textarea').element.value).toBe('/pl');
  });

  it('EXECUTION: /plan switches to Plan mode and "/plan refactor auth" switches + sends prompt', async () => {
    const chat = useChatStore();
    const sendSpy = vi.spyOn(chat, 'sendMessage').mockResolvedValue(true);
    const wrapper = mountComposer();

    // 1. `/plan` + Enter switches mode without sending a chat message.
    await type(wrapper, '/pl');
    await wrapper.find('textarea').trigger('keydown', { key: 'Enter' });
    await nextTick();
    expect(chat.runMode).toBe('plan');
    expect(sendSpy).not.toHaveBeenCalled();

    // 2. `/code apply changes` switches back to Code mode and sends the trailing prompt.
    await type(wrapper, '/code apply changes');
    await wrapper.find('textarea').trigger('keydown', { key: 'Enter' });
    await nextTick();
    expect(chat.runMode).toBe('code');
    expect(sendSpy).toHaveBeenCalledWith('apply changes');
  });

  it('EFFORT & DOCK: /effort high sets reasoning effort and /changes opens the dock panel', async () => {
    const chat = useChatStore();
    chat.model = 'gpt-5';
    chat.modelCatalog = [{ id: 'gpt-5', effortSwitchable: true }];
    const wrapper = mountComposer();

    await type(wrapper, '/effort high');
    await wrapper.find('textarea').trigger('keydown', { key: 'Enter' });
    await nextTick();
    expect(chat.reasoningEffort).toBe('high');

    await type(wrapper, '/changes');
    await wrapper.find('textarea').trigger('keydown', { key: 'Enter' });
    await nextTick();
    expect(mockShell.openDock).toHaveBeenCalledWith('changes');
  });

  it('GUARD: mid-word slashes (URLs, and/or) never open the slash palette', async () => {
    const wrapper = mountComposer();
    await type(wrapper, 'https://');
    expect(slashMenu(wrapper).exists()).toBe(false);
    await type(wrapper, 'road and/or');
    expect(slashMenu(wrapper).exists()).toBe(false);
  });

  it('PIPE: picking a prompt replaces the whole text and closes', async () => {
    const wrapper = mountComposer();
    await type(wrapper, '/');
    wrapper.vm.onPromptPick({ title: 'T', body: 'Prompt body' });
    await nextTick();
    await nextTick();
    expect(wrapper.find('textarea').element.value).toBe('Prompt body');
    expect(slashMenu(wrapper).exists()).toBe(false);
  });
});
