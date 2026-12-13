// useRealtimeSpeech — real-time dictation over the platform realtime bridge
// (WS /api/speech/realtime, OpenAI realtime protocol).
//
// ARCHITECTURE (thin client, by design): voice-activity detection lives on
// the SERVER (bridge-side VAD). The client is one dumb pipe:
//   mic → AudioWorklet tap (16k mono PCM16) → ~100ms frames →
//   `input_audio_buffer.append` (base64) — continuously, for the whole
//   session. The bridge gates silence and endpoints turns; the provider
//   answers `transcription.delta` (live partials) and `.completed` (finals).
// The only client-side "machinery" is the mandatory capture plumbing: a
// 32-sample tap + 3:1 decimation (48k→16k) and base64 framing per the
// OpenAI realtime wire format.
import { ref, onBeforeUnmount } from 'vue';


export function useRealtimeSpeech() {
  // ── public state (same shapes the composer/equalizer consume) ──
  const listening = ref(false);
  const connecting = ref(false);
  const failing = ref(null);          // fatal transport problems (composer toasts)
  const liveText = ref('');
  const committed = ref('');          // finalized turns (from .completed)
  const partial = ref('');            // live hypothesis (.partial interim)
  // True once the provider has painted ANY interim for the current turn. The
  // type-on reveal exists for finals-only dialects; when interims arrive the
  // user has ALREADY watched the text stream in, so replaying it is the
  // "streams, rewrites, streams again" flicker.
  let sawInterim = false;
  const vadSpeaking = ref(false);     // server VAD says the user is talking
  const micStream = ref(null);        // raw MediaStream — consumed by the visualizer (AVMedia)

  // ── internals ──
  let ws = null;
  let unlistenSpeech = null;      // desktop event listener teardown
  let stream = null;                  // getUserMedia handle
  let audioCtx = null;
  let workletNode = null, micSrc = null;
  let pcmPending = [];                // decimated samples awaiting flush
  let flushTimer = null;

  // MODEL-FREE dial: the BFF stamps the configured STT model server-side
  // (Speech:RealtimeModel) — the browser never knows which model serves a
  // session, and cannot influence it even by crafting ?model= manually.
  // The mic socket lives in RUST, not the renderer.
  //
  // The platform wants a Bearer header on the WebSocket upgrade and a browser
  // cannot set one — that is why chat routes through a BFF. The desktop has no
  // BFF, so this composable now drives Tauri commands and receives
  // `speech-event` from the host instead of opening a socket itself.
  const isDesktop = () => typeof window !== 'undefined' && !!window.__TAURI_INTERNALS__;

  /// Browser-only fallback dial. The desktop never reaches this: the host owns
  /// the socket because the platform requires a Bearer header on the upgrade.
  function wsUrl() {
    const proto = location.protocol === 'https:' ? 'wss' : 'ws';
    return `${proto}://${location.host}/api/speech/realtime`;
  }


  function b64FromInt16(i16) {
    // base64 of little-endian PCM16 — the wire format for input_audio_buffer.append
    const bytes = new Uint8Array(i16.buffer, i16.byteOffset, i16.byteLength);
    let bin = '';
    const STEP = 0x8000;
    for (let i = 0; i < bytes.length; i += STEP) {
      bin += String.fromCharCode.apply(null, bytes.subarray(i, i + STEP));
    }
    return btoa(bin);
  }

  // ── type-on reveal (finals-only dialects) ──
  // The provider commits a full turn at once; painting it per-character at
  // ~22ms/char reads as live streaming while remaining literally the real
  // transcript (no invented words). Canceled by cleanup/stop.
  //
  // The reveal paints the NEWEST turn on top of the turns already committed,
  // so the composer's `baseline + liveText` never loses an earlier utterance.
  let typeTimer = null;
  let revealIdx = 0;
  let revealText = '';
  let revealPrior = '';
  function startTailReveal(prior, text) {
    revealPrior = prior;
    revealText = text;
    revealIdx = 0;
    liveText.value = prior;
    if (typeTimer) { clearInterval(typeTimer); typeTimer = null; }
    typeTimer = setInterval(() => {
      if (revealIdx < revealText.length) {
        revealIdx++;
        liveText.value = joinTurns(revealPrior, revealText.slice(0, revealIdx));
      } else {
        clearInterval(typeTimer); typeTimer = null;
      }
    }, 22);
  }

  // Two transcript fragments as one line — no doubled space when either is
  // empty.
  function joinTurns(head, tail) {
    if (!head) return tail;
    if (!tail) return head;
    return head + ' ' + tail;
  }

  function appendDeduped(base, said) {
    if (!base) return said;
    const tailWords = base.split(/\s+/).filter(Boolean);
    const words = said.split(/\s+/).filter(Boolean);
    let k = Math.min(tailWords.length, words.length);
    while (k > 0) {
      const tail = tailWords.slice(-k).join(' ').toLowerCase();
      const head = words.slice(0, k).join(' ').toLowerCase();
      if (tail === head) { words.splice(0, k); break; }
      k--;
    }
    return words.length ? (base + ' ' + words.join(' ')) : base;
  }

  function handleProviderMessage(msg) {
      // Dialect (verified against the live wire — parakeet bridge emits
      // server-VAD events + .partial interims + .completed finals):
      switch (msg.type) {
        case 'input_audio_buffer.speech_started':
          sawInterim = false;   // a new turn: interims may or may not arrive
          vadSpeaking.value = true;                   // server VAD: utterance began
          break;
        case 'input_audio_buffer.speech_stopped':
          vadSpeaking.value = false;
          break;
        case 'conversation.item.input_audio_transcription.delta':
          // INTERIM hypothesis → true live paint. Wire (captured live):
          // { type, transcript, audio_ms } — text rides in `transcript`
          // (`delta`/`partial` accepted as fallbacks for other dialects).
          partial.value = typeof msg.transcript === 'string' ? msg.transcript
            : typeof msg.delta === 'string' ? msg.delta
            : (typeof msg.partial === 'string' ? msg.partial : '');
          if (partial.value) {
            // liveText is the WHOLE session transcript — earlier turns stay.
            liveText.value = joinTurns(committed.value, partial.value);
            sawInterim = true;
          }
          break;
        case 'conversation.item.input_audio_transcription.completed':
          // FINAL turn → committed history.
          //
          // liveText is the WHOLE session transcript, not this turn alone. It
          // used to hold only the newest turn, so the composer's
          // `baseline + liveText` composition DROPPED every earlier utterance
          // the moment a second turn arrived — the "it rewrites the entire
          // message" report. Multi-turn dictation is the normal case (you
          // pause, then keep talking), so the earlier turns must survive.
          if (typeof msg.transcript === 'string' && msg.transcript.trim()) {
            const said = msg.transcript.trim();
            committed.value = appendDeduped(committed.value, said);
            partial.value = '';
            if (sawInterim) {
              // Interims already painted this turn — settle on the FINAL text
              // (hypotheses may differ) without replaying it.
              liveText.value = committed.value;
            } else {
              // Finals-only dialect: nothing was painted, so the type-on
              // reveal is the only thing the user sees. It paints on top of
              // the turns already committed.
              const prior = committed.value.endsWith(said)
                ? committed.value.slice(0, committed.value.length - said.length).trimEnd()
                : '';
              startTailReveal(prior, said);
            }
            sawInterim = false;   // next turn starts fresh
          }
          break;
        case 'error':
          if (msg.error?.message) console.warn('realtime STT:', msg.error.message);
          break;
        default:
          break;                                     // tolerate extras
      }
  }

  /// Open dictation. Desktop: the socket lives in Rust (the platform requires a
  /// Bearer header on the upgrade, which a browser cannot set). Browser: the
  /// original WebSocket.
  async function openSocket() {
    if (isDesktop()) {
      const { invoke } = await import('@tauri-apps/api/core');
      const { listen } = await import('@tauri-apps/api/event');
      if (unlistenSpeech) { unlistenSpeech(); unlistenSpeech = null; }
      unlistenSpeech = await listen('speech-event', ({ payload }) => {
        // The host forwards provider events; the reducer below is unchanged, so
        // transcript rules (interims, dedupe, multi-turn) apply identically.
        switch (payload?.kind) {
          case 'speech_started': handleProviderMessage({ type: 'input_audio_buffer.speech_started' }); break;
          case 'speech_stopped': handleProviderMessage({ type: 'input_audio_buffer.speech_stopped' }); break;
          case 'delta': handleProviderMessage({ type: 'conversation.item.input_audio_transcription.delta', transcript: payload.text }); break;
          case 'final': handleProviderMessage({ type: 'conversation.item.input_audio_transcription.completed', transcript: payload.text }); break;
          case 'closed':
            if (listening.value) {
              listening.value = false;
              failing.value = payload.reason || 'Speech stream disconnected — try again.';
              void cleanup();
            }
            break;
          default: break;
        }
      });
      await invoke('speech_start');
      return { native: true };
    }

    const sock = new WebSocket(wsUrl());
    sock.binaryType = 'arraybuffer';
    await new Promise((resolve, reject) => {
      const t = setTimeout(() => { try { sock.close(); } catch { /* already dead */ } reject(new Error('Realtime dial timed out')); }, 8000);
      sock.onopen = () => { clearTimeout(t); resolve(); };
      sock.onerror = () => { clearTimeout(t); try { sock.close(); } catch { /* already dead */ } reject(new Error('Realtime endpoint unreachable')); };
    });
    sock.onmessage = (ev) => {
      if (typeof ev.data !== 'string') return;
      let msg;
      try { msg = JSON.parse(ev.data); } catch { return; }
      handleProviderMessage(msg);
    };
    sock.onclose = () => {
      if (!listening.value) return;
      listening.value = false;
      failing.value = 'Speech stream disconnected — try again.';
      void cleanup();
    };
    return sock;
  }

  // Frames: exact 100ms @16k = 1600 samples, streamed unconditionally —
  // the SERVER gates silence and endpoints turns (VAD server-side).
  const FRAME_SAMPLES = 16000 / 10;

  function flushFrame() {
    const native = isDesktop();
    if (!native && (!ws || ws.readyState !== 1)) return;
    while (pcmPending.length >= FRAME_SAMPLES) {
      const batch = pcmPending.splice(0, FRAME_SAMPLES);
      const i16 = new Int16Array(FRAME_SAMPLES);
      for (let i = 0; i < FRAME_SAMPLES; i++) {
        const v = Math.max(-1, Math.min(1, batch[i]));
        i16[i] = v < 0 ? v * 0x8000 : v * 0x7FFF;
      }
      const audio = b64FromInt16(i16);
      if (native) {
        // Fire-and-forget: a frame that misses is one 100ms slice, and waiting
        // on IPC per frame would stall the mic behind the transcript.
        void import('@tauri-apps/api/core').then(({ invoke }) => invoke('speech_append', { audio }).catch(() => {}));
      } else {
        ws.send(JSON.stringify({ type: 'input_audio_buffer.append', audio }));
      }
    }
  }

  async function startListening() {
    if (listening.value || connecting.value) return null;
    if (!navigator.mediaDevices?.getUserMedia || typeof AudioWorkletNode === 'undefined') {
      throw new Error('Dictation is not supported in this browser.');
    }
    connecting.value = true;
    failing.value = null;
    committed.value = '';
    partial.value = '';
    liveText.value = '';
    try {
      // MIC FIRST (permission prompt is the visible UX step), socket last.
      stream = await navigator.mediaDevices.getUserMedia({
        audio: { echoCancellation: true, noiseSuppression: true, channelCount: 1 },
      });
      micStream.value = stream;

      audioCtx = new (window.AudioContext || window.webkitAudioContext)({ sampleRate: 48000 });
      // Chrome creates the context 'suspended' even inside a user-gesture
      // handler under some load orders — an EXPLICIT resume is mandatory;
      // a suspended context delivers ZERO data (bars frozen at the floor —
      // the exact "equalizer doesn't show live data" report).
      if (audioCtx.state === 'suspended') await audioCtx.resume();
      // A REAL same-origin script, from `public/` so it is copied verbatim and
      // served with a JavaScript MIME type at a stable path.
      //
      // Two failed attempts are worth recording: a blob: URL is refused by the
      // CSP (`script-src 'self' 'unsafe-inline'`), and Vite's `?url` gave a
      // dev-server path that answered as HTML ("MIME type mismatch"). Both
      // looked like speech bugs; neither reached the socket.
      await audioCtx.audioWorklet.addModule('/pcm-tap.worklet.js');
      micSrc = audioCtx.createMediaStreamSource(stream);
      workletNode = new AudioWorkletNode(audioCtx, 'pcm-tap');
      workletNode.port.onmessage = (e) => {
        pcmPending.push(e.data);
        if (pcmPending.length >= FRAME_SAMPLES) flushFrame();
      };
      micSrc.connect(workletNode);

      ws = await openSocket();   // desktop: native session; browser: direct upgrade
      // Request INTERIM transcripts in both mainstream realtime dialects
      // (providers ignore unknown fields; the bridge relays verbatim):
      //   • OpenAI dialect: input_audio_transcription extra fields
      //   • generic WS STT dialect: stream_interim_results on the session
      // Without an explicit interim request the provider defaults to
      // FINALS-ONLY — text appears only at stop (the exact symptom).
      // Desktop already sent session.update from Rust; resending from a
      // non-existent socket would throw.
      if (!isDesktop()) void ws.send(JSON.stringify({
        type: 'session.update',
        session: {
          // Interim-streaming request (both mainstream dialect field names).
          // Deliberately NO model here: the provider already sessions the
          // model the bridge dialed upstream (server-owned routing), and a
          // model name in a WS frame would be browser-visible via DevTools.
          input_audio_transcription: {
            stream: true,
            interim_results: true,
          },
          stream_interim_results: true,
          // client owns NO turn detection — server VAD stays authoritative
          turn_detection: null,
        },
      }));
      flushTimer = setInterval(flushFrame, 100);
      listening.value = true;
      return true;
    } catch (e) {
      await cleanup();
      throw e;
    } finally {
      connecting.value = false;
    }
  }

  async function stopListening() {
    if (!listening.value) return '';
    listening.value = false;
    if (flushTimer) { clearInterval(flushTimer); flushTimer = null; }
    // Flush remaining capture, then a trailing `commit` so the server-side
    // turn closes deterministically (part of the wire protocol, harmless if
    // the bridge's VAD already committed).
    flushFrame();
    if (isDesktop()) {
      void import('@tauri-apps/api/core').then(({ invoke }) => invoke('speech_stop').catch(() => {}));
    } else {
      try { if (ws && ws.readyState === 1) ws.send(JSON.stringify({ type: 'input_audio_buffer.commit' })); } catch { /* gone */ }
    }
    // Bounded wait for the final .completed event (UX first). A trailing turn
    // can land after the last interim, so wait for `committed` to SETTLE
    // rather than for a single change: an earlier version broke out as soon as
    // partial was empty and the reveal finished, which dropped a final that
    // was still in flight.
    const deadline = Date.now() + 2600;
    let lastCommitted = committed.value;
    let quietSince = Date.now();
    while (Date.now() < deadline) {
      await new Promise(r => setTimeout(r, 100));
      if (committed.value !== lastCommitted) {
        lastCommitted = committed.value;
        quietSince = Date.now();          // still receiving: extend
      }
      // Settled: no new final for 400ms and nothing in flight.
      if (Date.now() - quietSince >= 400 && partial.value === '' && typeTimer === null) break;
    }
    while (typeTimer !== null) { await new Promise(r => setTimeout(r, 40)); }
    // The WHOLE session, not the newest turn: `committed` is the accumulated
    // transcript and liveText mirrors it (plus any un-committed interim).
    const final = committed.value || liveText.value;
    await cleanup();
    return final;
  }

  async function cleanup() {
    if (typeTimer) { clearInterval(typeTimer); typeTimer = null; }
    if (flushTimer) { clearInterval(flushTimer); flushTimer = null; }
    try { if (ws && ws.readyState <= 1) ws.close(1000, 'client stop'); } catch { /* gone */ }
    ws = null;
    if (isDesktop()) {
      void import('@tauri-apps/api/core').then(({ invoke }) => invoke('speech_stop').catch(() => {}));
    }
    if (unlistenSpeech) { try { unlistenSpeech(); } catch { /* gone */ } unlistenSpeech = null; }
    try { if (workletNode) workletNode.disconnect(); } catch { /* noop */ }
    workletNode = null;
    try { if (micSrc) micSrc.disconnect(); } catch { /* noop */ }
    micSrc = null;
    if (audioCtx) { try { await audioCtx.close(); } catch { /* closed */ } audioCtx = null; }
    for (const t of (stream ? stream.getTracks() : [])) t.stop();
    stream = null;
    pcmPending = [];
    micStream.value = null;
  }

  onBeforeUnmount(() => { void cleanup(); });

  return {
    listening, connecting, failing, vadSpeaking, liveText, micStream,
    startListening, stopListening,
  };
}
