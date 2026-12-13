import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { compressImage, MAX_EDGE, blobToBase64 } from './compressImage.js';

/**
 * Compression is the thing that makes 10 images per message viable: a 6MB phone
 * photo becomes ~250-600KB at 1568px, so ten of them total ~3-8MB of base64
 * instead of 60MB (which is a 413).
 *
 * The pixel work is browser-only, so these tests drive the DECISION LOGIC with a
 * stubbed canvas: when to re-encode, when to pass the original through, and —
 * critically — that the returned blob is never LARGER than the input, because
 * "compress" that inflates is a regression dressed as a fix.
 */
const MB = 1024 * 1024;

function fakeFile(bytes, type = 'image/jpeg', name = 'photo.jpg') {
  const f = new File([new Uint8Array(1)], name, { type });
  Object.defineProperty(f, 'size', { value: bytes });
  return f;
}

/** Installs a canvas whose toBlob yields `encodedBytes`. */
function stubCanvas(encodedBytes, dims = { w: 4000, h: 3000 }) {
  const calls = { drawImage: null, toBlob: null };
  globalThis.createImageBitmap = vi.fn(async () => ({
    width: dims.w, height: dims.h, close: () => {},
  }));
  globalThis.document = {
    createElement: () => ({
      width: 0, height: 0,
      getContext: () => ({
        fillStyle: '', fillRect: () => {},
        drawImage: (_src, _x, _y, w, h) => { calls.drawImage = { w, h }; },
      }),
      toBlob: (cb, type, q) => {
        calls.toBlob = { type, q };
        const b = new Blob([new Uint8Array(encodedBytes)], { type: 'image/jpeg' });
        Object.defineProperty(b, 'size', { value: encodedBytes });
        cb(b);
      },
    }),
  };
  return calls;
}

const originalDoc = globalThis.document;
const originalBitmap = globalThis.createImageBitmap;
afterEach(() => {
  globalThis.document = originalDoc;
  globalThis.createImageBitmap = originalBitmap;
});

describe('compressImage', () => {
  it('downscales a large photo to MAX_EDGE and reports the real size', async () => {
    const calls = stubCanvas(400 * 1024, { w: 4000, h: 3000 });
    const out = await compressImage(fakeFile(6 * MB));

    expect(out.compressed).toBe(true);
    expect(out.type).toBe('image/jpeg');
    // 4000x3000 → long edge 1568 → 1568x1176
    expect(calls.drawImage).toEqual({ w: MAX_EDGE, h: Math.round(3000 * (MAX_EDGE / 4000)) });
    expect(out.blob.size).toBe(400 * 1024);
  });

  it('does not upscale a small image', async () => {
    const calls = stubCanvas(200 * 1024, { w: 800, h: 600 });
    await compressImage(fakeFile(1 * MB));
    // scale clamps at 1 — never enlarge
    expect(calls.drawImage).toEqual({ w: 800, h: 600 });
  });

  it('returns the ORIGINAL when re-encoding would be larger', async () => {
    // An already-optimised file: "compression" that grows it must be rejected.
    const original = fakeFile(500 * 1024);
    stubCanvas(900 * 1024);
    const out = await compressImage(original);

    expect(out.compressed).toBe(false);
    expect(out.blob).toBe(original);
    expect(out.reason).toBe('no-gain');
  });

  it('skips files that are already small', async () => {
    const original = fakeFile(50 * 1024);
    stubCanvas(10 * 1024);
    const out = await compressImage(original);
    expect(out.compressed).toBe(false);
    expect(out.reason).toBe('already-small');
  });

  it('never flattens a GIF (animation would be lost)', async () => {
    const gif = fakeFile(2 * MB, 'image/gif', 'anim.gif');
    stubCanvas(100 * 1024);
    const out = await compressImage(gif);
    expect(out.compressed).toBe(false);
    expect(out.reason).toBe('gif');
  });

  it('passes through an undecodable format (HEIC outside Safari)', async () => {
    globalThis.createImageBitmap = vi.fn(async () => { throw new Error('no decoder'); });
    globalThis.document = undefined;
    globalThis.Image = class { set src(_v) { setTimeout(() => this.onerror?.(new Error('x')), 0); } };
    globalThis.URL.createObjectURL = () => 'blob:x';
    globalThis.URL.revokeObjectURL = () => {};

    const heic = fakeFile(3 * MB, 'image/heic', 'IMG_0001.heic');
    const out = await compressImage(heic);
    expect(out.compressed).toBe(false);
    expect(out.blob).toBe(heic);
    expect(out.reason).toBe('undecodable');
  });

  it('ignores non-images', async () => {
    const csv = fakeFile(2 * MB, 'text/csv', 'data.csv');
    const out = await compressImage(csv);
    expect(out.reason).toBe('not-an-image');
  });

  it('encodes as JPEG at the documented quality', async () => {
    const calls = stubCanvas(300 * 1024);
    await compressImage(fakeFile(5 * MB));
    expect(calls.toBlob.type).toBe('image/jpeg');
    expect(calls.toBlob.q).toBeCloseTo(0.82, 2);
  });
});

describe('blobToBase64', () => {
  beforeEach(() => {
    globalThis.FileReader = class {
      readAsDataURL(blob) {
        // Echo a data URL whose payload is the blob's size marker.
        setTimeout(() => {
          this.result = `data:image/jpeg;base64,SZ${blob.size}`;
          this.onload?.();
        }, 0);
      }
    };
  });

  it('strips the data: prefix and returns only the base64 payload', async () => {
    const b = new Blob([new Uint8Array(1)]);
    Object.defineProperty(b, 'size', { value: 42 });
    expect(await blobToBase64(b)).toBe('SZ42');
  });
});
