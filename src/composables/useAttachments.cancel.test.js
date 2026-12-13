// @vitest-environment jsdom
// Regression: cancelling an attachment left the uploaded blob in storage.
// Two bugs, both found live:
//   1. removePendingFile only dropped the entry; nothing deleted the blob.
//   2. The delete URL double-encoded the scope: uploadScope is ALREADY
//      "project%3A<id>" (the form the upload uses), and URLSearchParams turned
//      '%' into '%25', so the API saw "project%3A<id>" as the token and 400'd.
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { useAttachments } from './useAttachments.js';

const calls = [];
beforeEach(() => {
  calls.length = 0;
  globalThis.fetch = vi.fn(async (url, opts) => {
    calls.push({ url: String(url), method: opts?.method || 'GET' });
    if (String(url).startsWith('/api/storage/list')) {
      return { ok: true, json: async () => ({ files: [{ name: 'a.pdf', path: 'chat-attachments/a.pdf' }] }) };
    }
    return { ok: true, json: async () => ({}) };
  });
});

const settle = () => new Promise(r => setTimeout(r, 30));
const PROJECT = encodeURIComponent('project:36e65aa8-775a-4b61-8974-feb7d4bd350e');

describe('cancelling a staged attachment', () => {
  it('deletes the blob with a SINGLE-encoded project scope', async () => {
    const a = useAttachments({ scope: { value: PROJECT } });
    a.acceptFiles([new File(['x'], 'a.pdf', { type: 'application/pdf' })]);
    await settle();

    a.removePendingFile(a.pendingFiles.value[0]);
    await settle();

    const del = calls.filter(c => c.method === 'DELETE');
    expect(del).toHaveLength(1);
    // Exactly one encoding pass: 'project%3A', never 'project%253A'.
    expect(del[0].url).toContain('scope=' + PROJECT);
    expect(del[0].url).not.toContain('%253A');
    expect(del[0].url).toContain('path=chat-attachments%2Fa.pdf');
  });

  it('does not delete when the attachment is kept for send', async () => {
    const a = useAttachments({ scope: { value: PROJECT } });
    a.acceptFiles([new File(['x'], 'a.pdf', { type: 'application/pdf' })]);
    await settle();

    const sent = await a.takeForSend();
    await settle();

    expect(sent).toHaveLength(1);
    expect(calls.filter(c => c.method === 'DELETE')).toHaveLength(0);
  });

  it('discardAll deletes blobs staged for a chat that never sent', async () => {
    const a = useAttachments({ scope: { value: PROJECT } });
    a.acceptFiles([new File(['x'], 'a.pdf', { type: 'application/pdf' })]);
    await settle();

    a.discardAll();
    await settle();

    const del = calls.filter(c => c.method === 'DELETE');
    expect(del).toHaveLength(1);
    expect(del[0].url).not.toContain('%253A');
  });

  it('uses the plain "user" scope unchanged', async () => {
    const a = useAttachments({ scope: { value: 'user' } });
    a.acceptFiles([new File(['x'], 'a.pdf', { type: 'application/pdf' })]);
    await settle();

    a.removePendingFile(a.pendingFiles.value[0]);
    await settle();

    const del = calls.filter(c => c.method === 'DELETE');
    expect(del).toHaveLength(1);
    expect(del[0].url).toContain('scope=user');
  });

  it('notifies the workspace panel so it rehydrates without a manual refresh', async () => {
    const events = [];
    const h = (e) => events.push(e.detail?.type);
    window.addEventListener('aj:workspace-changed', h);
    try {
      const a = useAttachments({ scope: { value: PROJECT } });
      a.acceptFiles([new File(['x'], 'a.pdf', { type: 'application/pdf' })]);
      await settle();
      events.length = 0;                     // drop the upload notify

      a.removePendingFile(a.pendingFiles.value[0]);
      await settle();

      // The panel caches its tree and only re-reads on this event; without it
      // the cancelled file stayed listed until a manual refresh.
      expect(events).toContain('delete');
    } finally { window.removeEventListener('aj:workspace-changed', h); }
  });
});
