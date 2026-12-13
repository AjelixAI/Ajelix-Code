// PluginsPanel mount + rendering coverage.
//
// Two things this pins that a build cannot:
//   1. The component INSTANTIATES. SkillsPanel shipped dead in production
//      because `useSessionStore()` was used without its import while build and
//      suite stayed green — a new panel is the same class of risk.
//   2. The bundle row states what it CONTRIBUTED. A plugin whose skill list
//      silently rendered empty would look installed but useless.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { nextTick } from 'vue';
import { createPinia, setActivePinia } from 'pinia';
import { ToastService } from '../ui/toast.js';
import { ConfirmationService } from '../ui/confirm.js';
import PluginsPanel from './PluginsPanel.vue';

const json = (o) => new Response(JSON.stringify(o), {
  status: 200, headers: { 'Content-Type': 'application/json' },
});

beforeEach(() => {
  setActivePinia(createPinia());
  document.body.innerHTML = '';
  vi.stubGlobal('fetch', vi.fn(async () => json([])));
});

function mountPanel() {
  return mount(PluginsPanel, {
    props: { open: true },
    global: { plugins: [ToastService, ConfirmationService], stubs: { Teleport: true } },
  });
}

async function settled() {
  await nextTick();
  await nextTick();
  await new Promise(r => setTimeout(r, 60));
  await nextTick();
}

describe('PluginsPanel', () => {
  it('mounts and shows the empty state with no plugins', async () => {
    const wrapper = mountPanel();
    await settled();
    wrapper.vm.$.setupState.tab = 'installed';
    await settled();
    expect(wrapper.text()).toContain('No plugins installed');
    // The empty state must offer the action, not just describe the feature.
    expect(wrapper.text()).toContain('Install from folder');
    wrapper.unmount();
  });

  it('renders a plugin with its version, licence and skill count', async () => {
    const wrapper = mountPanel();
    await settled();
    const vm = wrapper.vm.$.setupState;
    vm.tab = 'installed';
    vm.plugins = [{
      id: 'plugin-abc', name: 'remotion', version: '4.0.548', license: 'MIT',
      description: 'Video creation', author: 'Remotion',
      source: 'C:/plugins/remotion', hash: '0123456789abcdef',
      skillIds: ['s1', 's2', 's3'], installedAt: '2026-12-02T10:00:00Z',
    }];
    await settled();

    const text = wrapper.text();
    expect(text).toContain('remotion');
    expect(text).toContain('4.0.548');
    expect(text).toContain('MIT');
    expect(text).toContain('3 skills');
    wrapper.unmount();
  });

  it('reveals the contributed skills only when expanded', async () => {
    const wrapper = mountPanel();
    await settled();
    const vm = wrapper.vm.$.setupState;
    vm.tab = 'installed';
    vm.plugins = [{ id: 'p1', name: 'bundle', version: '1.0.0', skillIds: ['skill-a', 'skill-b'] }];
    await settled();

    expect(wrapper.text()).not.toContain('skill-a');

    await wrapper.find('.row-main').trigger('click');
    await settled();
    expect(wrapper.text()).toContain('skill-a');
    expect(wrapper.text()).toContain('skill-b');

    // Collapsing hides them again.
    await wrapper.find('.row-main').trigger('click');
    await settled();
    expect(wrapper.text()).not.toContain('skill-a');
    wrapper.unmount();
  });

  it('states the zero rather than hiding an empty skill list', async () => {
    // A plugin that recorded no skills is a defect worth SEEING, not a blank.
    const wrapper = mountPanel();
    await settled();
    const vm = wrapper.vm.$.setupState;
    vm.tab = 'installed';
    vm.plugins = [{ id: 'p1', name: 'broken', skillIds: [] }];
    await settled();
    await wrapper.find('.row-main').trigger('click');
    await settled();
    expect(wrapper.text()).toContain('No skills recorded');
    wrapper.unmount();
  });

  it('filters by name and by author', async () => {
    const wrapper = mountPanel();
    await settled();
    const vm = wrapper.vm.$.setupState;
    vm.tab = 'installed';
    vm.plugins = [
      { id: 'a', name: 'remotion', author: 'Remotion', skillIds: [] },
      { id: 'b', name: 'pdf-tools', author: 'Someone', skillIds: [] },
    ];
    await settled();

    vm.query = 'pdf';
    await settled();
    expect(wrapper.text()).toContain('pdf-tools');
    expect(wrapper.text()).not.toContain('remotion');

    vm.query = 'Remotion';
    await settled();
    expect(wrapper.text()).toContain('remotion');
    wrapper.unmount();
  });

  it('shows the store first, with a one-click Install per entry', async () => {
    // The whole point: a user discovers a plugin and installs it WITHOUT
    // handling a folder. If this panel opened on the installed list, or the
    // entry had no button, the store would be decoration.
    const wrapper = mountPanel();
    await settled();
    const vm = wrapper.vm.$.setupState;
    expect(vm.tab).toBe('store');
    vm.catalog = [
      { name: 'remotion', displayName: 'Remotion', version: '4.0.548',
        description: 'Programmatic video', author: 'Remotion', source: 'remotion-dev/plugin' },
    ];
    vm.catalogState = 'ready';
    await settled();

    const text = wrapper.text();
    expect(text).toContain('Remotion');
    expect(text).toContain('Programmatic video');
    expect(wrapper.find('.install-btn').exists()).toBe(true);
    expect(wrapper.find('.install-btn').text()).toBe('Install');
    wrapper.unmount();
  });

  it('offers no install button for something already installed', async () => {
    const wrapper = mountPanel();
    await settled();
    const vm = wrapper.vm.$.setupState;
    vm.catalog = [{ name: 'remotion', displayName: 'Remotion', version: '4.0.548' }];
    vm.catalogState = 'ready';
    vm.plugins = [{ id: 'p1', name: 'remotion', skillIds: ['a'] }];
    await settled();

    const btn = wrapper.find('.install-btn');
    expect(btn.exists()).toBe(true);
    expect(btn.attributes('disabled')).toBeDefined();
    expect(btn.text()).toBe('Installed');
    wrapper.unmount();
  });

  it('distinguishes an unreachable store from an empty one', async () => {
    // "The store has nothing" and "we could not reach the store" are different
    // facts and must not share a message.
    const wrapper = mountPanel();
    await settled();
    const vm = wrapper.vm.$.setupState;
    vm.catalog = [];
    vm.catalogState = 'error';
    vm.catalogError = 'the plugin catalog returned HTTP 500';
    await settled();
    expect(wrapper.text()).toContain('HTTP 500');
    expect(wrapper.text()).toContain('Try again');
    expect(wrapper.text()).not.toContain('The store is empty');
    wrapper.unmount();
  });

  it('searches the store by keyword as well as name', async () => {
    const wrapper = mountPanel();
    await settled();
    const vm = wrapper.vm.$.setupState;
    vm.catalog = [
      { name: 'remotion', displayName: 'Remotion', keywords: ['video', 'animation'] },
      { name: 'pdf-tools', displayName: 'PDF', keywords: ['documents'] },
    ];
    vm.catalogState = 'ready';
    await settled();

    vm.query = 'animation';
    await settled();
    expect(wrapper.text()).toContain('Remotion');
    expect(wrapper.text()).not.toContain('pdf-tools');
    wrapper.unmount();
  });


  it('offers one switch per bundle, and reflects a disabled state', async () => {
    // The switch is the whole feature: one decision for everything the bundle
    // installed, rather than 14 per-skill toggles elsewhere.
    const wrapper = mountPanel();
    await settled();
    const vm = wrapper.vm.$.setupState;
    vm.tab = 'installed';
    vm.plugins = [
      { id: 'p1', name: 'remotion', enabled: true, skillIds: ['a', 'b'] },
      { id: 'p2', name: 'other', enabled: false, skillIds: ['c'] },
    ];
    await settled();

    const switches = wrapper.findAll('.row-switch');
    expect(switches.length).toBe(2);
    // A disabled bundle is visibly dimmed rather than silently identical.
    expect(wrapper.findAll('.row-off').length).toBe(1);
    wrapper.unmount();
  });

  it('uses the confirm accept callback to remove a plugin and dispatches change events', async () => {
    const calls = [];
    vi.stubGlobal('fetch', vi.fn(async (url, init) => {
      calls.push({ url: String(url), method: init?.method || 'GET' });
      if (init?.method === 'DELETE') return new Response(null, { status: 204 });
      return json([]);
    }));
    const events = [];
    const onPlugins = () => events.push('plugins');
    const onSkills = () => events.push('skills');
    window.addEventListener('aj:plugins-changed', onPlugins);
    window.addEventListener('aj:skills-changed', onSkills);

    try {
      const wrapper = mountPanel();
      await settled();
      const vm = wrapper.vm.$.setupState;
      vm.tab = 'installed';
      vm.plugins = [{ id: 'plugin-1', name: 'remotion', enabled: true, skillIds: ['s1'] }];
      await settled();

      // Capture the confirm options and invoke accept() — previously PluginsPanel
      // did `const ok = await confirmSvc.require(...)` which was always undefined,
      // so clicking Remove never executed DELETE.
      let captured = null;
      const origRequire = vm.confirmSvc.require.bind(vm.confirmSvc);
      vm.confirmSvc.require = (opts) => { captured = opts; return origRequire(opts); };

      await wrapper.find('button[title="Remove plugin"]').trigger('click');
      expect(captured).toBeTruthy();
      expect(typeof captured.accept).toBe('function');

      await captured.accept();
      await settled();

      expect(calls.some(c => c.method === 'DELETE' && c.url.includes('/api/plugins/plugin-1'))).toBe(true);
      expect(vm.plugins.length).toBe(0);
      expect(events).toContain('plugins');
      expect(events).toContain('skills');
      wrapper.unmount();
    } finally {
      window.removeEventListener('aj:plugins-changed', onPlugins);
      window.removeEventListener('aj:skills-changed', onSkills);
    }
  });

  it('displays human-readable skill names when enriched and opens SKILL.md on click', async () => {
    vi.stubGlobal('fetch', vi.fn(async (url) => {
      if (String(url).includes('/content')) {
        return json({ name: 'remotion:create', scope: 'workspace', editable: true, skillMd: '# Create' });
      }
      return json([]);
    }));
    const wrapper = mountPanel();
    await settled();
    const vm = wrapper.vm.$.setupState;
    vm.tab = 'installed';
    vm.plugins = [{
      id: 'p1', name: 'remotion', version: '4.0.548', enabled: true,
      skillIds: ['uuid-1'],
      skills: [{ id: 'uuid-1', name: 'remotion:create', description: 'Create a video' }],
    }];
    await settled();

    await wrapper.find('.row-main').trigger('click');
    await settled();
    expect(wrapper.text()).toContain('create');
    expect(wrapper.text()).not.toContain('uuid-1');

    await wrapper.find('.skill-btn').trigger('click');
    await settled();
    const preview = wrapper.emitted('preview');
    expect(preview).toBeTruthy();
    expect(preview[0][0].path).toBe('skills/uuid-1/SKILL.md');
    wrapper.unmount();
  });

  it('offers Update in the store when a newer catalog version is available', async () => {
    const wrapper = mountPanel();
    await settled();
    const vm = wrapper.vm.$.setupState;
    vm.catalog = [{ name: 'remotion', displayName: 'Remotion', version: '4.1.0' }];
    vm.catalogState = 'ready';
    vm.plugins = [{ id: 'p1', name: 'remotion', version: '4.0.0', skillIds: ['a'] }];
    await settled();

    const btn = wrapper.find('.install-btn');
    expect(btn.text()).toBe('Update');
    expect(btn.attributes('disabled')).toBeUndefined();
    wrapper.unmount();
  });

});
