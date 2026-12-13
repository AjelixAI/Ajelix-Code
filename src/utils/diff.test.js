import { describe, it, expect } from 'vitest';
import { diffLines } from './diff.js';

// These lock the three bugs that shipped and were only caught by eye:
// CRLF padding, doubled +/- markers, and git plumbing leaking into the view.
describe('diffLines', () => {
  const sample = [
    'diff --git a/src/a.js b/src/a.js',
    'index 1111111..2222222 100644',
    '--- a/src/a.js',
    '+++ b/src/a.js',
    '@@ -10,4 +10,5 @@ function outer() {',
    ' const a = 1;',
    '-const b = 2;',
    '+const b = 3;',
    '+const c = 4;',
    ' return a;',
  ].join('\n');

  it('renders no git plumbing', () => {
    const rows = diffLines(sample);
    for (const row of rows) {
      expect(row.text).not.toMatch(/^diff --git/);
      expect(row.text).not.toMatch(/^index /);
      expect(row.text).not.toMatch(/^--- /);
      expect(row.text).not.toMatch(/^\+\+\+ /);
      expect(row.text).not.toContain('@@');
    }
  });

  it('keeps the hunk context, not the hunk syntax', () => {
    const first = diffLines(sample)[0];
    expect(first.kind).toBe('hunk');
    expect(first.text).toBe('function outer() {');
  });

  it('numbers lines from the hunk header', () => {
    const rows = diffLines(sample);
    // Context lines lose git's leading space marker too.
    const ctx = rows.find(r => r.text === 'const a = 1;');
    expect(ctx).toMatchObject({ kind: 'ctx', oldNo: 10, newNo: 10 });

    const del = rows.find(r => r.kind === 'del');
    expect(del).toMatchObject({ oldNo: 11, newNo: null });

    const adds = rows.filter(r => r.kind === 'add');
    expect(adds[0]).toMatchObject({ newNo: 11, oldNo: null });
    expect(adds[1]).toMatchObject({ newNo: 12, oldNo: null });

    const tail = rows.find(r => r.text === 'return a;');
    expect(tail).toMatchObject({ oldNo: 12, newNo: 13 });
  });

  it('drops the marker from the text (the sign column draws it)', () => {
    for (const row of diffLines(sample)) {
      if (row.kind === 'add' || row.kind === 'del') {
        expect(row.text.startsWith('+')).toBe(false);
        expect(row.text.startsWith('-')).toBe(false);
      }
    }
  });

  it('handles CRLF without padding rows', () => {
    const crlf = sample.split('\n').join('\r\n');
    const rows = diffLines(crlf);
    expect(rows.every(r => !r.text.endsWith('\r'))).toBe(true);
    expect(rows.find(r => r.kind === 'add')).toBeTruthy();
  });

  it('counts a second hunk from its own header', () => {
    const two = [
      '@@ -1,1 +1,1 @@',
      '-a',
      '+b',
      '@@ -100,1 +200,1 @@',
      '-c',
      '+d',
    ].join('\n');
    const rows = diffLines(two);
    const dels = rows.filter(r => r.kind === 'del');
    expect(dels.map(r => r.oldNo)).toEqual([1, 100]);
    const adds = rows.filter(r => r.kind === 'add');
    expect(adds.map(r => r.newNo)).toEqual([1, 200]);
  });

  it('is empty for empty input and bounded for huge diffs', () => {
    expect(diffLines('')).toEqual([]);
    const big = '@@ -1,1 +1,1 @@\n' + Array.from({ length: 900 }, (_, i) => `+line ${i}`).join('\n');
    expect(diffLines(big).length).toBeLessThanOrEqual(600);
  });
});
