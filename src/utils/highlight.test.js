// Regression tests for the preview code-tint (utils/highlight.js).
// Bug being guarded: serial regex passes used to match their OWN inserted
// markup (style="color:…") and printed literal <style="color:#7c3aed">html
// garbage in the preview code view. The guarded highlighter must never emit
// markup inside inserted spans after the first pass.

import { describe, it, expect } from 'vitest';
import { highlightSource } from './highlight.js';

describe('highlightSource — self-poisoning guard', () => {
  it('html: tag names get ONE span, attributes never match inserted spans', () => {
    const out = highlightSource('<a href="https://x.y">go</a>', 'html');
    // the tag pass must not detect `<span style="...">` as a tag to re-wrap
    expect(out.match(/<span style="color:#7c3aed">a<\/span>/g)).toHaveLength(2); // <a and </a>
    expect(out.match(/<span style="color:#b45309">href<\/span>=<span style="color:#059669">"https:\/\/x.y"<\/span>/g)).toHaveLength(1);
    // no double-nesting: every inserted span closes before the next opens
    expect(out.replace(/<span[^>]*>/g, '<span>').match(/<span>/g)?.length)
      .toBe(out.match(/<\/span>/g)?.length);
  });

  it('html: attribute regex never fires inside inserted spans', () => {
    const out = highlightSource('<div style="color: red" class="x"></div>', 'html');
    // 'style' appears only ONCE as a highlighted attribute — not again inside
    // the spans produced by the first pass
    expect(out.match(/<span style="color:#b45309">style<\/span>/g)).toHaveLength(1);
    expect(out).not.toContain('&lt;span');          // no escaped-tag re-emission
    expect(out).not.toContain('<style');            // the reported garbage form
  });

  it('json: keys, values, numbers, booleans each highlight exactly once', () => {
    const out = highlightSource('{"name": "go", "n": 12, "ok": true}', 'json');
    expect(out.match(/<span style="color:#7c3aed">"name"<\/span>/g)).toHaveLength(1);
    expect(out.match(/<span style="color:#059669">"go"<\/span>/g)).toHaveLength(1);
    expect(out.match(/<span style="color:#b45309">12<\/span>/g)).toHaveLength(1);
    expect(out.match(/<span style="color:#2563eb">true<\/span>/g)).toHaveLength(1);
  });

  it('code: keywords inside strings stay string-tinted (string pass runs first)', () => {
    const out = highlightSource("const s = 'return null';", 'code');
    expect(out.match(/<span style="color:#059669">'return null'<\/span>/g)).toHaveLength(1);
    // 'const' keyword — but the one inside the string literal must NOT be
    // re-wrapped as a keyword span (it is hidden behind a placeholder)
    expect(out.match(/<span style="color:#7c3aed">const<\/span>/g)).toHaveLength(1);
  });

  it('escapes the source before tinting and emits only span-wrapped output', () => {
    const out = highlightSource('<script>alert("<b>")</script>', 'html');
    // source stays ESCAPED (&lt;) even while tag names get tinted
    expect(out.startsWith('&lt;')).toBe(true);
    expect(out).toContain('#7c3aed">script</span>');
    expect(out).not.toContain('<script');           // never live markup
  });

  it('type fallback: plain text gets the generic tint without damage', () => {
    const out = highlightSource('Hello <world> & friends', 'text');
    expect(out).toContain('&lt;world&gt;');
    expect(out).not.toContain('<style');
  });
});
