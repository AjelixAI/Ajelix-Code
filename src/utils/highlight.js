// utils/highlight.js — tiny regex syntax tint for the file preview code view.
// PURE and placeholder-guarded: every pass hides its inserted markup behind
// NUL-index placeholders, so later passes can only match the ESCAPED
// SOURCE text — never the spans earlier passes inserted. (The naive serial
// version matched its own style="color:…" attributes and painted literal
// `<style="color:…">` garbage; the browser's parser recovery made it worse.)
//
// Pass coverage (deliberately minimal — it's a tint, not a tokenizer):
//   html       → attribute=value pairs, then tag names (&lt;… only)
//   json/xml/data → keys, string values, numbers, booleans
//   everything else → comments, strings, common keywords
//
// The placeholder byte is NUL — it cannot occur in any file body. Patterns
// that must not cross a held span are built AT RUNTIME with the NUL byte
// woven into their negated classes (no literal control chars in source —
// keeps `no-control-regex` clean).

const NUL = String.fromCharCode(0);
const STRIP_RE = new RegExp(NUL, 'g');            // strips stray NULs from input
const HOLD_RE = new RegExp(NUL + '(\\d+)' + NUL, 'g');  // NUL index NUL

// After escaping, a source double-quote appears as `&quot;` — but a plain
// `"` is also accepted for parity with the original passes.
const DQ = '(&quot;|")';
// Value class: no quotes, no held-span byte. Runtime-composed.
const NOQ = (extra) => '[^"' + extra + NUL + ']';

export function highlightSource(content, type) {
  const esc = String(content || '')
    .replace(STRIP_RE, '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;');

  const store = [];
  const hold = (html) => NUL + (store.push(html) - 1) + NUL;
  const restore = (s) => s.replace(HOLD_RE, (_, i) => restore(store[i]));

  let out = esc;

  if (type === 'html') {
    // Attributes FIRST (pure source text), then tag names. The tag pass only
    // matches `&lt;`, which inserted spans never contain — order + holds make
    // self-poisoning impossible.
    out = out.replace(new RegExp('([a-zA-Z-]+)=' + DQ + '(' + NOQ('') + '*)' + DQ, 'g'),
      (m, name, q1, val, q2) =>
        hold(`<span style="color:#b45309">${name}</span>=<span style="color:#059669">${q1}${val}${q2}</span>`));
    out = out.replace(/(&lt;\/?)([a-zA-Z][a-zA-Z0-9-]*)/g,
      (m, lt, name) => hold(`${lt}<span style="color:#7c3aed">${name}</span>`));
    return restore(out);
  }

  if (type === 'json' || type === 'xml' || type === 'data') {
    // Quote pair WITH a following colon identifies a KEY; the colon stays in
    // the source so the value passes below can still match `: value`.
    out = out.replace(new RegExp(DQ + '(' + NOQ('') + '{1,60})' + DQ + '(?=\\s*:)', 'g'),
      (m, q1, key, q2) => hold(`<span style="color:#7c3aed">${q1}${key}${q2}</span>`));
    out = out.replace(new RegExp('(:\\s*)' + DQ + '(' + NOQ('') + '{1,80})' + DQ, 'g'),
      (m, colon, q1, val, q2) => hold(`${colon}<span style="color:#059669">${q1}${val}${q2}</span>`));
    out = out.replace(/(:\s*)(-?\d+(?:\.\d+)?(?:e[+-]?\d+)?)/i,
      (m, colon, num) => hold(`${colon}<span style="color:#b45309">${num}</span>`));
    out = out.replace(/(:\s*)(true|false|null)/g,
      (m, colon, word) => hold(`${colon}<span style="color:#2563eb">${word}</span>`));
    return restore(out);
  }

  out = out.replace(/(\/\/[^\n]*|#[^\n]*|\/\*[\s\S]*?\*\/)/g,
    (m) => hold(`<span style="color:#9CA3AF">${m}</span>`));
  // Strings: double-quoted (escaped form + plain form) and single-quoted;
  // each variant excludes the hold byte so spans stay unmatchable.
  out = out.replace(new RegExp(DQ + "([^&\"" + NUL + ']{1,80}?)' + DQ, 'g'),
    (m) => hold(`<span style="color:#059669">${m}</span>`));
  out = out.replace(new RegExp("(')([^&'" + NUL + ']{1,80}?)(\')', 'g'),
    (m) => hold(`<span style="color:#059669">${m}</span>`));
  out = out.replace(/\b(function|const|let|var|return|if|else|for|while|class|import|export|from|def|async|await|new|true|false|null|this)\b/g,
    (m) => hold(`<span style="color:#7c3aed">${m}</span>`));
  return restore(out);
}
