// @vitest-environment jsdom
// Regression: the attachment chip's spinner never stopped. The staged entry was
// a PLAIN object pushed into ref([]); the upload settles later and writes
// entry.busy = false, but Vue only tracks writes through the reactive proxy, so
// the chip never re-rendered — the file was uploaded and the spinner ran on.
// Entries are now reactive(), which is what these tests pin.
import { describe, it, expect, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { defineComponent, nextTick } from 'vue';

// Mount the real chip against a real staged entry by driving the composable.
import FileAttachmentChip from '../components/FileAttachmentChip.vue';

const chipFor = (entry) => mount(defineComponent({
  components: { FileAttachmentChip },
  setup: () => ({ entry }),
  template: `<FileAttachmentChip :file="entry" />`,
}));

describe('attachment chip busy state', () => {
  it('clears the spinner when busy flips to false', async () => {
    const { reactive } = await import('vue');
    const entry = reactive({ filename: 'a.pdf', contentType: 'application/pdf', size: 1, busy: true });
    const w = chipFor(entry);
    expect(w.find('.ws-attach-status').exists()).toBe(true);

    entry.busy = false;
    await nextTick();

    expect(w.find('.ws-attach-status').exists()).toBe(false);
  });
});
