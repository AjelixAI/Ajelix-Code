// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { mount, flushPromises } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import FilePreview from './FilePreview.vue';

const previewCommands = vi.hoisted(() => ({
  openWorkspacePreview: vi.fn(),
  setWorkspacePreviewBounds: vi.fn(),
  hideWorkspacePreview: vi.fn(),
}));
vi.mock('../utils/api.js', async (importOriginal) => ({
  ...(await importOriginal()),
  ...previewCommands,
}));

const html = '<!doctype html><html><head><link rel="stylesheet" href="/assets/app.css"></head><body><div id="app"></div><script type="module" src="/assets/app.js"></script></body></html>';
let wrapper;
let fetchMock;

beforeEach(() => {
  setActivePinia(createPinia());
  for (const command of Object.values(previewCommands)) {
    command.mockReset();
    command.mockResolvedValue(undefined);
  }
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
    x: 10, y: 20, width: 600, height: 500,
    top: 20, right: 610, bottom: 520, left: 10,
    toJSON: () => ({}),
  });
  fetchMock = vi.fn(async (input) => {
    const target = decodeURIComponent(String(input));
    if (target.includes('path=dist/index.html')) return new Response(html, { status: 200 });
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

describe('workspace native app preview', () => {
  it('keeps Preview/Edit transitions intact without rewriting workspace HTML', async () => {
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

    expect(wrapper.find('iframe').exists()).toBe(false);
    expect(wrapper.text()).toContain('Native app preview');
    expect(wrapper.text()).toContain('Runs inside this pane');
    expect(fetchMock.mock.calls.some(([url]) => String(url).includes('assets/app.js'))).toBe(false);
    expect(fetchMock.mock.calls.some(([url]) => String(url).includes('assets/app.css'))).toBe(false);

    await wrapper.find('button[title="Edit"]').trigger('click');
    await flushPromises();
    const editor = wrapper.find('textarea.edit-stub');
    expect(editor.exists()).toBe(true);
    expect(editor.element.value).toContain('<script type="module" src="/assets/app.js"></script>');
    expect(editor.element.value).toContain('href="/assets/app.css"');
    expect(wrapper.text()).not.toContain('Native app preview');

    await wrapper.find('button[title="Preview"]').trigger('click');
    await flushPromises();
    expect(wrapper.text()).toContain('Native app preview');
    expect(wrapper.find('iframe').exists()).toBe(false);
  });
});
