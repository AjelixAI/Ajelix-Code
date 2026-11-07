// Regression tests for composer streaming sends and attachment failures:
//   1. Text steers the live run immediately (legacy queued items are untouched);
//      attachment sends still refuse and preserve the typed text.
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
  localStorage.clear();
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

describe('streaming composer steering', () => {
  it('steers immediately even when the legacy secondary queue is full', async () => {
    const chat = useChatStore();
    for (let i = 0; i < chat.MAX_QUEUED; i++) chat.queueFollowUp(`queued ${i}`);
    chat.isStreaming = true;
    chat.steer = vi.fn().mockResolvedValue(undefined);

    const wrapper = mountComposer();
    await typeInto(wrapper, 'change course now');
    await pressEnter(wrapper);

    expect(chat.steer).toHaveBeenCalledWith('change course now');
    expect(chat.queuedMessages).toHaveLength(chat.MAX_QUEUED);
    expect(wrapper.find('textarea').element.value).toBe('');
  });

  it('announces steering instead of promising a delayed queued send', async () => {
    const chat = useChatStore();
    chat.isStreaming = true;
    chat.steer = vi.fn().mockResolvedValue(undefined);
    const capture = toastCapture();

    const wrapper = mountComposer(capture);
    await typeInto(wrapper, 'use the other approach');
    await pressEnter(wrapper);

    const notice = capture.calls.find(t => t.summary === 'Steering');
    expect(notice).toBeTruthy();
    expect(notice.detail).toContain('current action');
    expect(capture.calls.some(t => t.summary === 'Message saved')).toBe(false);
  });

  it('does not alter legacy queued messages used by secondary paths', async () => {
    const chat = useChatStore();
    chat.queueFollowUp('earlier');
    chat.isStreaming = true;
    chat.steer = vi.fn().mockResolvedValue(undefined);

    const wrapper = mountComposer();
    await typeInto(wrapper, 'later message');
    await pressEnter(wrapper);

    expect(chat.steer).toHaveBeenCalledWith('later message');
    expect(chat.queuedMessages.map(q => q.text)).toEqual(['earlier']);
  });

  it('refuses attachment steers and keeps the typed text', async () => {
    const chat = useChatStore();
    chat.isStreaming = true;
    chat.steer = vi.fn();
    chat.pendingFiles.push({ filename: 'data.csv', previewUrl: 'blob:data' });
    const capture = toastCapture();

    const wrapper = mountComposer(capture);
    await typeInto(wrapper, 'analyze this attachment');
    await pressEnter(wrapper);

    expect(chat.steer).not.toHaveBeenCalled();
    expect(wrapper.find('textarea').element.value).toBe('analyze this attachment');
    expect(capture.calls.some(t => t.summary === 'Still streaming')).toBe(true);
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
