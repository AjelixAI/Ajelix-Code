// Regression tests for composer streaming sends and attachment failures:
//   1. Text steers the live run immediately (legacy queued items are untouched);
//      attachment sends still refuse and preserve the typed text.
//   2. A failed non-image attachment upload must NOT silently vanish from
//      the sent message — takeForSend re-stages the failed entry (red
//      "upload failed" chip) instead of clearing it with the staging area.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { ToastSymbol as PrimeVueToastSymbol } from '../ui/toast.js';
import { ConfirmSymbol as PrimeVueConfirmSymbol } from '../ui/confirm.js';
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

// GRACEFUL STEERING + FIFO: a message typed during a run queues locally. The
// current response/tool batch finishes, then each queued item starts its own
// ordinary agent run. The issue-17 invariant still holds: typed input is never
// silently discarded.
describe('graceful steering while a run streams (issue 17, HIGH #1)', () => {
  it('submits a live-run message through the graceful steering queue', async () => {
    const chat = useChatStore();
    chat.isStreaming = true;
    const steer = vi.spyOn(chat, 'steer').mockResolvedValue({ id: 'q1', text: 'actually use PDF', started: false });

    const wrapper = mountComposer();
    await typeInto(wrapper, 'actually use PDF');
    await pressEnter(wrapper);

    expect(steer).toHaveBeenCalledWith('actually use PDF');
    expect(wrapper.find('textarea').element.value).toBe('');
  });

  it('steering toasts that the current action finishes before the next run', async () => {
    const chat = useChatStore();
    chat.isStreaming = true;
    vi.spyOn(chat, 'steer').mockResolvedValue({ id: 'q1', text: 'steer me', started: false });
    const capture = toastCapture();

    const wrapper = mountComposer(capture);
    await typeInto(wrapper, 'steer me');
    await pressEnter(wrapper);

    const info = capture.calls.find(t => t.summary === 'Steering');
    expect(info).toBeTruthy();
    expect(info.detail).toContain('current action');
    expect(info.detail).toContain('new run');
  });

  it('keeps the typed text when the steering queue is full', async () => {
    const chat = useChatStore();
    for (let i = 0; i < chat.MAX_QUEUED; i++) chat.queueFollowUp(`queued ${i}`);
    chat.isStreaming = true;
    const steer = vi.spyOn(chat, 'steer').mockResolvedValue(null);
    const capture = toastCapture();

    const wrapper = mountComposer(capture);
    await typeInto(wrapper, 'change course now');
    await pressEnter(wrapper);

    expect(steer).toHaveBeenCalledWith('change course now');
    expect(chat.queuedMessages).toHaveLength(chat.MAX_QUEUED);
    expect(wrapper.find('textarea').element.value).toBe('change course now');
    expect(capture.calls.some(t => t.summary === 'Not queued')).toBe(true);
  });

  it('does not alter previously queued messages while steering', async () => {
    const chat = useChatStore();
    chat.queueFollowUp('earlier');
    chat.isStreaming = true;
    const steer = vi.spyOn(chat, 'steer').mockResolvedValue({ id: 'q2', text: 'later message', started: false });

    const wrapper = mountComposer();
    await typeInto(wrapper, 'later message');
    await pressEnter(wrapper);

    expect(steer).toHaveBeenCalledWith('later message');
    expect(chat.queuedMessages.map(q => q.text)).toEqual(['earlier']);
  });

  it('an attachment-carrying send is refused and the text is KEPT (never discarded)', async () => {
    // Attachments belong to an idle composer, so this path must not steer —
    // and must not lose what the user typed. This is the surviving half of the
    // original issue-17 guarantee.
    const chat = useChatStore();
    chat.isStreaming = true;
    chat.pendingFiles.push({
      filename: 'x.csv', contentType: 'text/csv', size: 10,
      data: null, storagePath: 'chat-attachments/x.csv', uploadError: null, busy: false,
    });

    const wrapper = mountComposer();
    await typeInto(wrapper, 'this one must survive');
    await pressEnter(wrapper);

    expect(wrapper.find('textarea').element.value).toBe('this one must survive');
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
