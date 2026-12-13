import { describe, it, expect } from 'vitest';
import { toSpeechText } from './speechText.js';

describe('toSpeechText', () => {
  it('removes markdown formatting and keeps readable prose', () => {
    expect(toSpeechText('**Bold** and *italic* with `code`'))
      .toBe('Bold and italic with code');
  });

  it('keeps link and file labels but drops destinations and paths', () => {
    expect(toSpeechText('[Open report](/mnt/workspace/reports/sales.xlsx) and [site](https://example.com/a)'))
      .toBe('Open report and site');
    expect(toSpeechText('/mnt/workspace/reports/sales.xlsx')).toBe('sales.xlsx');
  });

  it('removes HTML, code fences, list markers and table delimiters', () => {
    const input = '<h2>Title</h2>\n```js\nconsole.log(1)\n```\n- one\n- two\n| A | B |';
    expect(toSpeechText(input)).toBe('Title one two A B');
  });

  it('decodes common entities and removes hidden wrappers', () => {
    expect(toSpeechText('<system-reminder>secret</system-reminder>A &amp; B &nbsp; C'))
      .toBe('A & B C');
  });
});
