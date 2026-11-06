// @vitest-environment jsdom
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { useAttachments } from './useAttachments.js';

/**
 * The Workspace panel did not show a file a chat attachment had just uploaded —
 * it appeared only after a manual refresh (reported 2026-10-29).
 *
 * FilePanel caches its tree and re-reads only on `aj:workspace-changed`
 * (FilePanel.onWorkspaceChanged). FilePreview and KnowledgeBase already fire it;
 * the chat attachment upload did not, so the panel kept serving the pre-upload
 * listing while the bytes were already on the server.
 *
 * jsdom here because the assertion is about a DOM event.
 */

vi.mock('../utils/compressImage.js', () => ({
  compressImage: vi.fn(async () => ({ blob: { size: 1 }, width: 1, height: 1, type: 'image/jpeg', compressed: false })),
  blobToBase64: vi.fn(async () => 'b64'),
}));

function csv(size = 1000, name = 'x.csv') {
  const f = new File([new Uint8Array(1)], name, { type: 'text/csv' });
  Object.defineProperty(f, 'size', { value: size });
  return f;
}

let att, events;
beforeEach(() => {
  globalThis.URL.createObjectURL = () => 'blob:stub';
  globalThis.URL.revokeObjectURL = () => {};
  events = [];
  vi.spyOn(window, 'dispatchEvent').mockImplementation((e) => {
    events.push(e.type + (e.detail?.type ? ':' + e.detail.type : ''));
    return true;
  });
  att = useAttachments({ onError: vi.fn() });
});

async function settle() {
  for (let i = 0; i < 200 && att.pendingFiles.value.some(f => f.busy); i++) {
    await new Promise(r => setTimeout(r, 5));
  }
}

describe('attachment upload notifies the workspace panel', () => {
  it('fires aj:workspace-changed after a successful upload', async () => {
    globalThis.fetch = vi.fn(async (url) => {
      if (String(url).includes('/storage/upload')) return { ok: true, status: 200, json: async () => ({ uploaded: 'x.csv' }) };
      return { ok: true, status: 200, json: async () => ({ files: [{ name: 'x.csv', path: 'chat-attachments/x.csv' }] }) };
    });

    att.acceptFiles([csv(1000, 'x.csv')]);
    await settle();

    expect(events).toContain('aj:workspace-changed:upload');
  });

  it('does NOT notify when the upload failed — nothing changed on disk', async () => {
    globalThis.fetch = vi.fn(async () => ({ ok: false, status: 500, json: async () => ({}) }));

    att.acceptFiles([csv(1000, 'y.csv')]);
    await settle();

    expect(events).not.toContain('aj:workspace-changed:upload');
  });

  it('still marks the upload SUCCESSFUL when the notify itself throws', async () => {
    // The notify lives inside the upload's .then(); a throw there used to fall
    // through to .catch() and mark a good upload as failed.
    window.dispatchEvent.mockImplementation(() => { throw new Error('listener blew up'); });
    globalThis.fetch = vi.fn(async (url) => {
      if (String(url).includes('/storage/upload')) return { ok: true, status: 200, json: async () => ({ uploaded: 'z.csv' }) };
      return { ok: true, status: 200, json: async () => ({ files: [{ name: 'z.csv', path: 'chat-attachments/z.csv' }] }) };
    });

    att.acceptFiles([csv(1000, 'z.csv')]);
    await settle();

    const entry = att.pendingFiles.value[0];
    expect(entry.uploadError).toBe(null);
    expect(entry.storagePath).toBe('chat-attachments/z.csv');
  });
});
