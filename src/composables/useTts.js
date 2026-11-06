// useTts — read-aloud (TTS) against the platform control plane via the Cloud
// API. We are our own customer: requests ride the control plane with an API
// key held server-side.
//
//   POST /api/speech/speech { text } → RIFF/WAVE audio stream → streaming
//   playback, one audio element per message (toggle re-click stops). ttsLoadingId ≠
//   speakingMessageId: the first audio bytes take seconds; the button shows
//   a spinner until playback actually starts.
//
// Fail-soft: toasts happen at call sites; the composable resolves/rejects
// with clean Errors.
// (The batch-STT dictation half that used to live here was deleted — the
// composer uses realtime STT only, per product decision.)
import { ref, onBeforeUnmount } from 'vue';
import { toSpeechText } from '../utils/speechText.js';

export function useTts() {
  // ── TTS state (streaming playback) ──
  // ttsLoadingId ≠ speakingMessageId: the first audio bytes take seconds to
  // arrive, so the clicked button shows a SPINNER until playback starts —
  // and a click on any OTHER message's speaker during that window is ignored
  // (one TTS stream at a time; the in-flight one is cancellable only via its
  // own button or stopSpeaking).
  const ttsLoadingId = ref(null);
  // The control plane streams ONE RIFF/WAVE header followed by continuous
  // raw PCM16 frames (verified on the wire: RIFF header in chunk 1, no
  // further headers; content-type says audio/mpeg but the bytes are WAV —
  // trust the sniff, not the header). The player: parse the header from
  // the first chunks, then decode PCM into AudioBuffers and SCHEDULE them
  // back-to-back on the AudioContext timeline — playback starts as soon
  // as ~120ms of audio is decoded (wire TTFB ≈1.5s ⇒ audible latency ~2s
  // for any message length). No MediaSource, no chunk-file stitching.
  const speakingMessageId = ref(null);
  let session = null;                    // { abort } for the active playback

  function stopSpeaking() {
    if (session) {
      try { session.abort(); } catch { /* already dead */ }
      session = null;
    }
    speakingMessageId.value = null;
    ttsLoadingId.value = null;
  }

  // Locate the `data` chunk in a RIFF buffer and read the fmt fields.
  // Returns { sampleRate, channels, bits, dataOffset } or null when the
  // header is incomplete (caller keeps buffering).
  function parseRiffHeader(bytes) {
    if (bytes.length < 44) return null;
    if (String.fromCharCode(...bytes.slice(8, 12)) !== 'WAVE') return null;
    const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let pos = 12, fmt = null;
    while (pos + 8 <= bytes.length) {
      const id = String.fromCharCode(bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]);
      const size = dv.getUint32(pos + 4, true);
      if (id === 'fmt ' && pos + 8 + 16 <= bytes.length) {
        fmt = {
          channels: dv.getUint16(pos + 10, true),
          sampleRate: dv.getUint32(pos + 12, true),
          bits: dv.getUint16(pos + 22, true),
        };
      }
      if (id === 'data') return fmt ? { ...fmt, dataOffset: pos + 8 } : null;
      pos += 8 + size + (size % 2);      // chunks are word-aligned
    }
    return null;                          // data chunk not seen yet — keep buffering
  }

  async function playStream(res, onDone, onStart) {
    // Plain player: decode what streams back and schedule it — no fades, no
    // crossfades, no seam healing (all three were tried and each either
    // smeared speech or proved worse than the artifact they targeted).
    // Structure kept from the streaming path: RIFF header parse from the
    // first chunks, PCM16 -> AudioBuffers in 120ms batches scheduled
    // back-to-back on the AudioContext timeline, playback starts as soon as
    // the first batch decodes (~1.7s to first audio on the live wire).
    const reader = res.body.getReader();
    let aborted = false;
    let ctx = null;
    const abort = () => {
      aborted = true;
      try { reader.cancel(); } catch { /* closed */ }
      try { if (ctx) ctx.close(); } catch { /* noop */ }
      ctx = null;
    };
    session = { abort };

    try {
      let header = null;
      let headerBuf = [];
      let buf = new Uint8Array(0);       // unprocessed bytes (frame-aligned tail rides)
      let nextTime = 0;                  // audio-clock position scheduled so far
      const FBBYTES = () => header.channels * 2;   // PCM16 frame bytes (mono=2)

      const ensureCtx = () => {
        if (!ctx) {
          ctx = new (window.AudioContext || window.webkitAudioContext)({ sampleRate: header.sampleRate });
          if (ctx.state === 'suspended') ctx.resume();
          nextTime = ctx.currentTime + 0.08;
        }
        return ctx;
      };

      const scheduleBuffer = (buffer) => {
        const c = ensureCtx();
        const src = c.createBufferSource();
        src.buffer = buffer;
        src.connect(c.destination);
        if (nextTime < c.currentTime + 0.02) nextTime = c.currentTime + 0.02;
        if (onStart && nextTime > c.currentTime) { try { onStart(); } catch { /* ui only */ } onStart = null; }
        src.start(nextTime);
        nextTime += buffer.duration;
      };

      // Decode the first `frames` frames of bytes as contiguous PCM and
      // schedule in ~120ms buffers. Returns BYTES consumed (frame multiple).
      const schedulePcm = (bytes, frames) => {
        const c = ensureCtx();
        const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
        const fb = FBBYTES();
        const batchFrames = Math.max(1, Math.round(c.sampleRate * 0.12));
        for (let off = 0; off < frames; off += batchFrames) {
          const n = Math.min(batchFrames, frames - off);
          const buffer = c.createBuffer(header.channels, n, c.sampleRate);
          for (let ch = 0; ch < header.channels; ch++) {
            const out = buffer.getChannelData(ch);
            for (let f = 0; f < n; f++) out[f] = dv.getInt16((off + f) * fb + ch * 2, true) / 32768;
          }
          scheduleBuffer(buffer);
        }
        return frames * fb;
      };

      while (!aborted) {
        const { done, value } = await reader.read();
        if (done) break;
        if (!header) {
          headerBuf.push(value);
          const merged = concatBytes(headerBuf);
          header = parseRiffHeader(merged);
          if (!header) { if (merged.length > 8192) throw new Error('Unsupported audio stream (no RIFF header)'); continue; }
          buf = merged.slice(header.dataOffset);
          headerBuf = null;
        } else {
          buf = concatBytes([buf, value]);
        }
        const fb = FBBYTES();
        const frames = buf.length / fb | 0;
        if (frames > 0) {
          const consumed = schedulePcm(buf, frames);
          buf = buf.slice(consumed);     // sub-frame remainder, if any
        }
      }
      if (!aborted && header) {
        const frames = buf.length / FBBYTES() | 0;
        if (frames > 0) schedulePcm(buf, frames);
        if (ctx) {
          const waitMs = Math.max(0, (nextTime - ctx.currentTime) * 1000) + 120;
          await new Promise((r) => setTimeout(r, waitMs));
        }
      }
      if (!aborted) onDone();
    } catch (e) {
      if (!aborted) onDone();
      if (aborted || (e instanceof DOMException && e.name === 'AbortError')) return;
      throw e;
    } finally {
      try { if (ctx) ctx.close(); } catch { /* noop */ }
      ctx = null;
      if (session && session.abort === abort) session = null;
    }
  }

  function concatBytes(parts) {
    const total = parts.reduce((n, p) => n + p.length, 0);
    const out = new Uint8Array(total);
    let o = 0;
    for (const p of parts) { out.set(p, o); o += p.length; }
    return out;
  }

  // Fetches and PLAYS-AS-STREAMING the answer audio. Toggling: calling again
  // with the same id stops playback instead.
  async function toggleSpeaking(messageId, text) {
    if (speakingMessageId.value === messageId || ttsLoadingId.value === messageId) { stopSpeaking(); return; }
    if (ttsLoadingId.value !== null) return;             // a stream is being prepared — ignore
    if (speakingMessageId.value !== null) stopSpeaking();
    const clean = toSpeechText(text);
    if (!clean) return;
    ttsLoadingId.value = messageId;                      // spinner on THIS button
    try {
      const res = await fetch('/api/speech/speech', {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ text: clean }),
      });
      if (!res.ok) {
        let msg = 'Read-aloud failed';
        try { msg = (await res.json())?.error || msg; } catch { /* opaque */ }
        throw new Error(msg);
      }
      await playStream(res, () => {
        if (speakingMessageId.value === messageId) speakingMessageId.value = null;
        session = null;
      }, () => {
        // first audio scheduled — hand the button from spinner to stop glyph
        if (ttsLoadingId.value === messageId) ttsLoadingId.value = null;
        speakingMessageId.value = messageId;
      });
    } catch (e) {
      if (speakingMessageId.value === messageId) speakingMessageId.value = null;
      if (!(e instanceof DOMException && e.name === 'NotSupportedError') && e.name !== 'AbortError') throw e;
    } finally {
      if (ttsLoadingId.value === messageId) ttsLoadingId.value = null;
    }
  }

  onBeforeUnmount(() => { stopSpeaking(); });

  return {
    speakingMessageId, ttsLoadingId,
    toggleSpeaking, stopSpeaking,
  };
}
