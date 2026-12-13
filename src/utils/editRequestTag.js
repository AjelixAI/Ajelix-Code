// Edit-with-AI directive — the same contract as playbookTags: the chat ships a
// tagged one-liner instead of prose, and UserRow renders it as a chip rather
// than a text bubble. The instruction text is internal plumbing (the user
// clicked a file's "Edit with AI", they did not type a paragraph about it).
//
// Wire format (single line, fields pipe-separated):
//   [EDIT_REQUEST] path=notes.md|kind=file|name=notes.md|what=add content
// Only `path` is required. `what` is the optional brief the user typed.
export const EDIT_REQUEST_TAG = '[EDIT_REQUEST]';

/**
 * Build the tagged message the chat sends for an edit request.
 *
 * TWO lines on purpose: the model reads this content too, so line 1 is a
 * machine-readable header (the chip parses it) and line 2 is the instruction in
 * plain language (the model reads it). A tag-only payload would hide the brief
 * from the model; prose-only would leave the chip guessing at paths with
 * spaces.
 */
export function buildEditRequestTag({ path, name, kind, instruction }) {
  const p = String(path || '');
  const k = kind === 'folder' ? 'folder' : 'file';
  const n = String(name || '').trim();
  const header = `${EDIT_REQUEST_TAG} ${['path=' + p, 'kind=' + k, 'name=' + n].join('|')}`;
  const what = String(instruction || '').trim();
  const body = what
    ? `Work on the ${k} ${p} in this project's workspace. Read it before making changes. ${what}`
    : `Work on the ${k} ${p} in this project's workspace. Read it first, then ask what I'd like to change.`;
  return `${header}\n${body}`;
}

/** Detect: returns { path, name, kind, what } | null. Only the FIRST line is
 *  the header; the remainder is the human/model-facing instruction. */
export function parseEditRequestTag(text) {
  if (typeof text !== 'string' || !text.startsWith(EDIT_REQUEST_TAG)) return null;
  const nl = text.indexOf('\n');
  const headerLine = nl < 0 ? text : text.slice(0, nl);
  const rest = headerLine.slice(EDIT_REQUEST_TAG.length).trim();
  const out = { path: '', name: '', kind: 'file', what: '' };
  for (const part of rest.split('|')) {
    const i = part.indexOf('=');
    if (i < 0) continue;
    const key = part.slice(0, i).trim();
    const value = part.slice(i + 1).trim();
    if (key === 'path') out.path = value;
    else if (key === 'name') out.name = value;
    else if (key === 'kind') out.kind = value === 'folder' ? 'folder' : 'file';
  }
  if (!out.path) return null;
  // The brief lives in the BODY line (the model reads it there too). Strip the
  // fixed framing so the chip shows only what the user actually typed.
  const body = nl < 0 ? '' : text.slice(nl + 1).trim();
  const m = /Read (?:it|first)[^.]*\.\s*([\s\S]*)$/.exec(body);
  out.what = (m ? m[1] : '').trim();
  return out;
}
