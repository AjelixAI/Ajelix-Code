// compressImage.js — downscale + re-encode an image before it goes inline.
//
// WHY: chat images are sent INLINE as base64 in the send body. A phone photo is
// 4000x3000 and several MB, but a vision model receives it at ~1568px on the
// long edge anyway — so most of those bytes are downloaded, base64-inflated
// (x1.33), and discarded by the model. Re-encoding first is a 10-20x reduction
// for real photos, which is what makes several images per message viable at all.
//
// The output is measured, never assumed: callers get the ACTUAL byte length so
// the per-message budget can be enforced on what will really be sent.

/** Longest edge handed to the model. Matches the common vision-model cap; above
 *  this the provider downsamples anyway, so extra pixels are pure payload. */
export const MAX_EDGE = 1568;

/** JPEG quality. 0.82 is the usual sweet spot: visually indistinguishable at
 *  this size, roughly half the bytes of 0.92. */
export const JPEG_QUALITY = 0.82;

/** Below this, re-encoding can make a file BIGGER (already-tiny PNGs, icons). */
const MIN_BYTES_TO_BOTHER = 120 * 1024;

/** Animated GIFs must not be flattened to a single frame. */
const isAnimatedCandidate = (type) => type === 'image/gif';

/**
 * Downscale + re-encode an image file.
 *
 * Returns `{ blob, width, height, type }` where `blob` is the SMALLER of the
 * re-encoded result and the original — re-encoding an already-optimised file
 * can inflate it, and sending the larger one would be a regression.
 *
 * Falls back to the original file when:
 *   • the browser cannot decode it (HEIC in most browsers, corrupt files)
 *   • it is small enough that the win is not worth the CPU
 *   • it is a GIF (animation would be lost)
 *   • canvas is unavailable (jsdom, exotic environments)
 */
export async function compressImage(file) {
  const passthrough = (reason) => ({ blob: file, width: 0, height: 0, type: file.type, compressed: false, reason });

  if (!file || !(file.type || '').startsWith('image/')) return passthrough('not-an-image');
  if (isAnimatedCandidate(file.type)) return passthrough('gif');
  if (file.size <= MIN_BYTES_TO_BOTHER) return passthrough('already-small');

  // Decode. createImageBitmap is the fast path; <img> covers browsers that
  // cannot decode the format directly (and jsdom-less test environments).
  let source = null;
  let width = 0;
  let height = 0;
  let release = () => {};

  if (typeof createImageBitmap === 'function') {
    try {
      source = await createImageBitmap(file);
      width = source.width;
      height = source.height;
      release = () => source?.close?.();
    } catch { source = null; }
  }

  if (!source) {
    try {
      const url = URL.createObjectURL(file);
      const img = await new Promise((resolve, reject) => {
        const el = new Image();
        el.onload = () => resolve(el);
        el.onerror = () => reject(new Error('decode failed'));
        el.src = url;
      });
      source = img;
      width = img.naturalWidth || img.width;
      height = img.naturalHeight || img.height;
      release = () => URL.revokeObjectURL(url);
    } catch {
      return passthrough('undecodable');   // e.g. HEIC outside Safari
    }
  }

  try {
    if (!width || !height) return passthrough('zero-size');

    const scale = Math.min(1, MAX_EDGE / Math.max(width, height));
    const targetW = Math.max(1, Math.round(width * scale));
    const targetH = Math.max(1, Math.round(height * scale));

    const canvas = typeof document !== 'undefined' && document.createElement
      ? document.createElement('canvas')
      : null;
    if (!canvas || typeof canvas.toBlob !== 'function') return passthrough('no-canvas');

    canvas.width = targetW;
    canvas.height = targetH;
    const ctx = canvas.getContext('2d');
    if (!ctx) return passthrough('no-2d-context');
    // JPEG has no alpha: fill white first, or transparent PNG areas turn black.
    ctx.fillStyle = '#fff';
    ctx.fillRect(0, 0, targetW, targetH);
    ctx.drawImage(source, 0, 0, targetW, targetH);

    const blob = await new Promise((resolve) => {
      canvas.toBlob((b) => resolve(b), 'image/jpeg', JPEG_QUALITY);
    });
    if (!blob) return passthrough('encode-failed');

    // Never ship something larger than the original.
    if (blob.size >= file.size) return passthrough('no-gain');

    return { blob, width: targetW, height: targetH, type: 'image/jpeg', compressed: true };
  } finally {
    release();
  }
}

/** Base64 of a Blob, without the `data:` prefix. */
export async function blobToBase64(blob) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const url = String(reader.result || '');
      const i = url.indexOf('base64,');
      resolve(i >= 0 ? url.slice(i + 7) : '');
    };
    reader.onerror = () => reject(new Error('read failed'));
    reader.readAsDataURL(blob);
  });
}
