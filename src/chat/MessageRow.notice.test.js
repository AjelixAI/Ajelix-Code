// @vitest-environment jsdom
import { describe, it, expect, beforeEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { ToastService } from '../ui/toast.js';
import ChatMessageRow from '../components/ChatMessageRow.vue';

// A job completion wakes a turn by sending a USER-role message the user never
// typed. Rendering it as their bubble would put words in their mouth, so the
// row must be a notice. Backend marks it by name.
describe('system-started turn renders as a notice, not a user bubble', () => {
  beforeEach(() => setActivePinia(createPinia()));

  const MOUNT = (msg) => mount(ChatMessageRow, {
    props: { msg },
    global: { plugins: [ToastService], stubs: { Teleport: true } },
  });

  it('a job notice is not a user bubble', () => {
    const w = MOUNT({
      id: 'n1', role: 'user', name: 'JobNotice',
      content: 'Background job job-1 finished: [exited 0] `npm test`.',
    });
    expect(w.find('.notice-row').exists()).toBe(true);
    expect(w.find('.row-user').exists()).toBe(false);
  });

  it('a genuine user message still renders as a bubble', () => {
    const w = MOUNT({ id: 'u1', role: 'user', content: 'run the tests' });
    expect(w.find('.row-user').exists()).toBe(true);
    expect(w.find('.notice-row').exists()).toBe(false);
  });
});
