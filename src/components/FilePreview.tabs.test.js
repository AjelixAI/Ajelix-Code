// @vitest-environment jsdom
// The preview header has TWO tabs. "Code" and "Edit" both render the file's
// source, so an editable file shows Preview | Edit and everything else shows
// Preview | Code — never all three.
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { ref } from 'vue';
import { ToastService } from '../ui/toast.js';

vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({ saveArtifactToWorkspace: vi.fn(), newChatForPath: vi.fn(), artifactSaving: false }),
}));
vi.mock('../utils/api.js', () => ({
  api: vi.fn(async (path) => (path.includes('download') ? '# Title\n\nbody' : {})),
  ApiUnauthorized: class E extends Error {},
  friendlyError: (_e, f) => f,
}));
vi.mock('./MonacoEditor.vue', () => ({
  default: { props: ['value'], template: '<textarea class="edit-stub" :value="value"></textarea>' },
}));

import FilePreview from './FilePreview.vue';

function mountFile(file, props = {}) {
  return mount(FilePreview, {
    props: { file, projectId: 'p-1', ...props },
    global: {
      plugins: [ToastService],
      provide: { isMobile: ref(false) },
      stubs: { Teleport: true, PdfViewer: true, MonacoEditor: true, PreviewBody: true },
    },
  });
}

const tabLabels = (w) => w.findAll('.fp-tab').map(t => t.text());

beforeEach(() => {
  setActivePinia(createPinia());
  window.matchMedia = () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() });
  // The text loader uses raw fetch (not api()), so stub it here.
  vi.stubGlobal('fetch', vi.fn(async () => new Response('# Title\n\nbody', {
    status: 200, headers: { 'Content-Type': 'text/markdown' },
  })));
  URL.createObjectURL = vi.fn(() => 'blob:x');
  URL.revokeObjectURL = vi.fn();
});

describe('FilePreview header tabs', () => {
  it('shows Preview | Edit for an editable file — no third Code tab', async () => {
    const w = mountFile({ path: 'notes.md', name: 'notes.md' });
    await new Promise(r => setTimeout(r, 20));
    expect(tabLabels(w)).toEqual(['Preview', 'Edit']);
    w.unmount();
  });

  it('shows Preview | Code for a read-only rendered file that cannot be forked', async () => {
    const w = mountFile({ path: 'notes.md', name: 'notes.md' }, { readOnly: true });
    await new Promise(r => setTimeout(r, 20));
    expect(tabLabels(w)).toEqual(['Preview', 'Code']);
    w.unmount();
  });

  it('shows Preview | Code for a virtual HTML snippet and never shows Edit', async () => {
    const w = mountFile({
      path: null,
      name: 'snippet.html',
      type: 'html',
      virtualContent: '<p><strong>Ajelix – no pieprasījuma</strong></p>',
      artifactHash: 'h1',
    });
    await new Promise(r => setTimeout(r, 20));
    expect(tabLabels(w)).toEqual(['Preview', 'Code']);
    expect(tabLabels(w)).not.toContain('Edit');
    await w.findAll('.fp-tab')[1].trigger('click');
    await new Promise(r => setTimeout(r, 10));
    expect(w.find('.fp-savebar').exists()).toBe(false);
    expect(w.findAll('.fp-tab')[1].attributes('aria-selected')).toBe('true');
    w.unmount();
  });

  it('shows Preview alone for a read-only plain code file (already displays source)', async () => {
    const w = mountFile({ path: 'app.js', name: 'app.js' }, { readOnly: true });
    await new Promise(r => setTimeout(r, 20));
    expect(tabLabels(w)).toEqual(['Preview']);
    w.unmount();
  });

  it('never renders all three tabs (Preview, Code, Edit) together', async () => {
    for (const props of [{}, { readOnly: true }, { readOnly: true, forkForEdit: async () => null }]) {
      const w = mountFile({ path: 'notes.md', name: 'notes.md' }, props);
      await new Promise(r => setTimeout(r, 20));
      expect(tabLabels(w).length).toBeLessThanOrEqual(2);
      w.unmount();
    }
  });

  it('offers Edit for a read-only file that can be forked', async () => {
    // Official skills are read-only in place but must still reach an editor.
    const forkForEdit = vi.fn(async () => ({ path: '.skills/pdf/SKILL.md', scope: 'workspace:ws1', content: '# forked' }));
    const w = mountFile({ path: '.skills/pdf/SKILL.md', name: 'SKILL.md' }, { readOnly: true, forkForEdit });
    await new Promise(r => setTimeout(r, 20));
    expect(tabLabels(w)).toEqual(['Preview', 'Edit']);
    w.unmount();
  });

  it('does NOT fork just by opening Edit', async () => {
    // Merely looking at a skill must not create a copy.
    const forkForEdit = vi.fn(async () => ({ path: '.skills/pdf (edited)/SKILL.md', scope: 'workspace:ws1', content: '# c' }));
    const w = mountFile({ path: '.skills/pdf/SKILL.md', name: 'SKILL.md' }, { readOnly: true, scope: 'org', forkForEdit });
    await new Promise(r => setTimeout(r, 20));
    await w.findAll('.fp-tab')[1].trigger('click');
    await new Promise(r => setTimeout(r, 20));
    expect(forkForEdit).not.toHaveBeenCalled();
    expect(w.find('.fp-savebar').exists()).toBe(true);
    w.unmount();
  });

  it('forks on SAVE with the edited text, never writing the platform original', async () => {
    // The dangerous case: without this branch, Save posts the user's edit to
    // the org scope, mutating content that belongs to every tenant.
    const api = (await import('../utils/api.js')).api;
    api.mockClear();
    const forkForEdit = vi.fn(async (md) => ({
      path: '.skills/pdf (edited)/SKILL.md', scope: 'workspace:ws1', content: md,
    }));
    const w = mountFile({ path: '.skills/pdf/SKILL.md', name: 'SKILL.md' }, { readOnly: true, scope: 'org', forkForEdit });
    await new Promise(r => setTimeout(r, 20));

    await w.findAll('.fp-tab')[1].trigger('click');
    await new Promise(r => setTimeout(r, 20));
    w.vm.$.setupState.onEditInput('# edited by user');
    await new Promise(r => setTimeout(r, 10));
    await w.vm.$.setupState.saveEdit();
    await new Promise(r => setTimeout(r, 30));

    // The hook received the EDITED text (not the original).
    expect(forkForEdit).toHaveBeenCalledTimes(1);
    expect(forkForEdit.mock.calls[0][0]).toBe('# edited by user');
    // And no raw byte upload touched org.
    const upload = api.mock.calls.find(c => String(c[0]).includes('/api/storage/upload'));
    expect(upload).toBeFalsy();
    w.unmount();
  });

  it('saves a second time straight to the copy it adopted', async () => {
    const api = (await import('../utils/api.js')).api;
    const forkForEdit = vi.fn(async (md) => ({
      path: '.skills/pdf (edited)/SKILL.md', scope: 'workspace:ws1', content: md,
    }));
    const w = mountFile({ path: '.skills/pdf/SKILL.md', name: 'SKILL.md' }, { readOnly: true, scope: 'org', forkForEdit });
    await new Promise(r => setTimeout(r, 20));
    await w.findAll('.fp-tab')[1].trigger('click');
    w.vm.$.setupState.onEditInput('# one');
    await w.vm.$.setupState.saveEdit();
    await new Promise(r => setTimeout(r, 20));

    api.mockClear();
    await w.findAll('.fp-tab')[1].trigger('click');
    await new Promise(r => setTimeout(r, 10));
    w.vm.$.setupState.onEditInput('# two');
    await w.vm.$.setupState.saveEdit();
    await new Promise(r => setTimeout(r, 20));

    // Second save writes bytes to the WORKSPACE copy, no second fork.
    expect(forkForEdit).toHaveBeenCalledTimes(1);
    const upload = api.mock.calls.find(c => String(c[0]).includes('/api/storage/upload'));
    expect(upload).toBeTruthy();
    expect(String(upload[0])).toContain('workspace');
    w.unmount();
  });

  it('opens the editor from the Edit tab', async () => {
    const w = mountFile({ path: 'notes.md', name: 'notes.md' });
    await new Promise(r => setTimeout(r, 20));
    await w.findAll('.fp-tab')[1].trigger('click');
    await new Promise(r => setTimeout(r, 20));
    expect(w.find('.fp-savebar').exists()).toBe(true);
    w.unmount();
  });
});
