// @vitest-environment jsdom
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { defineComponent, h, computed, ref } from 'vue';
import { mount } from '@vue/test-utils';

/**
 * PDF preview was BLANK — no error, no pages, nothing.
 *
 * FilePreview fetches the bytes asynchronously and assigns `blobUrl` AFTER the
 * viewer mounts. PdfViewer passed `props.blobUrl` (the VALUE, null at setup) to
 * usePDF, which loads once and never re-reads a plain string. So the document
 * was never loaded and the viewer sat empty forever.
 *
 * usePDF accepts `Ref<PDFSrc>` and re-loads when it changes — these tests pin
 * that the viewer hands it a REACTIVE source, and that the source stays empty
 * (not a bogus string) until real bytes arrive.
 */

// Capture what usePDF receives, and drive `pages` / `onError` from the test.
const calls = vi.hoisted(() => ({ sources: [], options: [] }));
const pageCount = vi.hoisted(() => ({ value: 0 }));

vi.mock('@tato30/vue-pdf', () => ({
  usePDF: (src, opts = {}) => {
    calls.sources.push(src);
    calls.options.push(opts);
    // The library re-evaluates when the ref changes; emulate that.
    const pages = computed(() => {
      const v = typeof src === 'object' && 'value' in src ? src.value : src;
      return v ? pageCount.value : 0;
    });
    return { pdf: ref(null), pages, info: ref({}), print: async () => {}, download: async () => {}, getPDFDestination: async () => null };
  },
  VuePDF: defineComponent({ props: ['pdf', 'page', 'scale'], setup: () => () => h('canvas') }),
}));

vi.mock('pdfjs-dist', () => ({ GlobalWorkerOptions: {} }));
vi.mock('pdfjs-dist/build/pdf.worker.min.mjs?url', () => ({ default: '/pdf.worker.js' }));
vi.mock('@tato30/vue-pdf/style.css', () => ({}));

const PdfViewer = (await import('./PdfViewer.vue')).default;

describe('PdfViewer source wiring', () => {
  beforeEach(() => {
    calls.sources.length = 0;
    calls.options.length = 0;
    pageCount.value = 0;
  });

  it('hands usePDF a REF, not the raw value', () => {
    // THE regression: passing props.blobUrl (a string) meant the load happened
    // once, with null, and never again.
    mount(PdfViewer, { props: { blobUrl: null } });
    expect(calls.sources).toHaveLength(1);
    const src = calls.sources[0];
    expect(src && typeof src === 'object' && 'value' in src).toBe(true);
  });

  it('starts empty while bytes are still loading', () => {
    mount(PdfViewer, { props: { blobUrl: null } });
    expect(calls.sources[0].value).toBe('');
  });

  it('loads the document once the blob URL arrives', async () => {
    pageCount.value = 3;
    const w = mount(PdfViewer, { props: { blobUrl: null } });
    // Bytes land after mount — exactly FilePreview's async fetch.
    await w.setProps({ blobUrl: 'blob:https://ai.ajelix.com/abc' });

    expect(calls.sources[0].value).toBe('blob:https://ai.ajelix.com/abc');
    // pages follows the ref → the page list renders.
    await w.vm.$nextTick();
    expect(w.html()).toContain('data-page="1"');
  });

  it('switching files re-points the same source', async () => {
    pageCount.value = 1;
    const w = mount(PdfViewer, { props: { blobUrl: 'blob:one' } });
    await w.setProps({ blobUrl: 'blob:two' });
    expect(calls.sources[0].value).toBe('blob:two');
  });

  it('passes raw Uint8Array copies directly to usePDF when pdfData is provided', async () => {
    pageCount.value = 2;
    const bytes = new Uint8Array([0x25, 0x50, 0x44, 0x46]);
    const w = mount(PdfViewer, { props: { blobUrl: 'blob:one', pdfData: bytes } });
    const srcVal = calls.sources[0].value;
    expect(srcVal).toEqual({ data: bytes });
    // Must be a fresh copy so pdf.js worker buffer transfer cannot detach the prop's buffer.
    expect(srcVal.data).not.toBe(bytes);
    await w.vm.$nextTick();
    expect(w.html()).toContain('data-page="1"');
  });

  it('surfaces PDF loading errors instead of hanging on Rendering forever', async () => {
    const w = mount(PdfViewer, { props: { blobUrl: 'blob:broken' } });
    expect(typeof calls.options[0]?.onError).toBe('function');
    calls.options[0].onError(new Error('Invalid PDF structure'));
    await w.vm.$nextTick();
    expect(w.text()).toContain('Invalid PDF structure');
  });
});
