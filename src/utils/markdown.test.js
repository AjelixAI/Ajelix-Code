// XSS gating for the NEW rendering pipeline (vue-stream-markdown).
//
// The old renderMarkdown funnel (v-html → DOMPurify) is retired;
// model prose now renders through the library's Comark parser, whose
// security plugin removes unsafe attributes and enforces a URL protocol
// allowlist (node_modules/@stream-markdown/core — 'removing unsafe
// attribute', allowedProtocols). These tests pin that contract so a library
// upgrade that regresses hardening fails loud BEFORE reaching the DOM.
//
// Rendering here is jsdom + real <Markdown> mount (SSR skips the render
// body), so assertions run against actual DOM output.
// @vitest-environment jsdom
import { describe, it, expect } from 'vitest';
import { mount } from '@vue/test-utils';
import { Markdown } from 'vue-stream-markdown';
import { smComponents, smHardenOptions, smExtensions } from './smConfig.js';
import 'vue-stream-markdown/index.css';

const MOUNT = async (content) => {
  const w = mount(Markdown, { props: { content, mode: 'static', extensions: smExtensions, components: smComponents, hardenOptions: smHardenOptions } });
  // first render is async (lazy chunks) — poll for settle
  for (let i = 0; i < 50 && !w.text(); i++) {
    await new Promise(r => setTimeout(r, 20));
  }
  return w;
};

describe('vue-stream-markdown hardening (XSS gating)', () => {
  it('removes inline event handlers (onerror) from raw HTML', async () => {
    const w = await MOUNT('<img src=x onerror="alert(1)">');
    expect(w.html().toLowerCase()).not.toContain('onerror');
  });

  it('does not execute or emit script tags', async () => {
    const w = await MOUNT('<script>alert(1)</script>');
    expect(w.html().toLowerCase()).not.toContain('<script');
    expect(w.text()).not.toContain('alert(1)');
  });

  it('blocks javascript: link URIs (protocol allowlist)', async () => {
    const w = await MOUNT('[link](javascript:alert(1))');
    const html = w.html();
    // Either the anchor is dropped, its href stripped, or the protocol is
    // sanitized — NEVER a clickable javascript: URI.
    const hrefs = [...html.matchAll(/href="([^"]*)"/g)].map(m => m[1]);
    for (const h of hrefs) expect(h.toLowerCase()).not.toContain('javascript:');
  });

  it('does not emit iframe/object/embed elements', async () => {
    for (const tag of ['iframe', 'object', 'embed']) {
      const w = await MOUNT(`<${tag} src="//evil"></${tag}>`);
      expect(w.html().toLowerCase()).not.toContain(`<${tag}`);
    }
  });

  it('KEEPS benign markdown (links, code, tables, images)', async () => {
    const w = await MOUNT('[site](https://x.y)\n\n```js\ncode()\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n![alt](https://x/img.png)');
    expect(w.html()).toContain('href="https://x.y');
    expect(w.text()).toContain('code()');
    expect(w.find('table').exists()).toBe(true);
    expect(w.find('img').exists()).toBe(true);
  });
});
  // ── filename autolink defusal (the '.md is Moldova's TLD' bug) ──
  it('defuses bare prose filenames into code spans (no phantom links)', async () => {
    const d = (await import('./markdown.js')).defuseFilenameAutolinks;
    expect(d('contains @PLAYBOOK.md — next')).toContain('`PLAYBOOK.md`');
    expect(d('see report.md. Also notes.md, data.csv.')).toContain('`report.md`');
    // URLs untouched (path segments stay linkable)
    expect(d('visit https://example.com/file.md directly')).toBe('visit https://example.com/file.md directly');
    // protected segments untouched
    expect(d('`x.md` and [a](b.md)')).toBe('`x.md` and [a](b.md)');
    expect(d('"file.md" quoted')).toContain('"file.md"');
  });

describe('wrapWorkspacePaths: file mentions become clickable pills', () => {
  const w = async () => (await import('./markdown.js')).wrapWorkspacePaths;

  it('wraps /mnt absolute paths (tool result shape)', async () => {
    const f = await w();
    const out = f('Saved to /mnt/workspace/images/logo.png for you.');
    expect(out).toContain('<file-pill path="/mnt/workspace/images/logo.png"');
    expect(out).toContain('>logo.png</file-pill>');
  });

  it('wraps workspace-relative paths (images/logo.png, data/results.csv)', async () => {
    const f = await w();
    const out = f('The updated version at images/futuristic-cityscape-with-logo.png is ready, data in data/results.csv.');
    expect(out).toContain('<file-pill path="images/futuristic-cityscape-with-logo.png"');
    expect(out).toContain('<file-pill path="data/results.csv"');
  });

  it('wraps defused backticked bare filenames (post-defuse pipeline order)', async () => {
    const f = await w();
    const out = f('Wrote `index.html` and saved notes.md.');
    expect(out).toContain('<file-pill path="index.html"');
    expect(out).toContain('<file-pill path="notes.md"');
  });

  it('converts a workspace-path markdown LINK to a pill (no external-link affordance)', async () => {
    const f = await w();
    // the model wraps generated files in markdown links; left as anchors they
    // render the external-link affordance + 'Open external link?' confirm
    const out = f('Done — [random_sales_data.xlsx](/mnt/workspace/random_sales_data.xlsx) ready.');
    expect(out).toContain('<file-pill path="/mnt/workspace/random_sales_data.xlsx"');
    expect(out).toContain('>random_sales_data.xlsx</file-pill>');
    expect(out).not.toContain('](');
  });

  it('preserves the full workspace path and label when the target contains spaces', async () => {
    const f = await w();
    const out = f('Review done — [VAT review - Invoice IEFPPSI015290.pdf ](/mnt/workspace/VAT review - Invoice IEFPPSI015290.pdf)');

    expect(out).toContain('<file-pill path="/mnt/workspace/VAT review - Invoice IEFPPSI015290.pdf"');
    expect(out).toContain('>VAT review - Invoice IEFPPSI015290.pdf</file-pill>');
    expect(out).not.toContain('](');
    expect(out).not.toContain('>VAT</file-pill>');
  });

  it('preserves workspace paths with spaces and parentheses', async () => {
    const f = await w();
    const out = f('[gadaPārskats -(viss).pdf](/mnt/workspace/chat-attachments/gadaPārskats -(viss).pdf)');

    expect(out).toContain('<file-pill path="/mnt/workspace/chat-attachments/gadaPārskats -(viss).pdf"');
    expect(out).toContain('>gadaPārskats -(viss).pdf</file-pill>');
    expect(out).not.toContain('](');
  });

  // The extension gate belonged to the RELATIVE branch (it stops prose from
  // being claimed). An /mnt/… path is unambiguous by construction, so gating
  // it on a known extension left sandbox files as real anchors — clicking one
  // raised "Open external link?" for a file that never leaves the sandbox.
  it('pills /mnt paths with extensions the catalog does not know', async () => {
    const f = await w();
    const out = f('Created [large-file-2gb.bin](/mnt/workspace/large-file-2gb.bin) ok.');
    expect(out).toContain('<file-pill path="/mnt/workspace/large-file-2gb.bin"');
    expect(out).not.toContain('](');
  });

  it('pills /mnt paths with no extension at all', async () => {
    const f = await w();
    const out = f('Wrote [output](/mnt/workspace/output) here.');
    expect(out).toContain('<file-pill path="/mnt/workspace/output"');
    expect(out).not.toContain('](');
  });

  it('converts workspace-relative markdown links to pills, keeps the link label', async () => {
    const f = await w();
    const out = f('[the deck](slides/overview.pptx) is updated.');
    expect(out).toContain('<file-pill path="slides/overview.pptx"');
    expect(out).toContain('>the deck</file-pill>');
  });

  it('does NOT pill links with remote or compound targets', async () => {
    const f = await w();
    // absolute URL target — remote link stays a link
    expect(f('[docs](https://example.com/report.md)')).toBe('[docs](https://example.com/report.md)');
    // scheme-relative target — remote, stays
    expect(f('[docs](//host/report.md)')).toBe('[docs](//host/report.md)');
    // URL with a workspace path only in the query — stays a link
    expect(f('[open](/api/storage/download?path=/mnt/workspace/x.csv)'))
      .toBe('[open](/api/storage/download?path=/mnt/workspace/x.csv)');
    // relative link to a non-file route — stays
    expect(f('[go](projects/list)')).toBe('[go](projects/list)');
  });

  it('does NOT pill URLs, code snippets, commands, or link targets', async () => {
    const f = await w();
    // URL path tails stay links
    expect(f('See https://example.com/docs/report.md for details.')).toBe('See https://example.com/docs/report.md for details.');
    // code span that is not a bare filename stays code
    expect(f('Run `npm run build` now.')).toBe('Run `npm run build` now.');
    // a backticked BARE filename IS a pill (shape 3 — it names a workspace file)
    expect(f('`x.md`')).toContain('<file-pill path="x.md"');
  });
});

describe('wrapWorkspacePaths: folders with spaces', () => {
  // Reported 2026-11-09: a path inside a folder with a space rendered HALF as a
  // pill and half as a link, and clicking it offered "Open external link?".
  // The path charset had no space, so the matcher split the path — and in a
  // markdown link it pill'd the LABEL while leaving the TARGET an anchor.
  const w = async () => (await import('./markdown.js')).wrapWorkspacePaths;

  it('pill the whole absolute path, not one fragment per word', async () => {
    const f = await w();
    const out = f('See /mnt/workspace/My Folder/notes.md here.');
    expect(out).toContain('<file-pill path="/mnt/workspace/My Folder/notes.md"');
    // The old bug produced a second pill for the tail.
    expect(out.match(/<file-pill/g)).toHaveLength(1);
  });

  it('claim a markdown link whose TARGET has a space (no external-link prompt)', async () => {
    const f = await w();
    const out = f('See [notes.md](My Folder/notes.md) for details.');
    expect(out).toContain('<file-pill path="My Folder/notes.md"');
    // An anchor would make the app ask about opening an external link.
    expect(out).not.toContain('](');
    expect(out).not.toContain('[');
  });

  it('claim a backticked path with a space', async () => {
    const f = await w();
    const out = f('See `My Folder/notes.md` here.');
    expect(out).toContain('<file-pill path="My Folder/notes.md"');
  });

  it('does NOT swallow ordinary prose words into a relative pill', async () => {
    const f = await w();
    const out = f('please read the notes.md file');
    expect(out).toContain('<file-pill path="notes.md"');
    expect(out).not.toContain('the notes.md');
  });

  it('leaves extensionless absolute paths working', async () => {
    const f = await w();
    const out = f('See /mnt/workspace/Makefile here.');
    expect(out).toContain('<file-pill path="/mnt/workspace/Makefile"');
  });

  it('never pills inside a URL query', async () => {
    const f = await w();
    const out = f('see https://host/?path=/mnt/workspace/x.csv now');
    expect(out).not.toContain('<file-pill');
  });
});

describe('wrapWorkspacePaths: security hardening (audit round)', () => {
  const w = async () => (await import('./markdown.js')).wrapWorkspacePaths;

  it('does NOT throw on bare % paths (render DoS)', async () => {
    const f = await w();
    expect(() => f('at /mnt/workspace/Q3%sales.csv done')).not.toThrow();
    expect(f('at /mnt/workspace/Q3%sales.csv done')).toContain('Q3%sales.csv');
  });

  it('escapes decoded markup in pill labels (no raw HTML injection)', async () => {
    const f = await w();
    const out = f('at /mnt/workspace/%3Cimg%20src=x%3E.png end');
    expect(out).toContain('&lt;img src=x&gt;.png');
    expect(out).not.toMatch(/<img\s/i);
  });

  it('does not pill inside URLs carrying workspace paths in the query', async () => {
    const f = await w();
    expect(f('see https://example.com/?path=/mnt/workspace/report.csv now'))
      .toBe('see https://example.com/?path=/mnt/workspace/report.csv now');
  });

  it('never nests pills (single-pass combined matcher)', async () => {
    const f = await w();
    const out = f('at /mnt/workspace/Q3%sales.csv and data/z.csv end');
    // one opening pill per matched path — no pill inside a pill's attrs
    expect(out.match(/<file-pill /g)).toHaveLength(2);
    expect(out.match(/<\/file-pill>/g)).toHaveLength(2);
  });
});

// ── Sandbox-path leakage (reported 2026-11-07) ─────────────────────────────
//
// An agent message showed `- **Location:** /mnt/workspace/ajelix-ai-web/`
// verbatim in the chat bubble. Two holes in wrapWorkspacePaths let it through:
// a backticked ABSOLUTE path failed the extension-anchored file pattern and
// was returned untouched, and a DIRECTORY produced an empty pill label because
// base() split a trailing slash into an empty segment.
//
// The invariant these pin: the string "/mnt/" never reaches the user.
describe('workspace path leakage', () => {
  const w = () => import('./markdown.js').then(m => m.wrapWorkspacePaths);

  it('pills a backticked absolute file path', async () => {
    const f = await w();
    const out = f('Manifest: `/mnt/workspace/app/manifest.json`');
    expect(out).toContain('<file-pill path="/mnt/workspace/app/manifest.json"');
    expect(out).toContain('>manifest.json</file-pill>');
  });

  it('renders a backticked absolute directory as a clean name, not a raw path', async () => {
    const f = await w();
    const out = f('- **Location:** `/mnt/workspace/ajelix-ai-web/`');
    expect(out).not.toContain('/mnt/');
    expect(out).toBe('- **Location:** `ajelix-ai-web/`');
  });

  it('renders a prose absolute directory as a clean name, never an empty pill', async () => {
    const f = await w();
    const out = f('- **Location:** /mnt/workspace/ajelix-ai-web/');
    expect(out).not.toContain('/mnt/');
    expect(out).not.toContain('<file-pill');
    expect(out).toContain('ajelix-ai-web/');
  });

  it('leaves genuine non-file backticks alone', async () => {
    const f = await w();
    // A command that happens to mention /mnt/ must stay code, un-pilled.
    expect(f('Run `bash ls /mnt/` first')).toBe('Run `bash ls /mnt/` first');
    expect(f('Code: `console.log(x)`')).toBe('Code: `console.log(x)`');
  });

  it('forDisplay — the one seam — removes the sandbox prefix from every shape', async () => {
    const { forDisplay } = await import('./markdown.js');
    const src = [
      '- **Location:** `/mnt/workspace/ajelix-ai-web/`',
      'Manifest: `/mnt/workspace/ajelix-ai-web/manifest.json`',
      'See /mnt/workspace/report.xlsx',
    ].join('\n');
    expect(forDisplay(src).text).not.toContain('/mnt/');
  });
});
