<!--
  PluginsPanel — installable bundles of Agent Skills for the right dock.

  Why this is its own panel rather than a corner of Skills: a plugin is a thing
  a user INSTALLS, BROWSES and REMOVES as a unit. Skills keeps the flat
  per-skill view (with `via <plugin>` provenance); this panel owns the bundle:
  version, licence, source, global on/off switch, and the skills it shipped.

  Backend:
    GET    /api/plugins                → [{ id, name, version, description,
                                           author, license, repository, source,
                                           hash, enabled, installedAt, skillIds,
                                           skills: [{ id, name, description }] }]
    GET    /api/plugins/catalog        → [{ name, displayName, description,
                                           version, author, category, keywords, source }]
    POST   /api/plugins/catalog/install {name} → downloads + installs bundle
    POST   /api/plugins/inspect {path} → manifest preview (refuses non-plugins)
    POST   /api/plugins/install {path} → installs local folder, returns bundle
    PUT    /api/plugins/{id}/enabled   → { enabled }
    DELETE /api/plugins/{id}           → removes the bundle AND its skills

  Install is inspect-first: the manifest is read from the chosen folder BEFORE
  anything is copied into the workspace, so a wrong directory is refused
  without side effects.
-->
<script setup>
import { ref, computed, watch } from 'vue';
import { useToast } from '../ui/toast.js';
import { useConfirm } from '../ui/confirm.js';
import { api, ApiUnauthorized, friendlyError, choosePluginFolder } from '../utils/api.js';
import { usePanelFeed } from '../composables/usePanelFeed.js';
import { WsButton, WsIcon, WsIconButton } from '../ui/index.js';
import Switch from './Switch.vue';
import WsPanel from '../panels/WsPanel.vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';

const open = defineModel('open', { type: Boolean, default: true });
// Panel contract: the shell forwards @preview/@editai to every dock panel
// (the dynamic <component> drops unbound events). Declared so they do not fall
// through as attrs and warn.
const emit = defineEmits(['preview', 'editai']);

const toast = useToast();
const confirmSvc = useConfirm();

const plugins = ref([]);
const query = ref('');
const busy = ref('');        // plugin id (remove/toggle), 'install', or a catalog name
// The store. Browsing is the primary path: install without touching a folder.
const catalog = ref([]);
const catalogState = ref('idle');   // idle | loading | ready | error
const catalogError = ref('');
const tab = ref('store');           // 'store' | 'installed'
const expanded = ref('');           // plugin id whose skills are shown
// Provenance is collapsed by default: the source path is long and rarely needed.
const showSource = ref(false);

function notifyChanged() {
  if (typeof window === 'undefined') return;
  window.dispatchEvent(new CustomEvent('aj:plugins-changed'));
  window.dispatchEvent(new CustomEvent('aj:skills-changed'));
}

async function loadCatalog(force = false) {
  if (catalogState.value === 'loading') return;
  if (!force && catalogState.value === 'ready') return;
  catalogState.value = 'loading';
  catalogError.value = '';
  try {
    const list = await api('/api/plugins/catalog');
    catalog.value = Array.isArray(list) ? list : [];
    catalogState.value = 'ready';
  } catch (e) {
    // Distinct from "nothing published": say the store could not be reached.
    catalogState.value = 'error';
    catalogError.value = e?.message || 'Could not reach the plugin store.';
  }
}

/** Matching installed plugin record for a catalog entry, if installed. */
function installedMatch(entry) {
  return plugins.value.find(p => p.name === entry.name) || null;
}

/** True when this catalog entry is already installed here. */
function isInstalled(entry) {
  return Boolean(installedMatch(entry));
}

/** True when an installed catalog entry has a different version in the store. */
function hasUpdate(entry) {
  const inst = installedMatch(entry);
  return Boolean(inst && entry.version && inst.version && entry.version !== inst.version);
}

async function installFromCatalog(entry) {
  if (busy.value) return;
  const updating = isInstalled(entry);
  busy.value = entry.name;
  try {
    const installed = await api('/api/plugins/catalog/install', {
      method: 'POST',
      body: { name: entry.name },
    });
    plugins.value = [
      ...plugins.value.filter(p => p.id !== installed.id && p.name !== installed.name),
      installed,
    ];
    notifyChanged();
    const count = installed.skillIds?.length || 0;
    toast.add({
      severity: 'success',
      summary: `${installed.name} ${updating ? 'updated' : 'installed'}`,
      detail: count === 1 ? '1 skill available' : `${count} skills available`,
      life: 5000,
    });
    tab.value = 'installed';
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({
        severity: 'error',
        summary: `Could not ${updating ? 'update' : 'install'} ${entry.displayName || entry.name}`,
        detail: friendlyError(e, 'Please try again.'),
        life: 8000,
      });
    }
  } finally { busy.value = ''; }
}

/** Catalog rows matching the search box. */
const filteredCatalog = computed(() => {
  const q = query.value.trim().toLowerCase();
  if (!q) return catalog.value;
  return catalog.value.filter(p =>
    (p.displayName || p.name).toLowerCase().includes(q)
    || (p.description || '').toLowerCase().includes(q)
    || (p.author || '').toLowerCase().includes(q)
    || (p.category || '').toLowerCase().includes(q)
    || (p.keywords || []).some(k => k.toLowerCase().includes(q)));
});

const filtered = computed(() => {
  const q = query.value.trim().toLowerCase();
  if (!q) return plugins.value;
  return plugins.value.filter(p =>
    p.name?.toLowerCase().includes(q)
    || (p.description || '').toLowerCase().includes(q)
    || (p.author || '').toLowerCase().includes(q));
});

const feed = usePanelFeed({
  open,
  eventName: 'aj:plugins-changed',
  ttlMs: 0,
  errorMessage: 'Could not load plugins',
  fetch: async () => {
    const list = await api('/api/plugins').catch(() => []);
    plugins.value = Array.isArray(list) ? list : [];
  },
});
// Opening the panel should show the store, not an empty list waiting for a
// click. Watched rather than fetched on mount: the panel stays mounted while
// closed, and a closed panel should not hit the network.
watch(open, (isOpen) => { if (isOpen) loadCatalog(); }, { immediate: true });
const error = feed.error;
const loading = feed.loading;
const load = feed.load;

async function refreshAll() {
  await Promise.all([load({ force: true }), loadCatalog(true)]);
}

/**
 * Install from a local folder.
 *
 * Inspect first, then confirm with what was actually found. The confirm exists
 * because installing COPIES files into the workspace — the user should agree to
 * that knowing the plugin's name and how much comes with it.
 */
async function install() {
  if (busy.value) return;
  const path = await choosePluginFolder();
  if (!path) return;
  busy.value = 'install';
  let manifest;
  try {
    manifest = await api('/api/plugins/inspect', { method: 'POST', body: { path } });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({
        severity: 'error',
        summary: 'Plugin install failed',
        detail: friendlyError(e, "That folder isn't a valid plugin."),
        life: 8000,
      });
    }
    busy.value = '';
    return;
  }
  busy.value = '';

  confirmSvc.require({
    header: `Install ${manifest.name || 'plugin'}?`,
    message: [
      manifest.description || '',
      manifest.version ? `Version ${manifest.version}` : '',
      'Its skills are copied into this workspace and can be removed at any time.',
    ].filter(Boolean).join('\n\n'),
    icon: 'pi pi-box',
    acceptLabel: 'Install',
    rejectLabel: 'Cancel',
    accept: async () => {
      busy.value = 'install';
      try {
        const installed = await api('/api/plugins/install', { method: 'POST', body: { path } });
        plugins.value = [
          ...plugins.value.filter(p => p.id !== installed.id && p.name !== installed.name),
          installed,
        ];
        notifyChanged();
        const count = installed.skillIds?.length || 0;
        toast.add({
          severity: 'success',
          summary: `${installed.name} installed`,
          detail: count === 1 ? '1 skill added' : `${count} skills added`,
          life: 5000,
        });
        tab.value = 'installed';
      } catch (e) {
        if (!(e instanceof ApiUnauthorized)) {
          toast.add({
            severity: 'error',
            summary: 'Plugin install failed',
            detail: friendlyError(e, "That folder isn't a valid plugin."),
            life: 8000,
          });
        }
      } finally { busy.value = ''; }
    },
  });
}

function remove(plugin) {
  if (busy.value) return;
  const count = plugin.skillIds?.length || 0;
  confirmSvc.require({
    header: `Remove ${plugin.name}?`,
    message: count
      ? `The plugin and the ${count} ${count === 1 ? 'skill' : 'skills'} it installed will be removed. Your own skills are untouched.`
      : 'The plugin and every skill it installed will be removed. Your own skills are untouched.',
    icon: 'pi pi-exclamation-triangle',
    acceptLabel: 'Remove',
    rejectLabel: 'Cancel',
    acceptClass: 'p-button-danger',
    accept: async () => {
      busy.value = plugin.id;
      try {
        await api(`/api/plugins/${encodeURIComponent(plugin.id)}`, { method: 'DELETE' });
        plugins.value = plugins.value.filter(p => p.id !== plugin.id);
        if (expanded.value === plugin.id) expanded.value = '';
        notifyChanged();
        toast.add({ severity: 'success', summary: `${plugin.name} removed`, life: 4000 });
      } catch (e) {
        if (!(e instanceof ApiUnauthorized)) {
          toast.add({
            severity: 'error',
            summary: 'Could not remove plugin',
            detail: friendlyError(e, 'Please try again.'),
            life: 5000,
          });
        }
      } finally { busy.value = ''; }
    },
  });
}

/** Flip a bundle on or off. One switch, everything it installed. */
async function setEnabled(plugin) {
  if (busy.value) return;
  const next = !(plugin.enabled !== false);
  busy.value = plugin.id;
  try {
    const updated = await api(`/api/plugins/${encodeURIComponent(plugin.id)}/enabled`, {
      method: 'PUT',
      body: { enabled: next },
    });
    plugins.value = plugins.value.map(p => (p.id === updated.id ? updated : p));
    notifyChanged();
    toast.add({
      severity: 'success',
      summary: `${updated.name} ${next ? 'enabled' : 'disabled'}`,
      detail: next
        ? 'Its skills are available to agents again.'
        : 'Its skills are hidden from agents. Nothing was deleted.',
      life: 4000,
    });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({
        severity: 'error',
        summary: 'Could not change the plugin',
        detail: friendlyError(e, 'Please try again.'),
        life: 5000,
      });
    }
  } finally { busy.value = ''; }
}

/** Contributed skills as `{ id, name, description }`, falling back to raw ids. */
function pluginSkills(plugin) {
  if (Array.isArray(plugin.skills) && plugin.skills.length) return plugin.skills;
  return (plugin.skillIds || []).map(id => ({ id, name: id, description: '' }));
}

/** Strip redundant `<plugin>:` prefix when rendered inside that plugin's drawer. */
function displaySkillName(skillName, pluginName) {
  const prefix = pluginName ? `${pluginName}:` : '';
  return prefix && skillName.startsWith(prefix) ? skillName.slice(prefix.length) : skillName;
}

/** Open a contributed skill's SKILL.md in the shared preview dock. */
async function openSkill(skill) {
  if (!skill?.id) return;
  try {
    const data = await api(`/api/skills/directory/${encodeURIComponent(skill.id)}/content`);
    emit('preview', {
      path: `skills/${skill.id}/SKILL.md`,
      name: 'SKILL.md',
      skillId: skill.id,
      skillName: data.name || skill.name,
      scope: data.scope || 'workspace',
      readOnly: data.editable !== true,
    });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({
        severity: 'error',
        summary: 'Could not open skill',
        detail: friendlyError(e, 'Try again.'),
        life: 4000,
      });
    }
  }
}

function toggle(id) { expanded.value = expanded.value === id ? '' : id; }
function shortHash(hash) { return hash ? hash.slice(0, 10) : ''; }
function skillCountLabel(n) { return n === 1 ? '1 skill' : `${n} skills`; }
</script>

<template>
  <WsPanel v-model:open="open" panel-id="plugins" title="Plugins" :count="plugins.length || null"
           hint="Pick a plugin from the Store and it installs in one click. Toggle it on or off here to control all of its skills together."
           :busy="loading" :error="error" @retry="load" :width="272">
    <template #search>
      <input v-model="query" type="text" placeholder="Search plugins" aria-label="Search plugins"
             class="panel-search" />
    </template>
    <template #actions>
      <WsIconButton icon="refresh" label="Refresh plugins" :disabled="catalogState === 'loading' || loading"
                    @click="refreshAll" />
      <WsIconButton icon="plus" label="Install plugin folder" :disabled="!!busy" @click="install" />
    </template>

    <!-- Edge-to-edge underline tabs matching AgentEditorDialog's tab language. -->
    <div class="tabs" role="tablist">
      <button type="button" role="tab" class="tab" :class="{ on: tab === 'store' }"
              :aria-selected="tab === 'store' ? 'true' : 'false'" @click="tab = 'store'">
        Store
      </button>
      <button type="button" role="tab" class="tab" :class="{ on: tab === 'installed' }"
              :aria-selected="tab === 'installed' ? 'true' : 'false'" @click="tab = 'installed'">
        Installed<span v-if="plugins.length" class="tab-count">{{ plugins.length }}</span>
      </button>
    </div>

    <!-- ── STORE ─────────────────────────────────────────────────────── -->
    <template v-if="tab === 'store'">
      <div v-if="catalogState === 'loading'" class="store-skeletons" aria-hidden="true">
        <div v-for="n in 3" :key="n" class="skeleton-card" :style="{ '--i': n }">
          <span class="skel-bar skel-title" />
          <span class="skel-bar skel-line" />
          <span class="skel-bar skel-short" />
        </div>
      </div>
      <div v-else-if="catalogState === 'error'" class="store-error" role="alert">
        <WsIcon name="exclamation-circle" :size="14" class="store-error-icon" />
        <span class="store-error-text">{{ catalogError }}</span>
        <button type="button" class="store-retry" @click="loadCatalog(true)">Try again</button>
      </div>
      <WsPanelEmpty v-else-if="!filteredCatalog.length && query" icon="search" label="No matches"
                    hint="No plugins match your search." />
      <WsPanelEmpty v-else-if="!catalog.length" icon="box" label="The store is empty"
                    hint="No plugins are published yet. You can still install one from a folder." />
      <template v-else>
        <ul class="plugin-list">
          <li v-for="entry in filteredCatalog" :key="entry.name" class="plugin-card">
            <div class="card-top">
              <WsIcon name="box" :size="14" :class="isInstalled(entry) ? 'led-on' : 'led-muted'" class="card-icon" />
              <span class="card-title ws-truncate" :title="entry.displayName || entry.name">
                {{ entry.displayName || entry.name }}
              </span>
              <span v-if="entry.version" class="ver-tag">{{ entry.version }}</span>
            </div>
            <p v-if="entry.description" class="card-desc" :title="entry.description">
              {{ entry.description }}
            </p>
            <div class="card-foot">
              <span class="card-meta ws-truncate" :title="entry.author || entry.category || ''">
                {{ entry.author || entry.category || '' }}
              </span>
              <WsButton v-if="hasUpdate(entry)" type="button" variant="secondary" size="sm"
                        class="install-btn" :disabled="!!busy"
                        @click.stop="installFromCatalog(entry)">
                {{ busy === entry.name ? 'Updating…' : 'Update' }}
              </WsButton>
              <WsButton v-else-if="isInstalled(entry)" type="button" variant="secondary" size="sm"
                        class="install-btn install-btn-quiet" disabled>
                Installed
              </WsButton>
              <WsButton v-else type="button" variant="primary" size="sm"
                        class="install-btn" :disabled="!!busy"
                        @click.stop="installFromCatalog(entry)">
                {{ busy === entry.name ? 'Installing…' : 'Install' }}
              </WsButton>
            </div>
          </li>
        </ul>
      </template>
    </template>

    <!-- ── INSTALLED ─────────────────────────────────────────────────── -->
    <template v-else>
      <WsPanelEmpty v-if="query && !filtered.length" icon="search" label="No matches"
                    hint="No plugins match your search." />
      <WsPanelEmpty v-else-if="!filtered.length" icon="box" label="No plugins installed"
                    hint="Pick one from the Store tab, or install a plugin folder you have locally."
                    cta-label="Install from folder…" cta-variant="primary" @cta="install" />
      <template v-else>
        <ul class="plugin-list">
          <li v-for="p in filtered" :key="p.id" class="plugin-card plugin-card--installed"
              :class="{ 'plugin-card--open': expanded === p.id }">
            <div class="row-main" :class="{ 'row-off': p.enabled === false }" role="button" tabindex="0"
                 :aria-expanded="expanded === p.id ? 'true' : 'false'"
                 :aria-label="`${expanded === p.id ? 'Collapse' : 'Show'} skills from ${p.name}`"
                 @click="toggle(p.id)"
                 @keydown.enter="toggle(p.id)" @keydown.space.prevent="toggle(p.id)">
              <div class="card-top">
                <WsIcon name="box" :size="14" :class="p.enabled === false ? 'led-muted' : 'led-on'" class="card-icon" />
                <span class="card-title ws-truncate" :title="p.name">{{ p.name }}</span>
                <span v-if="p.version" class="ver-tag">{{ p.version }}</span>
                <Switch :modelValue="p.enabled !== false" class="row-switch"
                        :title="p.enabled === false ? 'Enable — its skills become available to agents' : 'Disable — its skills are hidden, nothing is deleted'"
                        :aria-label="`${p.enabled === false ? 'Enable' : 'Disable'} ${p.name}`"
                        :disabled="busy === p.id" @click.stop
                        @update:modelValue="setEnabled(p)" />
              </div>
              <p v-if="p.description" class="card-desc" :title="p.description">
                {{ p.description }}
              </p>
              <div class="card-foot card-foot--installed">
                <span class="card-stats">
                  <WsIcon name="chevron-right" :size="11" class="ws-chev card-chev"
                          :data-open="String(expanded === p.id)" />
                  <span class="ws-truncate">
                    {{ skillCountLabel(p.skillIds?.length || 0) }}<template v-if="p.license"> · {{ p.license }}</template>
                  </span>
                </span>
                <WsIconButton icon="trash" label="Remove plugin" small danger class="act-reveal"
                              :disabled="busy === p.id" @click.stop="remove(p)" />
              </div>
              <p v-if="showSource && (p.source || p.hash)" class="card-source ws-truncate" :title="p.source">
                {{ p.source }}<template v-if="p.hash"> · {{ shortHash(p.hash) }}</template>
              </p>
            </div>
            <div v-if="expanded === p.id" class="skill-drawer">
              <ul class="skill-list">
                <li v-for="s in pluginSkills(p)" :key="s.id" class="skill-item">
                  <button type="button" class="skill-btn"
                          :title="s.description ? `${s.name} — ${s.description}` : s.name"
                          @click.stop="openSkill(s)">
                    <WsIcon name="bolt" :size="12" :class="p.enabled === false ? 'led-muted' : 'led-on'" class="skill-icon" />
                    <span class="skill-name ws-truncate">{{ displaySkillName(s.name, p.name) }}</span>
                  </button>
                </li>
                <li v-if="!pluginSkills(p).length" class="skill-empty">No skills recorded</li>
              </ul>
            </div>
          </li>
        </ul>

        <div class="installed-foot">
          <button type="button" class="src-card" :disabled="!!busy" @click="install">
            <WsIcon name="folder-open" :size="13" />
            Install from folder…
          </button>
          <button type="button" class="foot-link" @click="showSource = !showSource">
            {{ showSource ? 'Hide source details' : 'Show source details' }}
          </button>
        </div>
      </template>
    </template>
  </WsPanel>
</template>

<style scoped>
/* Tabs: edge-to-edge underline bar matching AgentEditorDialog (2px primary
   indicator, hairline bottom, WsPanel count pill). */
.tabs {
  display: flex; gap: 2px;
  margin: -8px -8px 10px;
  padding: 0 8px;
  border-bottom: 1px solid var(--ws-border);
}
.tab {
  position: relative; flex: 1;
  display: inline-flex; align-items: center; justify-content: center; gap: 6px;
  border: 0; background: none; cursor: pointer;
  padding: 9px 10px;
  font-size: var(--ws-fs-12); font-weight: 600; line-height: 1;
  font-family: var(--ws-font-ui); color: var(--ws-muted);
  transition: color var(--ws-dur-fast) ease;
}
.tab:hover { color: var(--ws-ink); }
.tab.on { color: var(--ws-ink); }
.tab.on::after {
  content: ''; position: absolute; left: 8px; right: 8px; bottom: -1px;
  height: 2px; border-radius: 2px 2px 0 0; background: var(--ws-primary);
}
.tab-count {
  padding: 0 6px; border-radius: 999px;
  background: var(--ws-surface-100); color: var(--ws-muted);
  font-size: var(--ws-fs-11); font-weight: 500; line-height: 16px;
  font-variant-numeric: tabular-nums;
}

/* Store loading skeletons: mirrors WsPanel ghost pulse rhythm. */
.store-skeletons { display: flex; flex-direction: column; gap: 6px; padding: 2px 0; }
.skeleton-card {
  display: flex; flex-direction: column; gap: 6px;
  padding: 10px 12px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
  animation: pluginSkelPulse 2.2s ease-in-out calc(var(--i) * .18s) infinite;
}
.skel-bar { display: block; height: 8px; border-radius: 999px; background: var(--ws-surface-100); }
.skel-title { width: 52%; height: 10px; }
.skel-line { width: 88%; }
.skel-short { width: 38%; }
@keyframes pluginSkelPulse { 0%, 100% { opacity: .45; } 50% { opacity: 1; } }

/* Store error banner: matches WsPanel .ws-panel-error tokens. */
.store-error {
  display: flex; align-items: flex-start; gap: 8px;
  padding: 8px 10px;
  border: 1px solid color-mix(in srgb, var(--ws-error) 25%, transparent);
  border-radius: var(--ws-radius-md);
  background: color-mix(in srgb, var(--ws-error) 6%, transparent);
  color: var(--ws-error); font-size: var(--ws-fs-12); line-height: 1.4;
}
.store-error-icon { flex: none; margin-top: 2px; }
.store-error-text { flex: 1; min-width: 0; }
.store-retry {
  flex: none; border: 0; background: none; padding: 2px 6px;
  color: var(--ws-error); font-size: var(--ws-fs-12); font-weight: 600;
  font-family: var(--ws-font-ui); border-radius: var(--ws-radius-sm); cursor: pointer;
}
.store-retry:hover { background: color-mix(in srgb, var(--ws-error) 10%, transparent); }

/* Unified plugin cards (Store + Installed) using full dock width cleanly. */
.plugin-list {
  list-style: none; margin: 0; padding: 2px 0 6px;
  display: flex; flex-direction: column; gap: 6px;
}
.plugin-card {
  display: flex; flex-direction: column; gap: 6px;
  padding: 10px 12px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
  background: var(--ws-surface);
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.plugin-card:not(.plugin-card--installed):hover {
  border-color: color-mix(in srgb, var(--ws-primary) 35%, var(--ws-border));
  background: var(--ws-surface-50);
}
.plugin-card--installed { padding: 0; gap: 0; overflow: hidden; }
.plugin-card--open {
  border-color: color-mix(in srgb, var(--ws-primary) 30%, var(--ws-border));
}

.row-main {
  display: flex; flex-direction: column; gap: 6px;
  padding: 10px 12px; width: 100%;
  text-align: left; cursor: pointer;
  transition: background var(--ws-dur-fast) ease;
}
.row-main:hover { background: var(--ws-surface-50); }
.row-main:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; }
.row-off .card-icon,
.row-off .card-title,
.row-off .ver-tag,
.row-off .card-desc,
.row-off .card-stats,
.row-off .card-source { opacity: .55; }

.card-top { display: flex; align-items: center; gap: 7px; min-width: 0; }
.card-icon { flex: none; }
.led-on { color: var(--ws-primary); }
.led-muted { color: var(--ws-muted); }
.card-title {
  flex: 1; min-width: 0;
  font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink);
  line-height: 1.3;
}
.ver-tag {
  flex: none;
  padding: 1px 6px; border-radius: var(--ws-radius-sm);
  background: var(--ws-surface-100); color: var(--ws-muted);
  font: 400 var(--ws-fs-11)/1.4 var(--ws-font-mono);
  font-variant-numeric: tabular-nums;
}
.row-switch { flex: none; margin-left: 2px; }

.card-desc {
  margin: 0;
  font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 1.45;
  display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical;
  overflow: hidden;
}

.card-foot {
  display: flex; align-items: center; justify-content: space-between; gap: 8px;
  padding-top: 2px; min-width: 0;
}
.card-foot--installed { min-height: 24px; padding-top: 0; }
.card-meta {
  flex: 1; min-width: 0;
  font-size: var(--ws-fs-12); color: var(--ws-faint);
}
.card-stats {
  flex: 1; min-width: 0;
  display: inline-flex; align-items: center; gap: 5px;
  font-size: var(--ws-fs-12); color: var(--ws-muted);
  font-variant-numeric: tabular-nums;
}
.card-chev { flex: none; color: var(--ws-faint); }
.card-source {
  margin: 0; padding-top: 2px;
  font-size: var(--ws-fs-11); font-family: var(--ws-font-mono);
  color: var(--ws-faint);
}
.install-btn { flex: none; }
.install-btn-quiet { color: var(--ws-muted); }

/* Expanded skills drawer inside an installed plugin card. */
.skill-drawer {
  border-top: 1px solid var(--ws-border);
  background: var(--ws-bg);
  padding: 6px;
}
.skill-list {
  list-style: none; margin: 0; padding: 0;
  display: flex; flex-direction: column; gap: 1px;
}
.skill-item { min-width: 0; }
.skill-btn {
  display: flex; align-items: center; gap: 7px; width: 100%;
  padding: 5px 8px; border: 0; border-radius: var(--ws-radius-sm);
  background: none; color: var(--ws-muted); text-align: left;
  font-size: var(--ws-fs-12); font-family: var(--ws-font-ui);
  cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.skill-btn:hover, .skill-btn:focus-visible {
  background: var(--ws-surface-100); color: var(--ws-ink);
}
.skill-btn:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; }
.skill-icon { flex: none; }
.skill-name { flex: 1; min-width: 0; font-family: var(--ws-font-mono); }
.skill-empty {
  padding: 4px 8px; font-size: var(--ws-fs-12);
  color: var(--ws-muted); opacity: .75; font-style: italic;
}

/* Installed footer: quiet dashed folder action (same .src-card pattern as
   McpPanel, AgentsPanel, PlaybooksPanel) + optional source details link. */
.installed-foot {
  display: flex; flex-direction: column; gap: 8px;
  padding: 6px 0 10px;
}
.src-card {
  display: flex; align-items: center; justify-content: center; gap: 6px;
  height: 34px; width: 100%; cursor: pointer;
  color: var(--ws-muted); background: none;
  border: 1px dashed var(--ws-border); border-radius: var(--ws-radius-lg);
  font-size: var(--ws-fs-12); font-weight: 500; font-family: var(--ws-font-ui);
  transition: color var(--ws-dur-fast) ease, border-color var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.src-card:hover:not(:disabled) { color: var(--ws-ink); border-color: var(--ws-muted); }
.src-card:active:not(:disabled) { transform: scale(.985); }
.src-card:disabled { opacity: .45; cursor: not-allowed; }
.foot-link {
  align-self: flex-start; border: 0; background: none; padding: 0 2px; cursor: pointer;
  color: var(--ws-muted); font-size: var(--ws-fs-12); font-family: var(--ws-font-ui);
}
.foot-link:hover { color: var(--ws-ink); text-decoration: underline; }

@media (hover: hover) {
  .act-reveal { opacity: 0; }
  .plugin-card:hover .act-reveal, .plugin-card:focus-within .act-reveal { opacity: 1; }
}

.panel-search {
  width: 100%; background: none; border: 0; outline: none;
  font-size: var(--ws-fs-13); color: var(--ws-ink);
  font-family: var(--ws-font-ui);
}
.panel-search::placeholder { color: var(--ws-muted); }

@media (prefers-reduced-motion: reduce) {
  .skeleton-card { animation: none; opacity: .55; }
}
</style>
