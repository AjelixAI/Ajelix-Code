// @vitest-environment jsdom
// Regression: the Preview tab rendered NOTHING for markdown files while Code
// worked. mdSource passed forDisplay()'s { text, keys } wrapper straight into
// <Markdown :content>, so the renderer received an object and emitted an empty
// <div class="stream-markdown">. Chat never hit it because it passes .text.
import { describe, it, expect } from 'vitest';
import { mount } from '@vue/test-utils';
import PreviewBody from './PreviewBody.vue';

const MOUNT = (content, type = 'markdown') => mount(PreviewBody, {
  props: { file: { path: 'README.md', name: 'README.md', size: content.length }, content, type, viewTab: 'preview' },
  global: { provide: { isMobile: { value: false } } },
});

const settle = () => new Promise(r => setTimeout(r, 250));

describe('PreviewBody table wheel relay', () => {
  // Reported 2026-11-09: hovering a table in the markdown preview froze
  // scrolling. stream-markdown wraps tables in an `overflow-y-auto` container;
  // with no maxHeight configured it never scrolls itself, but the browser still
  // routes the wheel there, so the outer preview never received the gesture.
  // The chat conversation solved this the same way; the preview had not.
  it('scrolls the preview when the wheel is over a table', async () => {
    const w = MOUNT('| a | b |\n| - | - |\n| 1 | 2 |\n');
    await settle();
    const host = w.find('.sm-host');
    // Fake layout: the host is scrollable and 200px tall.
    Object.defineProperties(host.element, {
      scrollHeight: { value: 2000, configurable: true },
      clientHeight: { value: 200, configurable: true },
      scrollTop: { value: 0, writable: true, configurable: true },
    });
    // The library's wrapper may not exist in jsdom; add one inside the host.
    const wrap = document.createElement('div');
    wrap.setAttribute('data-stream-markdown', 'table-inner-wrapper');
    host.element.appendChild(wrap);

    await wrap.dispatchEvent(new WheelEvent('wheel', { deltaY: 120, bubbles: true, cancelable: true }));
    expect(host.element.scrollTop).toBe(120);
    w.unmount();
  });

  it('leaves horizontal gestures to the table', async () => {
    const w = MOUNT('| a | b |\n| - | - |\n| 1 | 2 |\n');
    await settle();
    const host = w.find('.sm-host');
    Object.defineProperties(host.element, {
      scrollHeight: { value: 2000, configurable: true },
      clientHeight: { value: 200, configurable: true },
      scrollTop: { value: 0, writable: true, configurable: true },
    });
    const wrap = document.createElement('div');
    wrap.setAttribute('data-stream-markdown', 'table-inner-wrapper');
    host.element.appendChild(wrap);

    await wrap.dispatchEvent(new WheelEvent('wheel', { deltaX: 120, deltaY: 10, bubbles: true, cancelable: true }));
    expect(host.element.scrollTop).toBe(0);
    w.unmount();
  });
});

describe('PreviewBody markdown preview', () => {
  it('renders markdown content, not an empty container', async () => {
    const w = MOUNT('# Hello\n\nSome **bold** text.\n');
    await settle();
    const host = w.find('.sm-host');
    expect(host.exists()).toBe(true);
    const html = host.element.innerHTML;
    expect(html).toContain('Hello');
    expect(html.length).toBeGreaterThan(200);
  });

  it('renders a heading element for a heading line', async () => {
    const w = MOUNT('# Title\n\nbody\n');
    await settle();
    expect(w.find('.sm-host h1').exists()).toBe(true);
  });
});
