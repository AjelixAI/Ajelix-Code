// FilePill.vue render contract: the label is the tag's child text (what
// markdown.js emits between <file-pill>…</file-pill>); the path basename is
// only the FALLBACK when the library passes no children. A regression left
// the component without a `label` at all — Vue warned 'Property "label" was
// accessed during render' and pills rendered EMPTY text.
// @vitest-environment jsdom
import { describe, it, expect } from 'vitest';
import { mount } from '@vue/test-utils';
import FilePill from './FilePill.vue';

const nodeWith = (children) => ({ attributes: { path: 'images/logo.png' }, children });

describe('FilePill label', () => {
  it('renders the tag children as the label', () => {
    const w = mount(FilePill, { props: { node: nodeWith(['logo.png']) } });
    expect(w.text()).toContain('logo.png');
  });

  it('falls back to the path basename when no children', () => {
    const w = mount(FilePill, { props: { path: 'images/logo.png' } });
    expect(w.text()).toContain('logo.png');
  });

  it('decodes percent-escaped paths without throwing (bare %)', () => {
    const w = mount(FilePill, { props: { path: 'Q3%sales.csv' } });
    expect(w.text()).toContain('Q3%sales.csv');
    expect(w.attributes('data-file-path')).toBe('Q3%sales.csv');
  });

  it('exposes the clickable element contract (role, data-file-path)', () => {
    const w = mount(FilePill, { props: { path: '/mnt/workspace/images/x.png' } });
    expect(w.attributes('role')).toBe('button');
    expect(w.attributes('data-file-path')).toBe('/mnt/workspace/images/x.png');
  });
});
