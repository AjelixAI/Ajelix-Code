// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { mount, flushPromises } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import FilePreview from './FilePreview.vue';

const html = '<!doctype html><html><head><link rel="stylesheet" href="/assets/app.css"></head><body><div id="app"></div><script type="module" src="/assets/app.js"></script></body></html>';
const helloHtml = '<!doctype html><html><body><h1>Hello, world</h1></body></html>';
let wrapper;
let fetchMock;

beforeEach(() => {
  setActivePinia(createPinia());
  fetchMock = vi.fn(async (input) => {
    const target = decodeURIComponent(String(input));
    if (target.includes('path=dist/index.html')) return new Response(html, { status: 200 });
    if (target.includes('path=hello.html')) return new Response(helloHtml, { status: 200 });
    return new Response('{}', { status: 200 });
  });
  vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => {
  wrapper?.unmount();
  wrapper = null;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('workspace HTML preview', () => {
  it('renders workspace HTML inside a sandboxed DOM iframe and switches files cleanly', async () => {
    wrapper = mount(FilePreview, {
      props: { file: { path: 'dist/index.html', name: 'index.html', size: html.length }, projectId: 'gpu' },
      attachTo: document.body,
      global: {
        stubs: {
          MonacoEditor: {
            props: ['value'],
            template: '<textarea class="edit-stub" :value="value"></textarea>',
          },
        },
      },
    });
    await flushPromises();
    await flushPromises();

    const frame = wrapper.find('iframe');
    expect(frame.exists()).toBe(true);
    expect(frame.attributes('src')).toContain('/gpu/dist/index.html');
    expect(frame.attributes('sandbox')).toContain('allow-scripts');
    expect(frame.attributes('sandbox')).toContain('allow-same-origin');

    // Switching to another HTML file updates the iframe src to the new file immediately.
    await wrapper.setProps({ file: { path: 'hello.html', name: 'hello.html', size: helloHtml.length } });
    await flushPromises();
    await flushPromises();
    expect(wrapper.find('iframe').attributes('src')).toContain('/gpu/hello.html');

    // Preview -> Edit -> Preview keeps the original HTML intact.
    await wrapper.setProps({ file: { path: 'dist/index.html', name: 'index.html', size: html.length } });
    await flushPromises();
    await flushPromises();
    await wrapper.find('button[title="Edit"]').trigger('click');
    await flushPromises();
    const editor = wrapper.find('textarea.edit-stub');
    expect(editor.exists()).toBe(true);
    expect(editor.element.value).toContain('<script type="module" src="/assets/app.js"></script>');
    expect(editor.element.value).toContain('href="/assets/app.css"');

    await wrapper.find('button[title="Preview"]').trigger('click');
    await flushPromises();
    expect(wrapper.find('iframe').exists()).toBe(true);
    expect(wrapper.find('iframe').attributes('src')).toContain('/gpu/dist/index.html');
  });
});
