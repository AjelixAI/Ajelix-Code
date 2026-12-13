// PCM tap for dictation.
//
// Served as a REAL same-origin script rather than built from a Blob URL. The
// app's CSP is `script-src 'self' 'unsafe-inline'`, so a `blob:` worklet was
// rejected outright:
//
//   Failed to load worklet module script: blob:http://tauri.localhost/…
//   (a dependency or cross-origin script failed to load)
//
// Relaxing CSP to `script-src blob:` would re-open a script-injection surface
// for a feature that does not need it. Emitting this file instead keeps the
// policy as it is.
//
// 3:1 decimation 48k → 16k with a 4-tap moving-average pre-filter: the wire
// format is 16 kHz mono PCM16, and a naive drop-every-third-sample aliases
// badly on speech.
class PcmTap extends AudioWorkletProcessor {
  constructor() {
    super();
    this._dec = 3;
    this._buf = [];
    this._avg = new Float32Array(4);
    this._ai = 0;
  }

  process(inputs) {
    const ch = inputs[0] && inputs[0][0];
    if (!ch) return true;
    for (let i = 0; i < ch.length; i++) {
      this._avg[this._ai] = ch[i];
      this._ai = (this._ai + 1) & 3;
      let s = 0;
      for (let j = 0; j < 4; j++) s += this._avg[j];
      s /= 4;
      this._buf.push(s);
      if (this._buf.length === this._dec) {
        this.port.postMessage(this._buf[this._dec - 1], []);
        this._buf = [];
      }
    }
    return true;
  }
}

registerProcessor('pcm-tap', PcmTap);
