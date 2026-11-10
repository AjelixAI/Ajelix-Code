// Edit-with-AI directive tag.
//
// The chat sends a tagged one-liner (like the playbook directives) so UserRow
// can render a chip instead of a wall of prompt text. Two lines on purpose:
// line 1 is the machine-readable header the chip parses, line 2 is the
// instruction in plain language so the MODEL still reads an unambiguous brief.
import { describe, it, expect } from 'vitest';
import { buildEditRequestTag, parseEditRequestTag, EDIT_REQUEST_TAG } from './editRequestTag.js';

describe('editRequestTag', () => {
  it('round-trips a file edit request', () => {
    const msg = buildEditRequestTag({
      path: 'notes.md', name: 'notes.md', kind: 'file', instruction: 'add content',
    });
    const tag = parseEditRequestTag(msg);
    expect(tag).toEqual({ path: 'notes.md', name: 'notes.md', kind: 'file', what: 'add content' });
  });

  it('keeps the model-facing instruction as readable prose', () => {
    const msg = buildEditRequestTag({
      path: 'notes.md', name: 'notes.md', kind: 'file', instruction: 'add content',
    });
    const [header, ...rest] = msg.split('\n');
    expect(header.startsWith(EDIT_REQUEST_TAG)).toBe(true);
    // The model must still see what to do, in words.
    expect(rest.join('\n')).toContain('Read it before making changes.');
    expect(rest.join('\n')).toContain('add content');
  });

  it('works with no brief (asks the user instead)', () => {
    const msg = buildEditRequestTag({ path: 'src/app.js', name: 'app.js', kind: 'file' });
    const tag = parseEditRequestTag(msg);
    expect(tag.path).toBe('src/app.js');
    expect(tag.what).toBe('');
    expect(msg).toContain('ask what I');
  });

  it('marks folders so the prompt says "the folder"', () => {
    const msg = buildEditRequestTag({ path: 'apps/demo', name: 'demo', kind: 'folder' });
    expect(parseEditRequestTag(msg).kind).toBe('folder');
    expect(msg).toContain('the folder apps/demo');
  });

  it('returns null for ordinary user text', () => {
    expect(parseEditRequestTag('just a normal message')).toBeNull();
    expect(parseEditRequestTag('')).toBeNull();
    expect(parseEditRequestTag(null)).toBeNull();
  });

  it('rejects a header with no path', () => {
    expect(parseEditRequestTag(`${EDIT_REQUEST_TAG} kind=file|name=x`)).toBeNull();
  });
});
