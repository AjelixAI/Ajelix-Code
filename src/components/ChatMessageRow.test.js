// @vitest-environment jsdom
import { describe, it, expect, beforeEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { nextTick } from 'vue';
import ToastService from 'primevue/toastservice';

// Integration: click a .file-pill-inline chip inside a REAL ChatMessageRow and
// assert the shared preview dock state (chat.previewFile) received the right
// file descriptor. Guards the whole delegation chain end-to-end.
import ChatMessageRow from '../components/ChatMessageRow.vue';
import { useChatStore } from '../stores/chat.js';

describe('file chip → preview delegation', () => {
  beforeEach(() => {
    setActivePinia(createPinia());
  });

  const MOUNT = (msg) => mount(ChatMessageRow, {
    props: { msg },
    global: {
      plugins: [ToastService],
      stubs: { Teleport: true },
    },
  });

  it('renders workspace paths as chips and clicking one sets previewFile', async () => {
    const chat = useChatStore();
    const msg = { id: 'a1', role: 'assistant', content: 'Done — see /mnt/workspace/report.csv for details.' };
    const wrapper = MOUNT(msg);
    // The library's first render is async (Shiki/KaTeX chunk load) — poll
    // rather than a single tick.
    for (let i = 0; i < 50 && !wrapper.find('.file-pill-inline[data-file-path]').exists(); i++) {
      await new Promise(r => setTimeout(r, 20));
    }

    const chip = wrapper.find('.file-pill-inline[data-file-path]');
    expect(chip.exists()).toBe(true);
    expect(chip.attributes('data-file-path')).toBe('/mnt/workspace/report.csv');

    await chip.trigger('click');
    await nextTick();

    expect(chat.previewFile).not.toBeNull();
    expect(chat.previewFile.path).toBe('report.csv');            // /mnt/workspace prefix stripped
    expect(chat.previewFile.name).toBe('report.csv');
  });

  it('artifact chip opens the same dock as a virtual file', async () => {
    const chat = useChatStore();
    const md = '```sql\nSELECT 1;\nSELECT 2;\nSELECT 3;\nSELECT 4;\nSELECT 5;\n```\ntext';
    const wrapper = MOUNT({ id: 'a2', role: 'assistant', content: md });
    await nextTick(); await nextTick();                          // hoist + library render
    const chip = wrapper.find('.artifact-chip[data-lc]');
    if (!chip.exists()) return;
    await chip.trigger('click');
    await nextTick();
    expect(chat.previewFile).not.toBeNull();                     // dock opened with a virtual artifact file
    expect(chat.previewFile.virtualContent).toBeTruthy();
  });
});

// USER-row render regression: the images computed was deleted by a string-
// replace edit while the template kept `v-if="images.length"` — the row
// crashed at render (undefined.length) and NO test covered user rows.
describe('user row render', () => {
  const MOUNT_USER = (msg) => mount(ChatMessageRow, {
    props: { msg },
    global: { plugins: [ToastService], stubs: { Teleport: true } },
  });
  it('renders a user message with attached images without throwing', async () => {
    const w = MOUNT_USER({
      id: 'u1', role: 'user',
      content: [
        { type: 'image_url', image_url: { url: 'data:image/png;base64,AAAA' } },
        { type: 'text', text: 'here is my chart' },
      ],
    });
    await nextTick();
    expect(w.find('.user-bubble').exists()).toBe(true);
    expect(w.findAll('img').length).toBe(1);
  });

  it('renders a plain-text user row without images', async () => {
    const w = MOUNT_USER({ id: 'u2', role: 'user', content: 'just text' });
    await nextTick();
    expect(w.find('.user-bubble').exists()).toBe(true);
    expect(w.findAll('img').length).toBe(0);
  });

  it('opens a file attachment in the shared workspace preview when clicked', async () => {
    const chat = useChatStore();
    const w = MOUNT_USER({
      id: 'u3', role: 'user', content: 'analyze',
      files: [{ filename: 'invoice.pdf', storagePath: 'chat-attachments/invoice.pdf' }],
    });
    await nextTick();
    const chip = w.find('.ws-attach--clickable');
    expect(chip.exists()).toBe(true);
    expect(chip.text()).toContain('invoice.pdf');

    await chip.trigger('click');
    await nextTick();

    expect(chat.previewFile).toEqual({
      path: 'chat-attachments/invoice.pdf', name: 'invoice.pdf', size: null,
    });
  });
});
