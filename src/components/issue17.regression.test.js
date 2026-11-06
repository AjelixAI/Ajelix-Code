// Regression tests for issue 17 (two client HIGHs):
//   1. Follow-up queue overflow must NEVER silently discard the typed
//      message — the composer restores the text and toasts the overflow warning.
//   2. A failed non-image attachment upload must NOT silently vanish from
//      the sent message — takeForSend re-stages the failed entry (red
//      "upload failed" chip) instead of clearing it with the staging area.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { PrimeVueToastSymbol } from 'primevue/usetoast';
import { PrimeVueConfirmSymbol } from 'primevue/useconfirm';
import { createPinia, setActivePinia } from 'pinia';
import { nextTick } from 'vue';
import ChatComposer from '../components/ChatComposer.vue';
import { useAttachments } from '../composables/useAttachments.js';
import { useChatStore } from '../stores/chat.js';

// Toast captures without a live Toast host: a tiny service double.
function toastCapture() {
  const calls = [];
  const service = { add: (t) => calls.push(t) };
  return { calls, service };
}

beforeEach(() => {
  setActivePinia(createPinia());
  document.body.innerHTML = '';
  vi.clearAllMocks();
});

async function typeInto(wrapper, value) {
  const box = wrapper.find('textarea');
  box.element.value = value;
  await box.trigger('input');
  await nextTick();
}

async function pressEnter(wrapper) {
  await wrapper.find('textarea').trigger('keydown', { key: 'Enter' });
  await nextTick();
}

function mountComposer(capture) {
  return mount(ChatComposer, {
    global: {
      // Provide the capture directly — installing ToastService would override
      // the injection with the real (teleporting) host.
      provide: {
        [PrimeVueToastSymbol]: capture?.service ?? { add: () => {} },
        [PrimeVueConfirmSymbol]: { require: () => {} },
      },
    },
  });
}

describe('follow-up queue overflow (issue 17, HIGH #1)', () => {
  it('at MAX_QUEUED the text is restored in the composer, not discarded', async () => {
    const chat = useChatStore();
    for (let i = 0; i < chat.MAX_QUEUED; i++) chat.queueFollowUp(`queued ${i}`);
    expect(chat.queuedMessages.length).toBe(chat.MAX_QUEUED);
    chat.isStreaming = true;   // queue path is only reachable while a run streams

    const wrapper = mountComposer();
    await typeInto(wrapper, 'this one must survive');
    await pressEnter(wrapper);

    // NOT queued…
    expect(chat.queuedMessages.length).toBe(chat.MAX_QUEUED);
    expect(chat.queuedMessages.some(q => q.text === 'this one must survive')).toBe(false);
    // …and NOT lost: the text is back in the composer.
    expect(wrapper.find('textarea').element.value).toBe('this one must survive');
  });

  it('a full queue toasts a warning explaining why the message was kept', async () => {
    const chat = useChatStore();
    for (let i = 0; i < chat.MAX_QUEUED; i++) chat.queueFollowUp(`queued ${i}`);
    chat.isStreaming = true;
    const capture = toastCapture();

    const wrapper = mountComposer(capture);
    await typeInto(wrapper, 'overflow message');
    await pressEnter(wrapper);

    const warn = capture.calls.find(t => t.summary === 'Too many messages waiting');
    expect(warn).toBeTruthy();
    expect(warn.severity).toBe('warn');
    expect(warn.detail).toContain('10');
  });

  it('below the cap a follow-up still queues with the info toast (no regression)', async () => {
    const chat = useChatStore();
    chat.queueFollowUp('earlier');
    chat.isStreaming = true;
    const capture = toastCapture();

    const wrapper = mountComposer(capture);
    await typeInto(wrapper, 'later message');
    await pressEnter(wrapper);

    expect(chat.queuedMessages.length).toBe(2);
    expect(chat.queuedMessages[1].text).toBe('later message');
    expect(capture.calls.find(t => t.summary === 'Message saved')).toBeTruthy();
  });
});

describe('failed non-image attachments (issue 17, HIGH #2)', () => {
  it('takeForSend re-stages failed uploads instead of silently dropping them', async () => {
    const onError = vi.fn();
    const { pendingFiles, acceptFiles, takeForSend, uploading } = useAttachments({ onError });

    const ok = new File(['ok'], 'report.csv', { type: 'text/csv' });
    const bad = new File(['bad'], 'notes.pdf', { type: 'application/pdf' });

    // First upload succeeds (upload POST → listing), second fails (per-file fetch).
    let n = 0;
    globalThis.fetch = vi.fn(async () => {
      n++;
      if (n === 2) return { ok: false, status: 500 };
      return n === 1
        ? { ok: true }
        : { ok: true, json: async () => ({ files: [{ name: 'report.csv', path: 'chat-attachments/report.csv' }] }) };
    });

    acceptFiles([ok, bad]);
    expect(uploading.value).toBe(2);
    await vi.waitFor(() => { expect(uploading.value).toBe(0); });

    const sent = await takeForSend();
    // Only the healthy attachment rides the send…
    expect(sent.length).toBe(1);
    expect(sent[0].filename).toBe('report.csv');
    expect(sent[0].storagePath).toBe('chat-attachments/report.csv');
    // …the failed one stays staged and visible, NOT cleared away.
    expect(pendingFiles.value.length).toBe(1);
    expect(pendingFiles.value[0].filename).toBe('notes.pdf');
    expect(pendingFiles.value[0].uploadError).toBe(true);
  });

  it('the composer renders the re-staged failure as a red "upload failed" chip', async () => {
    const chat = useChatStore();
    chat.pendingFiles.push({ filename: 'notes.pdf', contentType: 'application/pdf', size: 3, data: null, storagePath: null, uploadError: true, previewUrl: null });
    const wrapper = mountComposer();
    await nextTick();
    expect(wrapper.text()).toContain('notes.pdf');
    expect(wrapper.text()).toContain('upload failed');
    expect(wrapper.find('[title*="upload failed"]').exists()).toBe(true);
  });

  it('a send whose ONLY staged attachment failed goes out as text-only, file stays staged', async () => {
    const chat = useChatStore();
    chat.pendingFiles.push({ filename: 'notes.pdf', contentType: 'application/pdf', size: 3, data: null, storagePath: null, uploadError: true, previewUrl: null });
    const sendSpy = vi.spyOn(chat, 'sendMessage').mockResolvedValue({});
    const wrapper = mountComposer();
    await typeInto(wrapper, 'please read this file');
    await pressEnter(wrapper);
    expect(sendSpy).toHaveBeenCalledWith('please read this file');
    expect(chat.pendingFiles.length).toBe(1);   // the failed file was NOT silently consumed
    sendSpy.mockRestore();
  });
});
