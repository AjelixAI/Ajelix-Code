/**
 * Copy a message as RICH TEXT (text/html) alongside plain markdown.
 *
 * Reported 2026-10-29: "when I copy the message, it copies markdown, and html
 * also. But in our chat, only markdown." Pasting into Word/Docs/email produced
 * raw `##` and `**` because the clipboard carried only `text/plain`.
 *
 * HOW THE HTML IS MADE — from the same PARSER the page renders with, not from
 * the DOM.
 *
 * `vue-stream-markdown` renders via `@markmend/parser`, which is built on
 * `comark`. `comark/parse` gives the semantic document:
 *
 *     [['h2', {}, 'Introduction'], ['p', {}, 'Some ', ['strong', {}, 'bold']]]
 *
 * That AST is exactly the content — and crucially it contains NONE of the app's
 * chrome, because the chrome is added at RENDER time: code-block copy buttons,
 * table-control dropdowns, link favicons, explicit list-marker spans, Tailwind
 * classes, `data-stream-markdown` hooks, Vue's `<!---->` markers. Serializing the
 * rendered DOM would mean surgically stripping all of that back out; parsing
 * means it was never there.
 *
 * It also means the HTML can be produced for a message that is NOT currently
 * mounted (an older version behind the version arrows, a row scrolled out of the
 * virtual list), and the whole thing is testable without a DOM.
 *
 * We deliberately do NOT run the page's pre-parse transforms
 * (hoistArtifacts / wrapWorkspacePaths): hoisting would replace long code blocks
 * with chips — the opposite of what a copy needs — and path pills are just paths.
 */

import { parseMarkdown } from 'comark/parse';

/** Void elements: no closing tag, no children. */
const VOID = new Set(['br', 'hr', 'img', 'input', 'meta', 'link']);

/**
 * Attributes worth carrying into a pasted document. Everything else on the AST
 * is either a parser internal (`$` = html/block flags) or a render-time id.
 */
const KEEP_ATTRS = new Set(['href', 'src', 'alt', 'title', 'colspan', 'rowspan']);

/** Custom inline components render as their human-visible text. */
const COMPONENT_TAGS = new Set(['file-pill', 'artifact', 'tool-chip']);

function escapeText(s) {
  return String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

function escapeAttr(s) {
  return escapeText(s).replace(/"/g, '&quot;');
}

function attrsOf(attrs, tag) {
  const out = [];
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k === '$' || v == null || v === false) continue;
    if (!KEEP_ATTRS.has(k)) continue;
    out.push(`${k}="${escapeAttr(v)}"`);
  }
  // Inline code and fenced blocks keep their language hint so a destination that
  // understands it (docs, wikis) can still syntax-highlight.
  if (tag === 'code' && attrs?.class) out.push(`class="${escapeAttr(attrs.class)}"`);
  if (tag === 'a') out.push('style="color:#6d28d9"');
  return out.length ? ' ' + out.join(' ') : '';
}

/**
 * Serialize one AST node.
 * @param {string|Array} node  text, or [tag, attrs, ...children]
 * @returns {string}
 */
function serialize(node) {
  if (node == null) return '';
  if (typeof node === 'string') return escapeText(node);
  if (typeof node === 'number') return escapeText(node);
  if (!Array.isArray(node)) return '';

  const [rawTag, attrs, ...children] = node;
  const tag = String(rawTag).toLowerCase();

  // A custom component (file-pill …) has no HTML equivalent; its content is the
  // path/name the reader needs.
  if (COMPONENT_TAGS.has(tag)) {
    const label = attrs?.path || attrs?.name || '';
    return label ? `<code>${escapeText(label)}</code>` : '';
  }

  if (VOID.has(tag)) return `<${tag}${attrsOf(attrs, tag)}>`;

  const inner = children.map(serialize).join('');
  // Empty blocks are noise in a pasted document.
  if (!inner.trim() && tag !== 'td' && tag !== 'th') return '';

  // `<p>` inside `<li>` is redundant markup for a list item.
  if (tag === 'p' && inner.startsWith('<') === false) return `<p>${inner}</p>`;
  return `<${tag}${attrsOf(attrs, tag)}>${inner}</${tag}>`;
}

/**
 * Markdown → clipboard-ready HTML.
 *
 * @param {string} markdown  the message's markdown source (what the row renders)
 * @returns {Promise<string>} HTML fragment, or '' when there is nothing to send
 */
export async function markdownToClipboardHtml(markdown) {
  const md = (markdown ?? '').trim();
  if (!md) return '';
  let doc;
  try {
    doc = await parseMarkdown(md);
  } catch {
    return '';   // unparseable → caller falls back to plain text
  }
  const body = (doc?.nodes ?? []).map(serialize).join('').trim();
  if (!body) return '';
  // A wrapper gives Word/Docs one block to insert and a sane line height.
  return `<div style="font-family:inherit;line-height:1.6">${body}</div>`;
}

/**
 * Write a message to the clipboard as BOTH rich text and plain markdown.
 *
 * `ClipboardItem` with two representations is exactly what the reference tool's
 * clipboard showed (`text/plain` + `text/html`): Word takes the formatting, a
 * plain-text editor takes the markdown.
 *
 * @param {string} markdown
 * @param {string} html   '' → plain-text only
 * @returns {Promise<'rich'|'plain'>}
 */
export async function copyRichMessage(markdown, html) {
  const text = markdown ?? '';
  const canRich = !!html && typeof window !== 'undefined'
    && typeof window.ClipboardItem === 'function'
    && !!navigator.clipboard?.write;

  if (canRich) {
    try {
      await navigator.clipboard.write([
        new window.ClipboardItem({
          'text/plain': new Blob([text], { type: 'text/plain' }),
          'text/html': new Blob([html], { type: 'text/html' }),
        }),
      ]);
      return 'rich';
    } catch { /* denied / unsupported — fall through */ }
  }

  await navigator.clipboard.writeText(text);
  return 'plain';
}

/**
 * Copy a message: build the HTML from its markdown, then write both forms.
 * @param {string} markdown
 * @returns {Promise<'rich'|'plain'>}
 */
export async function copyMessageAsRich(markdown) {
  const html = await markdownToClipboardHtml(markdown);
  return copyRichMessage(markdown, html);
}
