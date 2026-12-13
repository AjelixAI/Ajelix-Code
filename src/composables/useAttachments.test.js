import { describe, it, expect, vi, beforeEach } from 'vitest';
import { useAttachments } from './useAttachments.js';

/**
 * Multiple images in one message failed with an unexplained error: images ship
 * INLINE as base64, and the only limit was PER FILE. Six 8MB images inlined to
 * ~64MB — far past Kestrel's 30MB default — and the send died with a bare 413.
 *
 * The fix is two-part, and both parts are pinned here:
 *   1. COMPRESS first (a 6MB photo becomes ~250-600KB at 1568px)
 *   2. enforce the total budget on the COMPRESSED bytes, not the original
 *
 * Point 2 is the subtle one: enforcing on originals would refuse images that
 * actually fit after compression, which is the whole reason compression exists.
 */
const MB = 1024 * 1024;

// Compress a fake file to `compressedBytes`; jsdom has no canvas.
const compressTo = vi.hoisted(() => ({ bytes: 0, calls: 0 }));
vi.mock('../utils/compressImage.js', () => ({
  compressImage: vi.fn(async (file) => {
    compressTo.calls++;
    const size = compressTo.bytes || file.size;
    return {
      blob: { size },
      width: 100, height: 100, type: 'image/jpeg',
      compressed: size < file.size,
    };
  }),
  blobToBase64: vi.fn(async (blob) => `b64:${blob.size}`),
}));

function img(sizeBytes, name = 'a.png') {
  const f = new File([new Uint8Array(1)], name, { type: 'image/png' });
  Object.defineProperty(f, 'size', { value: sizeBytes });
  return f;
}
function csv(sizeBytes, name = 'a.csv') {
  const f = new File([new Uint8Array(1)], name, { type: 'text/csv' });
  Object.defineProperty(f, 'size', { value: sizeBytes });
  return f;
}

let onError, att;
beforeEach(() => {
  onError = vi.fn();
  att = useAttachments({ onError });
  compressTo.bytes = 0;
  compressTo.calls = 0;
  globalThis.URL.createObjectURL = () => 'blob:stub';
  globalThis.URL.revokeObjectURL = () => {};
  globalThis.fetch = vi.fn(async () => ({ ok: true, json: async () => ({ files: [] }) }));
});

/** Wait for the async compress+measure pass to settle.
 *  Ten concurrent compressions need more than one macrotask tick, so poll the
 *  pending set rather than sleeping a fixed 20ms. */
async function settle(att) {
  for (let i = 0; i < 200; i++) {
    if (att.pendingFiles.value.every((f) => !f.compressing)) return;
    await new Promise((r) => setTimeout(r, 5));
  }
}

describe('inline image budget (post-compression)', () => {
  it('accepts ten compressed images that fit the budget', async () => {
    // THE goal: 10 images. At ~500KB compressed that is ~5MB, well inside 16MB.
    compressTo.bytes = 500 * 1024;
    att.acceptFiles(Array.from({ length: 10 }, (_, i) => img(6 * MB, `p${i}.jpg`)));
    await settle(att);

    expect(att.pendingFiles.value).toHaveLength(10);
    expect(att.pendingFiles.value.every((f) => !f.uploadError)).toBe(true);
    expect(onError).not.toHaveBeenCalled();
  });

  it('stops at ten IMAGES and says so', async () => {
    compressTo.bytes = 100 * 1024;
    att.acceptFiles(Array.from({ length: 12 }, (_, i) => img(1 * MB, `p${i}.jpg`)));
    await settle(att);

    expect(att.pendingFiles.value).toHaveLength(10);
    // Silently dropping the extras reads as a bug: the user cannot tell whether
    // the file attached, failed, or was never seen.
    expect(onError).toHaveBeenCalledTimes(1);
    expect(onError.mock.calls[0][0]).toMatch(/2 images \(max 10 per message\)/);
  });

  it('stored FILES have their own, higher cap — they cost the prompt nothing', async () => {
    // A non-image uploads to workspace storage; the send carries only a short
    // path note. Counting 20 CSVs against the 10-IMAGE cap refused them for no
    // reason (the prompt cost of a path note is a few dozen bytes).
    att.acceptFiles(Array.from({ length: 20 }, (_, i) => csv(100 * 1024, `f${i}.csv`)));
    await settle(att);

    expect(att.pendingFiles.value).toHaveLength(20);
    expect(onError).not.toHaveBeenCalled();
  });

  it('images and files are counted independently', async () => {
    compressTo.bytes = 100 * 1024;
    att.acceptFiles([
      ...Array.from({ length: 10 }, (_, i) => img(1 * MB, `p${i}.jpg`)),
      ...Array.from({ length: 5 }, (_, i) => csv(100 * 1024, `f${i}.csv`)),
    ]);
    await settle(att);

    // 10 images at the cap + 5 files well under theirs = all 15 kept.
    expect(att.pendingFiles.value).toHaveLength(15);
    expect(onError).not.toHaveBeenCalled();
  });

  it('reports only the KIND that overflowed', async () => {
    compressTo.bytes = 100 * 1024;
    att.acceptFiles([
      ...Array.from({ length: 12 }, (_, i) => img(1 * MB, `p${i}.jpg`)),
      ...Array.from({ length: 2 }, (_, i) => csv(100 * 1024, `f${i}.csv`)),
    ]);
    await settle(att);

    expect(onError).toHaveBeenCalledTimes(1);
    expect(onError.mock.calls[0][0]).toMatch(/images/);
    expect(onError.mock.calls[0][0]).not.toMatch(/files/);
  });

  it('budget is measured on COMPRESSED bytes, not originals', async () => {
    // 10 × 6MB originals = 60MB, which would blow any budget if measured raw.
    // Compressed to 500KB each they total 5MB and must be ACCEPTED.
    compressTo.bytes = 500 * 1024;
    att.acceptFiles(Array.from({ length: 10 }, (_, i) => img(6 * MB, `p${i}.jpg`)));
    await settle(att);
    expect(onError).not.toHaveBeenCalled();
  });

  it('rejects once the compressed total would exceed the budget', async () => {
    // 2MB compressed each: 9 fit (18MB > 16MB at #9), so some are refused.
    compressTo.bytes = 2 * MB;
    att.acceptFiles(Array.from({ length: 10 }, (_, i) => img(6 * MB, `p${i}.jpg`)));
    await settle(att);

    const kept = att.pendingFiles.value.filter((f) => !f.uploadError);
    expect(kept.length).toBeLessThan(10);
    expect(onError).toHaveBeenCalled();
    expect(onError.mock.calls.some((c) => /total per message/i.test(c[0]))).toBe(true);
  });

  it('records the COMPRESSED size and jpeg type on the entry', async () => {
    compressTo.bytes = 300 * 1024;
    att.acceptFiles([img(6 * MB, 'photo.png')]);
    await settle(att);

    const e = att.pendingFiles.value[0];
    expect(e.size).toBe(300 * 1024);
    expect(e.contentType).toBe('image/jpeg');
    expect(e.filename).toBe('photo.jpg');
    expect(e.data).toBe(`b64:${300 * 1024}`);
  });

  it('non-images skip compression and the inline budget', async () => {
    compressTo.bytes = 500 * 1024;
    // 11MB: under the 12MB per-file cap, but far past what any INLINE budget
    // would allow — proving non-images are not counted against it.
    att.acceptFiles([csv(11 * MB, 'big.csv')]);
    await settle(att);

    expect(compressTo.calls).toBe(0);
    expect(onError).not.toHaveBeenCalled();
    expect(att.pendingFiles.value).toHaveLength(1);
  });

  it('still enforces the per-file cap on the ORIGINAL', async () => {
    att.acceptFiles([img(13 * MB, 'huge.png')]);
    await settle(att);
    expect(att.pendingFiles.value).toHaveLength(0);
    expect(onError.mock.calls[0][0]).toMatch(/too large/i);
  });
});

/**
 * The chip's spinner never stopped.
 *
 * The chip decided "still working" from `!pf.storagePath`. An IMAGE never gets a
 * storagePath — it rides inline as base64 — so the spinner showed on every image
 * forever, including after the message was sent. `busy` is now explicit per
 * entry, so the spinner is tied to that entry's own work and nothing else.
 */
describe('per-entry busy flag drives the chip spinner', () => {
  it('is false once an image has finished decoding', async () => {
    compressTo.bytes = 500 * 1024;
    att.acceptFiles([img(2 * MB)]);
    await settle(att);

    const entry = att.pendingFiles.value[0];
    expect(entry.busy).toBe(false);
    // The reason the old test was wrong: an image has no storagePath either way.
    expect(entry.storagePath).toBe(null);
  });

  it('is false once a file upload settles', async () => {
    att.acceptFiles([csv(1000)]);
    // The upload promise resolves on a later tick.
    for (let i = 0; i < 100 && att.pendingFiles.value[0]?.busy !== false; i++) {
      await new Promise((r) => setTimeout(r, 5));
    }
    expect(att.pendingFiles.value[0].busy).toBe(false);
  });

  it('clears busy even when the upload FAILS', async () => {
    // Otherwise a failed upload would spin forever — the same class of bug.
    globalThis.fetch = vi.fn(async () => ({ ok: false, status: 500, json: async () => ({}) }));
    att.acceptFiles([csv(1000)]);
    for (let i = 0; i < 100 && att.pendingFiles.value[0]?.busy !== false; i++) {
      await new Promise((r) => setTimeout(r, 5));
    }
    const entry = att.pendingFiles.value[0];
    expect(entry.busy).toBe(false);
    expect(entry.uploadError).toBe(true);
  });
});

/**
 * "Why can't people upload larger files?"
 *
 * A 12 MB per-file cap applied to EVERY attachment. It was justified for
 * IMAGES — they ride inline as base64, so they are bounded by the send body —
 * but files stream to storage and cost the body nothing. A 40 MB deck or a
 * 200 MB video was refused by the composer for a reason that had nothing to do
 * with the file.
 *
 * The caps are now per KIND, and the file cap matches what the server accepts.
 */
describe('per-kind size caps', () => {
  it('accepts a large FILE that the old 12 MB cap refused', async () => {
    const big = csv(80 * MB, 'deck.pptx');
    att.acceptFiles([big]);
    await settle(att);

    expect(att.pendingFiles.value.map(f => f.filename)).toContain('deck.pptx');
    // No "too large" complaint.
    expect(onError).not.toHaveBeenCalled();
  });

  it('still refuses an IMAGE over the inline cap', async () => {
    // Images are the ones the body limit actually constrains.
    att.acceptFiles([img(20 * MB, 'huge.png')]);
    await settle(att);

    expect(att.pendingFiles.value.map(f => f.filename)).not.toContain('huge.png');
    expect(onError).toHaveBeenCalled();
  });

  it('names the KIND and the real limit in the error', async () => {
    // A message quoting the wrong number sends the user to shrink the wrong
    // thing.
    att.acceptFiles([img(20 * MB, 'huge.png')]);
    await settle(att);
    const msg = onError.mock.calls.flat().join(' ');
    expect(msg).toContain('huge.png');
    expect(msg).toMatch(/image/);
    expect(msg).toMatch(/12 MB/);
  });
});

describe('native path staging and error surfacing', () => {
  it('surfaces the actual failure reason instead of swallowing it', async () => {
    globalThis.fetch = vi.fn(async () => ({
      ok: false,
      status: 413,
      json: async () => ({ error: 'File exceeds the 2 GiB limit' }),
    }));
    att.acceptFiles([csv(1000, 'REKLAMA1.mp4')]);
    for (let i = 0; i < 100 && att.pendingFiles.value[0]?.busy !== false; i++) {
      await new Promise((r) => setTimeout(r, 5));
    }
    expect(onError).toHaveBeenCalledTimes(1);
    expect(onError.mock.calls[0][0]).toContain('File exceeds the 2 GiB limit');
  });

  it('imports non-image native paths directly via Rust fs_import_paths', async () => {
    const invoked = [];
    const prevTauri = globalThis.window?.__TAURI_INTERNALS__;
    if (!globalThis.window) globalThis.window = {};
    globalThis.window.__TAURI_INTERNALS__ = {
      invoke: async (cmd, args) => {
        invoked.push({ cmd, args });
        if (cmd === 'app_bootstrap') return { activeProject: { id: 'p-1' } };
        if (cmd === 'fs_import_paths') {
          return [{ path: 'chat-attachments/REKLAMA1.mp4', name: 'REKLAMA1.mp4', size: 280 * MB, isDir: false }];
        }
        throw new Error(`unexpected ${cmd}`);
      },
    };
    try {
      await att.acceptNativePaths(['C:\\Users\\demo\\Videos\\REKLAMA1.mp4']);
      for (let i = 0; i < 100 && att.pendingFiles.value[0]?.busy !== false; i++) {
        await new Promise((r) => setTimeout(r, 5));
      }
      expect(onError).not.toHaveBeenCalled();
      expect(att.pendingFiles.value).toHaveLength(1);
      expect(att.pendingFiles.value[0]).toMatchObject({
        filename: 'REKLAMA1.mp4',
        storagePath: 'chat-attachments/REKLAMA1.mp4',
        size: 280 * MB,
        busy: false,
        uploadError: null,
      });
      expect(invoked.some(i =>
        i.cmd === 'fs_import_paths'
        && i.args.projectId === 'p-1'
        && i.args.targetDir === 'chat-attachments'
        && Array.isArray(i.args.sourcePaths)
        && i.args.sourcePaths[0] === 'C:\\Users\\demo\\Videos\\REKLAMA1.mp4',
      )).toBe(true);
    } finally {
      if (prevTauri === undefined) delete globalThis.window.__TAURI_INTERNALS__;
      else globalThis.window.__TAURI_INTERNALS__ = prevTauri;
    }
  });
});
