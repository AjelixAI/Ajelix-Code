// useRealtimeSpeech — transcript painting.
//
// The composable supports two STT dialects:
//   • INTERIM dialect (our bridge): the provider streams
//     `…transcription.delta` hypotheses, then one `…transcription.completed`.
//   • FINALS-ONLY dialect: nothing until the final `completed`.
//
// The type-on reveal (`startTailReveal`) exists for the second case — with no
// interims, the user would otherwise see nothing until the turn ends.
//
// It ran UNCONDITIONALLY. On the interim dialect that meant: the text streams
// in live, then `completed` resets liveText to '' and retypes the same words —
// the "streams, rewrites, streams again" flicker reported from live use.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';

// ── transport doubles ──────────────────────────────────────────────────────
let socket;
class FakeWebSocket {
  static OPEN = 1;
  constructor(url) {
    this.url = url;
    this.readyState = 0;
    this.sent = [];
    socket = this;
    setTimeout(() => { this.readyState = 1; this.onopen?.(); }, 0);
  }
  send(d) { this.sent.push(d); }
  close() { this.readyState = 3; }
  // test helper
  emit(obj) { this.onmessage?.({ data: JSON.stringify(obj) }); }
}

let mod;

beforeEach(async () => {
  vi.resetModules();
  vi.stubGlobal('WebSocket', FakeWebSocket);
  vi.stubGlobal('fetch', () => Promise.resolve({ ok: true, json: () => Promise.resolve({}) }));
  // The composable dials a worklet + getUserMedia before opening the socket;
  // stub just enough that startListening resolves.
  vi.stubGlobal('navigator', { mediaDevices: { getUserMedia: () => Promise.resolve({ getTracks: () => [] }) } });
  // startListening gates on AudioWorkletNode (absent in happy-dom).
  vi.stubGlobal('AudioWorkletNode', class {
    constructor() { this.port = { postMessage() {}, onmessage: null }; }
    connect() {} disconnect() {}
  });
  vi.stubGlobal('AudioContext', class {
    constructor() { this.sampleRate = 16000; this.state = 'running'; this.destination = {}; }
    audioWorklet = { addModule: () => Promise.resolve() };
    createMediaStreamSource() { return { connect() {}, disconnect() {} }; }
    createScriptProcessor() { return { connect() {}, disconnect() {}, onaudioprocess: null }; }
    close() { return Promise.resolve(); }
  });
  mod = await import('../composables/useRealtimeSpeech.js');
});

afterEach(() => { vi.unstubAllGlobals(); });

const DELTA = 'conversation.item.input_audio_transcription.delta';
const DONE = 'conversation.item.input_audio_transcription.completed';

/** Start a session and return the live reactive refs. */
async function start() {
  const rts = mod.useRealtimeSpeech();
  await rts.startListening();
  await new Promise(r => setTimeout(r, 10));   // let the fake socket open
  return rts;
}

describe('realtime transcript painting', () => {
  it('does NOT replay a turn that already streamed as interims', async () => {
    const rts = await start();

    socket.emit({ type: DELTA, transcript: 'hello wor' });
    expect(rts.liveText.value).toBe('hello wor');

    socket.emit({ type: DELTA, transcript: 'hello world' });
    expect(rts.liveText.value).toBe('hello world');

    // The final arrives. Previously liveText was blanked and retyped, so the
    // composer showed the words twice. It must settle on the final text.
    socket.emit({ type: DONE, transcript: 'Hello world.' });
    expect(rts.liveText.value).toBe('Hello world.');

    // …and it must NOT drift afterwards (a reveal timer would keep mutating it).
    const settled = rts.liveText.value;
    await new Promise(r => setTimeout(r, 120));
    expect(rts.liveText.value).toBe(settled);
  });

  it('still reveals a finals-only turn (no interims arrived)', async () => {
    const rts = await start();

    // No delta events at all — the first paint must come from the reveal.
    socket.emit({ type: DONE, transcript: 'Finals only turn.' });
    // The reveal starts empty and types forward; give it a moment to begin.
    await new Promise(r => setTimeout(r, 60));
    const partialPaint = rts.liveText.value;
    expect(partialPaint.length).toBeGreaterThan(0);
    expect('Finals only turn.'.startsWith(partialPaint)).toBe(true);
  });

  it('a new turn re-arms interim detection', async () => {
    const rts = await start();

    // Turn 1: interims → no reveal.
    socket.emit({ type: DELTA, transcript: 'first' });
    socket.emit({ type: DONE, transcript: 'first' });
    expect(rts.liveText.value).toBe('first');

    // Turn 2: speech starts, and this turn is finals-only.
    socket.emit({ type: 'input_audio_buffer.speech_started' });
    socket.emit({ type: DONE, transcript: 'second turn' });

    await new Promise(r => setTimeout(r, 60));
    const paint = rts.liveText.value;
    // The reveal is running (partial prefix), proving the flag reset — and it
    // paints on top of turn 1, which must NOT be lost.
    expect(paint.startsWith('first ')).toBe(true);
    expect(('first second turn').startsWith(paint)).toBe(true);
  });

  // ── multi-turn accumulation ─────────────────────────────────────────────
  // liveText is the WHOLE session transcript. It used to hold only the newest
  // turn, so the composer's `baseline + liveText` composition dropped every
  // earlier utterance the moment a second turn arrived — reported live as
  // "it rewrites the entire message".

  it('keeps every earlier turn when a second turn commits', async () => {
    const rts = await start();

    socket.emit({ type: DELTA, transcript: 'hello' });
    socket.emit({ type: DONE, transcript: 'hello' });
    expect(rts.liveText.value).toBe('hello');

    socket.emit({ type: 'input_audio_buffer.speech_started' });
    socket.emit({ type: DELTA, transcript: 'world' });
    socket.emit({ type: DONE, transcript: 'world' });

    expect(rts.liveText.value).toBe('hello world');
  });

  it('paints an interim on top of the committed turns', async () => {
    const rts = await start();

    socket.emit({ type: DELTA, transcript: 'first part' });
    socket.emit({ type: DONE, transcript: 'first part' });

    // Second turn in progress: the interim is only THIS turn's hypothesis.
    socket.emit({ type: 'input_audio_buffer.speech_started' });
    socket.emit({ type: DELTA, transcript: 'second' });

    expect(rts.liveText.value).toBe('first part second');
  });

  it('stopListening returns the whole dictation, not the last turn', async () => {
    const rts = await start();

    socket.emit({ type: DELTA, transcript: 'one' });
    socket.emit({ type: DONE, transcript: 'one' });
    socket.emit({ type: 'input_audio_buffer.speech_started' });
    socket.emit({ type: DELTA, transcript: 'two' });
    socket.emit({ type: DONE, transcript: 'two' });

    const full = await rts.stopListening();
    expect(full).toBe('one two');
  });
});
