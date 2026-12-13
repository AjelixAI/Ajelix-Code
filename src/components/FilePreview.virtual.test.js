// @vitest-environment jsdom
// FilePreview virtual preview (artifact chip): Save-to-workspace + Edit-with-AI
// complete the generate -> persist -> iterate loop. Regression specs.
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { ref } from 'vue';
import { ToastService } from '../ui/toast.js';

const storeMock = vi.hoisted(() => ({
  saveArtifactToWorkspace: vi.fn(async (hash) => `${hash.slice(0, 6)}.html`),
  newChatForPath: vi.fn(async () => {}),
  artifactSaving: false,
}));
vi.mock('../stores/chat.js', () => ({ useChatStore: () => storeMock }));
vi.mock('../utils/api.js', () => ({
  api: vi.fn(async (path) => path.includes('wopi/open')
    ? { url: 'https://editor.test/document' }
    : (path.includes('download') ? '# Notes\n\nsome text' : {})),
  ApiUnauthorized: class E extends Error {},
  friendlyError: (_e, f) => f,
}));

import FilePreview from './FilePreview.vue';

const MOUNT = (file) => mount(FilePreview, {
  props: { file, projectId: 'p-1' },
  global: {
    plugins: [ToastService],
    provide: { isMobile: ref(false) },
    stubs: { Teleport: true, PdfViewer: true },
  },
});

beforeEach(() => {
  setActivePinia(createPinia());
  if (typeof URL.createObjectURL !== 'function') URL.createObjectURL = () => 'blob:vitest-preview';
  if (typeof URL.revokeObjectURL !== 'function') URL.revokeObjectURL = () => {};
  storeMock.saveArtifactToWorkspace.mockClear();
  storeMock.newChatForPath.mockClear();
  window.matchMedia = () => ({
    matches: false,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  });
});

describe('FilePreview virtual artifact actions', () => {
  const virtualFile = { path: null, name: 'Landing page', size: 100, type: 'html', virtualContent: '<p><strong>Ajelix – no pieprasījuma dabiskā valodā</strong></p>', artifactHash: 'h123' };

  it('hides Open in Explorer but shows Save-to-workspace for virtual previews', async () => {
    const w = MOUNT(virtualFile);
    await new Promise(r => setTimeout(r, 0));
    expect(w.find('button[title="Open in Explorer"]').exists()).toBe(false);
    expect(w.find('button[title="Download"]').exists()).toBe(false);
    // The affordance is now a labelled text button, not a copy-icon button.
    const saveBtn = w.findAll('button').find(b => b.text().trim() === 'Save to workspace');
    expect(!!saveBtn).toBe(true);
    expect(w.find('button[title="Edit with AI"]').exists()).toBe(false);  // appears only AFTER save
  });

  it('renders read-only HTML source under the Code tab for virtual HTML snippets', async () => {
    const w = MOUNT(virtualFile);
    await new Promise(r => setTimeout(r, 0));
    const codeTab = w.find('button[title="Code"]');
    expect(codeTab.exists()).toBe(true);
    expect(w.find('button[title="Edit"]').exists()).toBe(false);

    await codeTab.trigger('click');
    await new Promise(r => setTimeout(r, 0));
    const pre = w.find('pre code');
    expect(pre.exists()).toBe(true);
    expect(pre.text()).toContain('Ajelix – no pieprasījuma dabiskā valodā');
    expect(w.find('.fp-savebar').exists()).toBe(false);
  });

  it('preserves UTF-8 (Latvian diacritics) with charset=utf-8 blob and meta tag in HTML preview', async () => {
    vi.useFakeTimers();
    const originalFetch = globalThis.fetch;
    const blobs = [];
    const origCreate = URL.createObjectURL;
    URL.createObjectURL = vi.fn((blob) => {
      blobs.push(blob);
      return 'blob:utf8-preview';
    });
    vi.stubGlobal('fetch', vi.fn(async (url) => {
      if (String(url).includes('/api/antiforgery/token')) {
        return new Response(JSON.stringify({ token: 't1' }), { status: 200 });
      }
      if (String(url).includes('/api/artifact/preview')) {
        return new Response(virtualFile.virtualContent, {
          status: 200,
          headers: { 'Content-Type': 'text/html; charset=utf-8' },
        });
      }
      return new Response('', { status: 200 });
    }));
    try {
      const w = MOUNT(virtualFile);
      await vi.advanceTimersByTimeAsync(400);
      expect(blobs.length).toBeGreaterThan(0);
      const htmlBlob = blobs[blobs.length - 1];
      expect(htmlBlob.type.toLowerCase()).toBe('text/html;charset=utf-8');
      const text = await htmlBlob.text();
      expect(text).toContain('<meta charset="utf-8">');
      expect(text).toContain('Ajelix – no pieprasījuma dabiskā valodā');
      w.unmount();
    } finally {
      URL.createObjectURL = origCreate;
      globalThis.fetch = originalFetch;
      vi.useRealTimers();
    }
  });
});

// Header toggle placement: editable files expose Preview/Edit; the preview
// itself owns source rendering, so there is no duplicate Code tab.
describe('header toggle placement', () => {
  it('renders the header Preview/Edit control for editable types', async () => {
    const w = MOUNT({ path: 'notes.md', name: 'notes.md', size: 10 });
    await new Promise(r => setTimeout(r, 0));
    const toggles = w.findAll('button[title="Preview"], button[title="Edit"]');
    expect(toggles.length).toBe(2);
    expect(w.find('button[title="Preview"]').attributes('aria-selected')).toBe('true');
  });
});

describe('Office preview', () => {
  it('mounts the real editor immediately without an Open interstitial', async () => {
    const w = MOUNT({ path: 'report.xlsx', name: 'report.xlsx', size: 100 });
    await new Promise(r => setTimeout(r, 0));

    expect(w.find('.fp-office-cta').exists()).toBe(false);
    expect(w.find('.fp-office-host').exists()).toBe(true);
    const frame = w.find('.fp-office-host iframe');
    expect(frame.exists()).toBe(true);
    expect(frame.attributes('src')).toBe('https://editor.test/document');
  });
});

describe('image fullscreen interaction', () => {
  it('toggles the existing fullscreen state when the image is clicked', async () => {
    const originalFetch = globalThis.fetch;
    vi.stubGlobal('fetch', vi.fn(async () => ({
      ok: true,
      blob: async () => new Blob(['image'], { type: 'image/png' }),
    })));
    try {
      const w = MOUNT({ path: 'images/poster.png', name: 'poster.png', size: 100 });
      await new Promise(r => setTimeout(r, 0));
      const img = w.find('.fp-media-img');
      expect(img.exists()).toBe(true);
      expect(w.find('.preview-full').exists()).toBe(false);

      await img.trigger('click');
      expect(w.find('.preview-full').exists()).toBe(true);
      await img.trigger('click');
      expect(w.find('.preview-full').exists()).toBe(false);
    } finally {
      globalThis.fetch = originalFetch;
    }
  });
});
