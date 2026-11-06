// @vitest-environment jsdom
// jsdom only for the clipboard API surface (window.ClipboardItem/navigator);
// the HTML itself is built from the AST and needs no DOM at all.
import { describe, it, expect } from 'vitest';
import { markdownToClipboardHtml, copyRichMessage, copyMessageAsRich } from './richCopy.js';

/**
 * Copy used to write `text/plain` only, so pasting into Word/Docs/email produced
 * raw `##` and `**`. Every other chat product pastes formatted text; the
 * reference tool's clipboard showed `text/plain` + `text/html`.
 *
 * The HTML comes from the SAME parser the page renders with (comark, via
 * @markmend/parser), so the paste cannot drift from the display — and none of
 * the app's render-time chrome exists in the AST to begin with.
 */
describe('markdownToClipboardHtml', () => {
  it('renders headings, bold and inline code as real HTML', async () => {
    const html = await markdownToClipboardHtml('## Introduction\n\nEducation is **important**.');
    expect(html).toContain('<h2>Introduction</h2>');
    expect(html).toContain('<strong>important</strong>');
    // No markdown syntax leaks into the HTML.
    expect(html).not.toContain('##');
    expect(html).not.toContain('**');
  });

  it('keeps lists as lists without hand-numbering', async () => {
    // comark's AST has no list-marker spans — those are added at render time —
    // so <ol> renumbers naturally on paste and cannot double up.
    const html = await markdownToClipboardHtml('1. one\n2. two');
    expect(html).toContain('<ol>');
    expect(html).toContain('<li>one</li>');
    expect(html).toContain('<li>two</li>');
    // Assert on the marker ELEMENT: the wrapper style contains
    // "line-height:1.6", whose "1." would false-positive a substring check.
    expect(html).not.toContain('>1.<');
  });

  it('renders a fenced block with its language hint', async () => {
    const html = await markdownToClipboardHtml('```js\nconst x = 1;\n```');
    expect(html).toContain('<pre');
    expect(html).toContain('<code');
    expect(html).toContain('language-js');
    expect(html).toContain('const x = 1;');
    // No copy button: that is render-time chrome, absent from the AST.
    expect(html).not.toContain('<button');
  });

  it('renders a table without its control dropdown', async () => {
    const html = await markdownToClipboardHtml('| a | b |\n|---|---|\n| 1 | 2 |');
    expect(html).toContain('<table>');
    expect(html).toContain('<th>a</th>');
    expect(html).toContain('<td>1</td>');
    expect(html).not.toContain('Copy as CSV');
  });

  it('keeps a link href and drops no favicon (there is none in the AST)', async () => {
    const html = await markdownToClipboardHtml('See [jina](https://jina.ai/).');
    expect(html).toContain('href="https://jina.ai/"');
    expect(html).toContain('>jina</a>');
    expect(html).not.toContain('favicon');
  });

  it('keeps blockquote, hr, emphasis, strikethrough and images', async () => {
    const html = await markdownToClipboardHtml('> quoted\n\n---\n\n*em* ~~gone~~ ![alt](/i.png)');
    expect(html).toContain('<blockquote>quoted</blockquote>');
    expect(html).toContain('<hr>');
    expect(html).toContain('<em>em</em>');
    expect(html).toContain('<del>gone</del>');
    expect(html).toContain('src="/i.png"');
    expect(html).toContain('alt="alt"');
  });

  it('renders a file-pill as its path, not as a custom element', async () => {
    // The page renders this as a clickable chip; a pasted document cannot, so
    // the reader gets the path.
    const html = await markdownToClipboardHtml('<file-pill path="a/b.txt" />');
    expect(html).toContain('<code>a/b.txt</code>');
    expect(html).not.toContain('file-pill');
  });

  it('escapes text so message content cannot inject markup', async () => {
    const html = await markdownToClipboardHtml('if (a < b) && c');
    expect(html).toContain('&lt;');
    expect(html).toContain('&amp;&amp;');
    expect(html).not.toContain('<b)');
  });

  it('returns empty for empty or whitespace input', async () => {
    expect(await markdownToClipboardHtml('')).toBe('');
    expect(await markdownToClipboardHtml('   ')).toBe('');
    expect(await markdownToClipboardHtml(null)).toBe('');
  });

  it('strips parser internals from the output', async () => {
    // comark tags custom blocks with `$: { html, block }`; that is plumbing.
    const html = await markdownToClipboardHtml('## T\n\nbody');
    expect(html).not.toContain('"$"');
    expect(html).not.toContain('block');
    expect(html).not.toContain('data-stream-markdown');
  });
});

describe('copyRichMessage', () => {
  it('writes BOTH representations when the API is available', async () => {
    const written = [];
    window.ClipboardItem = class { constructor(items) { this.items = items; } };
    navigator.clipboard = { write: async (items) => { written.push(items); }, writeText: async () => {} };

    const how = await copyRichMessage('# Title', '<h1>Title</h1>');
    expect(how).toBe('rich');
    expect(Object.keys(written[0][0].items).sort()).toEqual(['text/html', 'text/plain']);
  });

  it('falls back to plain text when there is no HTML', async () => {
    const texts = [];
    navigator.clipboard = { writeText: async (t) => texts.push(t) };
    const how = await copyRichMessage('just text', '');
    expect(how).toBe('plain');
    expect(texts).toEqual(['just text']);
  });

  it('falls back to plain text when the rich write is rejected', async () => {
    window.ClipboardItem = class { constructor(items) { this.items = items; } };
    const texts = [];
    navigator.clipboard = {
      write: async () => { throw new Error('denied'); },
      writeText: async (t) => texts.push(t),
    };
    const how = await copyRichMessage('**x**', '<strong>x</strong>');
    expect(how).toBe('plain');
    expect(texts).toEqual(['**x**']);
  });
});

describe('copyMessageAsRich', () => {
  it('end to end: markdown in, both clipboard forms out', async () => {
    const written = [];
    window.ClipboardItem = class { constructor(items) { this.items = items; } };
    navigator.clipboard = { write: async (items) => { written.push(items); }, writeText: async () => {} };

    const how = await copyMessageAsRich('## Head\n\n**bold**');
    expect(how).toBe('rich');
    const item = written[0][0].items;
    expect(item['text/plain']).toBeDefined();
    expect(item['text/html']).toBeDefined();
    // The plain side stays MARKDOWN, which is what a code editor wants.
    const plain = await item['text/plain'].text();
    expect(plain).toContain('## Head');
  });
});
