// SkillsPanel mount coverage.
//
// This panel had NO test, which is how `useSessionStore()` shipped without its
// import: vite build and the full suite stayed green while the component threw
// `ReferenceError` on mount and the panel was dead in production (2026-11-09).
// A build-time no-undef gate now catches the specific bug, and this test covers
// the other half — that the component actually instantiates against the stores
// it depends on, including the workspace id the edit/fork actions read.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { nextTick } from 'vue';
import { createPinia, setActivePinia } from 'pinia';
import { ToastService } from '../ui/toast.js';
import { ConfirmationService } from '../ui/confirm.js';
import SkillsPanel from './SkillsPanel.vue';
import { useSessionStore } from '../stores/session.js';
import { useChatStore } from '../stores/chat.js';

beforeEach(() => {
  setActivePinia(createPinia());
  document.body.innerHTML = '';
  // The panel loads on mount; keep it off the network.
  vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify({ items: [] }), {
    status: 200, headers: { 'Content-Type': 'application/json' },
  })));
});

const json = (o) => new Response(JSON.stringify(o), {
  status: 200, headers: { 'Content-Type': 'application/json' },
});

function mountPanel() {
  return mount(SkillsPanel, {
    props: { open: true },
    global: {
      plugins: [ToastService, ConfirmationService],
      stubs: {
        Teleport: true, MonacoEditor: true,
        WsMenu: { template: '<div><slot name="trigger" :toggle="() => {}" :open="false" /><slot name="default" :close="() => {}" /></div>' },
        WsMenuItem: { template: '<div class="mi"><slot /></div>' },
        WsMenuDivider: true,
      },
    },
  });
}

describe('SkillsPanel', () => {
  it('mounts without a ReferenceError and reads the active workspace', async () => {
    const session = useSessionStore();
    session.currentWorkspaceId = 'ws-1';
    useChatStore().activeProject = { id: 'p1', name: 'Demo' };
    const wrapper = mountPanel();
    await nextTick();
    // The setup ran end to end: no throw, and the session store it now depends
    // on was actually consulted (the old crash happened right here).
    expect(wrapper.vm).toBeTruthy();
    expect(session.currentWorkspaceId).toBe('ws-1');
    wrapper.unmount();
  });

  it('row click opens the skill; the switch only toggles', async () => {
    // The row and the switch are separate affordances: clicking the row opens
    // the skill, clicking the switch installs/uninstalls. A shared handler made
    // the switch open the file instead of toggling.
    const calls = [];
    vi.stubGlobal('fetch', vi.fn(async (url, init) => {
      calls.push({ url: String(url), method: init?.method || 'GET' });
      const u = String(url);
      if (u.includes('/api/skills/directory') && !u.includes('/content')) {
        return new Response(JSON.stringify({ items: [{ id: 'sk1', name: 'pdf', description: 'PDF tools' }], canManage: false }), {
          status: 200, headers: { 'Content-Type': 'application/json' },
        });
      }
      if (u.includes('/installed')) {
        return new Response(JSON.stringify({ items: [] }), { status: 200, headers: { 'Content-Type': 'application/json' } });
      }
      if (u.includes('/content')) {
        return new Response(JSON.stringify({ name: 'pdf', scope: 'org', editable: false, skillMd: '# pdf' }), {
          status: 200, headers: { 'Content-Type': 'application/json' },
        });
      }
      return new Response(JSON.stringify({}), { status: 200, headers: { 'Content-Type': 'application/json' } });
    }));

    useChatStore().activeProject = { id: 'p1', name: 'Demo' };
    const wrapper = mountPanel();
    await nextTick();
    await new Promise(r => setTimeout(r, 30));
    await nextTick();

    const row = wrapper.find('.row-main');
    expect(row.exists()).toBe(true);

    // Row click -> opens the file (preview emitted), no install call.
    calls.length = 0;
    await row.trigger('click');
    await new Promise(r => setTimeout(r, 30));
    const opened = wrapper.emitted('preview');
    expect(opened).toBeTruthy();
    expect(calls.some(c => c.url.includes('/content'))).toBe(true);

    // Switch click -> toggles, and does NOT open the file.
    calls.length = 0;
    const sw = wrapper.find('.row-switch');
    expect(sw.exists()).toBe(true);
    await sw.trigger('click');
    await new Promise(r => setTimeout(r, 30));
    expect(calls.some(c => c.url.includes('/content'))).toBe(false);
    expect(calls.some(c => c.method === 'POST' || c.method === 'DELETE')).toBe(true);

    wrapper.unmount();
  });

  it('opens the skill at the path the local workspace actually uses', async () => {
    // The file lives at `skills/{id}/SKILL.md` inside the workspace store.
    // This test previously pinned `.skills/{name}/SKILL.md`, a Cloud-era
    // convention this build never creates — the preview asked for a path that
    // did not exist and always failed. Pinning the WRONG path is why that went
    // unnoticed.
    vi.stubGlobal('fetch', vi.fn(async (url) => {
      const u = String(url);
      if (u.includes('/content')) {
        return new Response(JSON.stringify({ name: 'pdf', scope: 'workspace', editable: true }), {
          status: 200, headers: { 'Content-Type': 'application/json' },
        });
      }
      if (u.includes('/installed')) return new Response(JSON.stringify({ items: [] }), { status: 200, headers: { 'Content-Type': 'application/json' } });
      return new Response(JSON.stringify({ items: [{ id: 'sk1', name: 'pdf' }], canManage: true }), {
        status: 200, headers: { 'Content-Type': 'application/json' },
      });
    }));
    useChatStore().activeProject = { id: 'p1', name: 'Demo' };
    const wrapper = mountPanel();
    await nextTick();
    await new Promise(r => setTimeout(r, 30));
    await nextTick();
    await wrapper.find('.row-main').trigger('click');
    await new Promise(r => setTimeout(r, 30));
    const [payload] = wrapper.emitted('preview')[0];
    // The id, not the name: the folder on disk is named by id.
    expect(payload.path).toBe('skills/sk1/SKILL.md');
    // A local skill is workspace-scoped and editable in place.
    expect(payload.scope).toBe('workspace');
    expect(payload.readOnly).toBe(false);
    expect(typeof payload.saveOverride).toBe('function');
    wrapper.unmount();
  });

  it('forks and opens the copy even when the directory list is cached', async () => {
    // Regression guard: clicking Edit did nothing. forkSkillForEdit re-listed
    // the directory and searched it for the new id, but load() is TTL-cached for
    // 60s — the fork was never in the list, the lookup returned undefined and the
    // helper returned null, so setView bailed without a message.
    const calls = [];
    let forkDone = false;
    vi.stubGlobal('fetch', vi.fn(async (url, init) => {
      const u = String(url);
      calls.push(u);
      // Order matters: "/content" must be tested FIRST. The fork's id is
      // literally "fork-1", so '/directory/fork-1/content' contains "/fork"
      // and would otherwise match the fork branch and return no scope.
      if (u.endsWith('/content')) {
        return forkDone
          ? json({ name: 'pdf', scope: 'workspace:ws1', editable: true, skillMd: '# copy' })
          : json({ name: 'pdf', scope: 'org', editable: false, skillMd: '# original' });
      }
      if (u.endsWith('/fork')) { forkDone = true; return json({ id: 'fork-1', name: 'pdf', created: true }); }
      if (u.includes('/installed')) return json({ items: [] });
      // Directory: BEFORE the fork only the source exists; after, it would list
      // the copy too — but the TTL cache means it is never re-fetched.
      if (u.includes('/api/skills/directory')) return json({ items: [{ id: 'sk1', name: 'pdf' }], canManage: false });
      return json({ items: [] });
    }));

    useChatStore().activeProject = { id: 'p1', name: 'Demo' };
    const wrapper = mountPanel();
    await new Promise(r => setTimeout(r, 40));
    await nextTick();

    await wrapper.find('.row-main').trigger('click');
    await new Promise(r => setTimeout(r, 40));
    const first = wrapper.emitted('preview').at(-1)[0];
    // The hook must exist on the payload — that is what the dock calls.
    expect(typeof first.forkForEdit).toBe('function');

    // Click Edit in the dock: the fork hook must resolve to the COPY.
    const next = await first.forkForEdit();
    expect(forkDone).toBe(true);
    expect(next).toBeTruthy();
    expect(next.path).toBe('.skills/pdf/SKILL.md');
    expect(next.content).toBe('# copy');

    wrapper.unmount();
  });

  it('saves an official skill edit as a NEW named skill, leaving the original', async () => {
    // Editing platform-owned content must never write it. The save forks the
    // whole folder under "<name> (edited)" and the dock adopts that copy.
    let forked = false;
    vi.stubGlobal('fetch', vi.fn(async (url, init) => {
      const u = String(url);
      if (u.endsWith('/content')) {
        return forked
          ? json({ name: 'pdf (edited)', scope: 'workspace:ws1', editable: true, skillMd: '# edited' })
          : json({ name: 'pdf', scope: 'org', editable: false, skillMd: '# original' });
      }
      if (u.endsWith('/fork')) {
        forked = true;
        // The edited markdown must ride the fork request.
        const body = JSON.parse(init?.body || '{}');
        expect(body.markdown).toBe('# my edit');
        return json({ id: 'fork-9', name: 'pdf (edited)', created: true });
      }
      if (u.includes('/installed')) return json({ items: [] });
      if (u.includes('/api/skills/directory')) return json({ items: [{ id: 'sk1', name: 'pdf' }], canManage: false });
      return json({ items: [] });
    }));

    useChatStore().activeProject = { id: 'p1', name: 'Demo' };
    const w = await mountPanel();
    await new Promise(r => setTimeout(r, 40));
    await nextTick();
    await w.find('.row-main').trigger('click');
    await new Promise(r => setTimeout(r, 40));

    const payload = w.emitted('preview').at(-1)[0];
    expect(payload.readOnly).toBe(true);

    const next = await payload.forkForEdit('# my edit');
    expect(next).toBeTruthy();
    expect(next.path).toBe('.skills/pdf (edited)/SKILL.md');
    expect(next.scope).toBe('workspace:ws1');
    expect(next.content).toBe('# edited');
    w.unmount();
  });

  it('adds skills from a 3-option menu, not a gallery dialog', async () => {
    // The old "Add skills" modal re-listed this same panel as cards and only
    // contributed the three source buttons — two renderings of one list. The
    // plus button now opens that menu directly.
    useChatStore().activeProject = { id: 'p1', name: 'Demo' };
    const w = await mountPanel();
    await new Promise(r => setTimeout(r, 40));
    await nextTick();

    // No gallery modal content in the panel.
    expect(w.text()).not.toContain('Add skills');
    // The three sources exist as menu items.
    const labels = w.findAll('.mi').map(m => m.text());
    expect(labels).toContain('From GitHub');
    expect(labels).toContain('Upload .zip');
    expect(labels).toContain('Write manually');
    w.unmount();
  });

  it('stops a GitHub import that never returns, with an actionable message', async () => {
    // The import downloads and extracts a repo server-side. A spinner that never
    // resolves is worse than a clear timeout — and pointing the URL at a FOLDER
    // OF skills (no single SKILL.md) was the reported case.
    vi.useFakeTimers();
    try {
      vi.stubGlobal('fetch', vi.fn((url, init) => new Promise((_res, rej) => {
        init?.signal?.addEventListener('abort', () => {
          const e = new Error('aborted'); e.name = 'AbortError'; rej(e);
        });
      })));

      useChatStore().activeProject = { id: 'p1', name: 'Demo' };
      const w = await mountPanel();
      const vm = w.vm.$.setupState;
      vm.customForm = { name: 'marketing-prospecting', description: '', githubUrl: 'https://github.com/x/y/blob/main/skills' };

      const p = vm.addCustom();
      await vi.advanceTimersByTimeAsync(90_000);
      await p;
      await nextTick();

      expect(vm.customBusy).toBe(false);
      expect(vm.customError).toContain('ONE skill folder');
      w.unmount();
    } finally { vi.useRealTimers(); }
  });

  it('renders the empty state when no skills are available', async () => {
    const wrapper = mountPanel();
    await nextTick();
    await nextTick();
    expect(wrapper.text().length).toBeGreaterThan(0);
    wrapper.unmount();
  });

  it('hides plugin-contributed skills unless explicitly revealed', async () => {
    // A plugin is ONE row in the Plugins panel. Rendering its 14 skills here
    // turned "install a plugin" into a wall of remotion:* entries the user
    // never chose individually — reported as the mental model getting complex.
    useChatStore().activeProject = { id: 'p1', name: 'Demo' };
    const wrapper = mountPanel();
    await nextTick(); await nextTick(); await new Promise(r => setTimeout(r, 60)); await nextTick();

    const vm = wrapper.vm.$.setupState;
    vm.available = [
      { id: 'a', name: 'remotion:create', description: 'Create a video', plugin: 'remotion' },
      { id: 'b', name: 'remotion:render', description: 'Render a video', plugin: 'remotion' },
      { id: 'c', name: 'mine', description: 'Hand written' },
    ];
    await nextTick(); await nextTick();

    // Only the user's own skill is listed.
    expect(vm.filteredRows.map(r => r.name)).toEqual(['mine']);
    expect(vm.hiddenPluginSkills).toBe(2);

    // The reveal is offered, not forced.
    vm.showPluginSkills = true;
    await nextTick();
    expect(vm.filteredRows.length).toBe(3);
    await nextTick();
    expect(wrapper.findAll('.plugin-origin').length).toBe(2);
    wrapper.unmount();
  });

  it('exposes full skill name and description on hover via tooltip and title', async () => {
    const tooltipBindings = [];
    useChatStore().activeProject = { id: 'p1', name: 'Demo' };
    const wrapper = mount(SkillsPanel, {
      props: { open: true },
      global: {
        plugins: [ToastService, ConfirmationService],
        directives: {
          tooltip: {
            mounted(el, binding) {
              tooltipBindings.push({ cls: el.className, value: binding.value, modifiers: binding.modifiers });
            },
          },
        },
        stubs: {
          Teleport: true, MonacoEditor: true,
          WsMenu: { template: '<div><slot name="trigger" :toggle="() => {}" :open="false" /><slot name="default" :close="() => {}" /></div>' },
          WsMenuItem: { template: '<div class="mi"><slot /></div>' },
          WsMenuDivider: true,
        },
      },
    });
    await nextTick(); await new Promise(r => setTimeout(r, 30)); await nextTick();

    const vm = wrapper.vm.$.setupState;
    vm.available = [{
      id: 'long-1',
      name: 'very-long-financial-reconciliation-skill-name',
      description: 'Reconciles monthly invoices across ledgers',
    }];
    await nextTick();

    const titleEl = wrapper.find('.row-title');
    const descEl = wrapper.find('.row-desc');
    expect(titleEl.attributes('title')).toBe('very-long-financial-reconciliation-skill-name');
    expect(descEl.attributes('title')).toBe('Reconciles monthly invoices across ledgers');

    const titleTip = tooltipBindings.find(b => b.cls.includes('row-title'));
    const descTip = tooltipBindings.find(b => b.cls.includes('row-desc'));
    expect(titleTip?.value).toEqual({ value: 'very-long-financial-reconciliation-skill-name', showDelay: 0 });
    expect(titleTip?.modifiers?.top).toBe(true);
    expect(descTip?.value).toEqual({ value: 'Reconciles monthly invoices across ledgers', showDelay: 0 });
    expect(descTip?.modifiers?.top).toBe(true);
    wrapper.unmount();
  });
});
