<!--
  SkillsPanel — per-project skills manager (right dock). Rebuilt on the Ws
  design system: WsPanel frame + WsRow rows; ALL data logic preserved from
  the previous version (usePanelFeed lifecycle, directory TTL, optimistic
  install/uninstall, org-manager delete).
  ONE list: the tenant catalog with per-row install state. The switch IS
  install state — on = installed+active in this project, off = not installed.
  Catalog-only skills (never installed here) still open their SKILL.md
  viewer from the name.
  Scope follows the ACTIVE PROJECT (same contract as files). Backend:
  GET  /api/skills/installed?projectId={id}
  GET  /api/skills/directory?q=&category=
  POST /api/skills/install {skillId, projectId}
  DEL  /api/skills/uninstall/{name}?projectId={id}
-->
<script setup>
import { ref, computed, useTemplateRef, defineAsyncComponent } from 'vue';
import { useToast } from 'primevue/usetoast';
import { useConfirm } from 'primevue/useconfirm';
import { useChatStore } from '../stores/chat.js';
import { api, ApiError, ApiUnauthorized, friendlyError } from '../utils/api.js';
import { usePanelFeed } from '../composables/usePanelFeed.js';
import { WsChip, WsDialog, WsIcon, WsIconButton, WsInput, WsButton } from '../ui/index.js';
import WsPanel from '../panels/WsPanel.vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';
import SkillContentDialog from './SkillContentDialog.vue';
import Switch from './Switch.vue';

const MonacoEditor = defineAsyncComponent(() => import('./MonacoEditor.vue'));

const open = defineModel('open', { type: Boolean, default: true });
// Panel contract: the shell forwards @preview/@editai to every dock panel
// (dynamic <component> drops unbound events). Only FilePanel emits them today;
// declaring here keeps the listeners out of fallthrough attrs (Vue warn).
const emit = defineEmits(['preview', 'editai']);

const chat = useChatStore();
const toast = useToast();
const confirmSvc = useConfirm();

const installed = ref([]);              // [{ name, description }] — THIS project
const agentSkills = ref([]);            // [{ name }] — the ACTIVE agent's own skills
const canManage = ref(false);           // capability:tool:manage — Owner/Admin
const available = ref([]);              // [{ id, name, description, category, isFeatured }]
const busy = ref('');
const contentDialog = useTemplateRef('contentDialog');
const query = ref('');

const galleryOpen = ref(false);
const customOpen = ref(false);
const customBusy = ref(false);
const customError = ref('');
const customForm = ref({ name: '', description: '', githubUrl: '' });
// Source selector: 'github' | 'zip' | 'manual' — three ways in, one destination
// (org library + directory row).
const customMode = ref('github');
const zipFile = ref(null);
const zipInput = useTemplateRef('zipInput');
// Manual editor: Monaco over a starter SKILL.md template.
const manualMd = ref('');
const STARTER_TEMPLATE = `---
name:
description:
version: 1
---

## Instructions
- Write the step-by-step guidance for the agent here.

## Files
- Reference supporting scripts via relative paths (e.g. scripts/run.py).
`;
function openCustomMode(mode) {
  customMode.value = mode;
  customForm.value = { name: '', description: '', githubUrl: '' };
  zipFile.value = null;
  customError.value = '';
  manualMd.value = mode === 'manual' ? STARTER_TEMPLATE : '';
  customOpen.value = true;
}
function pickZip(e) {
  zipFile.value = e.target.files?.[0] || null;
  // Derive the name from the filename when the user hasn't typed one.
  if (zipFile.value && !customForm.value.name.trim()) {
    const base = zipFile.value.name.replace(/\.zip$/i, '');
    customForm.value.name = base.replace(/[^A-Za-z0-9._-]/g, '-').toLowerCase();
  }
}
async function submitCustom() {
  if (customMode.value === 'github') return addCustom();
  if (customMode.value === 'zip') return addCustomZip();
  return addCustomManual();
}

const projectId = computed(() => chat.activeProject?.id || '');
const activeAgentKey = computed(() => chat.activeAgent || '');

const installedNames = computed(() => new Set(installed.value.map(s => s.name)));
// ONE list = the catalog, annotated with install state, in the server's
// curated order (official/featured already lead there). No client-side
// sorting: order stability beats cleverness in a 272px dock.
const rows = computed(() => [...available.value]);
const filteredRows = computed(() => {
  const q = query.value.trim().toLowerCase();
  if (!q) return rows.value;
  return rows.value.filter(s =>
    s.name.toLowerCase().includes(q) || (s.description || '').toLowerCase().includes(q));
});

// ── Add skill: the gallery (agent/MCP/playbooks pattern) ──────────────────
// Catalog skills as cards + "Custom skill" as the quiet dashed default.
async function addCustomZip() {
  const f = customForm.value;
  const name = (f.name || '').trim().toLowerCase();
  if (!name || !zipFile.value || customBusy.value) return;
  customBusy.value = true;
  customError.value = '';
  try {
    const dfd = new FormData();
    dfd.append('name', name);
    if ((f.description || '').trim()) dfd.append('description', f.description.trim());
    dfd.append('file', zipFile.value);
    const r = await fetch('/api/skills/custom/zip', { method: 'POST', body: dfd, credentials: 'include' });
    if (!r.ok) {
      const data = await r.json().catch(() => null);
      throw new Error(data?.error || `Upload failed (${r.status})`);
    }
    lastDirLoadedAt = 0;
    customOpen.value = false;
    toast.add({ severity: 'success', summary: `${name} added to your team's skills`, detail: 'Install it into a project from the gallery', life: 4500 });
    await load();
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) customError.value = e instanceof ApiError ? e.message : (e.message || 'Could not import the skill.');
  } finally { customBusy.value = false; }
}

async function addCustomManual() {
  const f = customForm.value;
  const name = (f.name || '').trim().toLowerCase();
  if (!name || customBusy.value) return;
  customBusy.value = true;
  customError.value = '';
  try {
    await api('/api/skills/custom/manual', {
      method: 'POST',
      body: { name, description: (f.description || '').trim() || `Custom skill ${name}`, markdown: manualMd.value },
    });
    lastDirLoadedAt = 0;
    customOpen.value = false;
    toast.add({ severity: 'success', summary: `${name} added to your team's skills`, detail: 'Install it into a project from the gallery', life: 4500 });
    await load();
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) customError.value = friendlyError(e, 'Could not create the skill.');
  } finally { customBusy.value = false; }
}
function openGallery() {
  galleryOpen.value = true;
  customError.value = '';
}
async function addCustom() {
  const f = customForm.value;
  const name = (f.name || '').trim().toLowerCase();
  if (!name || !f.githubUrl?.trim() || customBusy.value) return;
  customBusy.value = true;
  customError.value = '';
  try {
    await api('/api/skills/custom', {
      method: 'POST',
      body: { name, description: (f.description || '').trim() || `Custom skill ${name}`, githubUrl: f.githubUrl.trim() },
    });
    lastDirLoadedAt = 0;                 // bust the directory TTL
    customOpen.value = false;
    toast.add({ severity: 'success', summary: `${name} added to your team's skills`, detail: 'Install it into a project from the gallery', life: 4500 });
    await load();
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) customError.value = friendlyError(e, 'Could not add the skill — please try again.');
  } finally { customBusy.value = false; }
}

// Directory freshness: the tenant catalog is effectively static server-side
// content — refetching the 200-row list on every project/agent switch was
// the bulk of the panel's payload. 60s TTL; install flows patch locally.
// The per-project/agent lists stay TTL-free (they genuinely change).
let lastDirLoadedAt = 0;
const DIR_TTL_MS = 60_000;
const feed = usePanelFeed({
  open,
  eventName: 'aj:skills-changed',
  ttlMs: 0,
  errorMessage: 'Could not load skills',
  enabled: () => !!projectId.value,   // startup race: no project yet → skip (watcher refires on arrival)
  watchSources: [open, projectId, activeAgentKey],
  fetch: async () => {
    const pid = projectId.value;
    const key = activeAgentKey.value;
    // Fetch the selected agent's installed skills whenever one is chosen. This
    // used to be skipped for the internal 'workspace' agent (it had none); that
    // agent is gone and 'general-agent' is a real definition that may carry
    // agent-scoped skills, so the call always runs (an empty list is cheap).
    const aReq = key
      ? api(`/api/skills/agent/${encodeURIComponent(key)}/installed`).catch(() => [])
      : Promise.resolve([]);
    const useDirCache = Date.now() - lastDirLoadedAt < DIR_TTL_MS && available.value.length;
    const [inst, dir, aInst] = await Promise.all([
      api(`/api/skills/installed?projectId=${pid}`),
      useDirCache ? Promise.resolve(available.value) : api('/api/skills/directory?limit=200'),
      aReq,
    ]);
    installed.value = Array.isArray(inst) ? inst : (inst?.items ?? []);
    if (!useDirCache) {
      const dirData = Array.isArray(dir) ? { items: dir } : (dir || {});
      available.value = dirData.items ?? [];
      canManage.value = dirData.canManage === true;
      lastDirLoadedAt = Date.now();
    }
    agentSkills.value = Array.isArray(aInst) ? aInst : [];
  },
});
// usePanelFeed clears its own error before each fetch; alias it for the
// WsPanel error strip (Retry refetches the SAME lifecycle).
const error = feed.error;
const loading = feed.loading;
const load = feed.load;

async function install(skill) {
  const pid = projectId.value;
  if (!pid || busy.value) return;
  busy.value = skill.id;
  try {
    await api('/api/skills/install', { method: 'POST', body: { skillId: skill.id, projectId: pid } });
    // Optimistic: the POST succeeded — mutate the local list instead of a
    // full load(). load() flips the whole panel into the Loading… branch
    // and re-renders everything = the flicker on every install. The only
    // data that changed is THIS project's installed set; we have the row.
    installed.value = [...installed.value.filter(item => item.name !== skill.name), { name: skill.name, description: skill.description }];
    toast.add({ severity: 'success', summary: `${skill.name} installed`, detail: 'Agents in this project can now use it', life: 4000 });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Install failed', detail: friendlyError(e, "This skill couldn't be installed — please try again."), life: 4000 });
  } finally { busy.value = ''; }
}

function uninstall(name) {
  // Turning the switch OFF deletes this project's copy on disk — not just a
  // flag. Any SKILL.md edit made in this project goes with it. The catalog is
  // untouched and the skill can be re-installed from it, but the edit cannot
  // be recovered, so it is worth one confirmation.
  confirmSvc.require({
    header: 'Remove from this project?',
    message: `"${name}" will be deleted from this project, including any changes made to its SKILL.md here. The organization's catalog copy is not affected, and you can install it again.`,
    acceptLabel: 'Remove',
    rejectLabel: 'Cancel',
    accept: () => doUninstall(name),
  });
}

async function doUninstall(name) {
  const pid = projectId.value;
  if (!pid || busy.value) return;
  busy.value = name;
  try {
    await api(`/api/skills/uninstall/${encodeURIComponent(name)}?projectId=${pid}`, { method: 'DELETE' });
    installed.value = installed.value.filter(s => s.name !== name);
    toast.add({ severity: 'success', summary: `${name} removed`, detail: 'Agents in this project no longer see it', life: 4000 });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Remove failed', detail: friendlyError(e, 'Could not remove the skill — please try again.'), life: 4000 });
  } finally { busy.value = ''; }
}

// The switch IS install state: on = installed+active in this project, off =
// not installed. No disabled marker, no two-step flow — the org list is the
// panel; the project is just the switch.
// Org-manager delete: removes the catalog row + org storage folder. The
// backend sweeps project installs (FK-free, folder deletes) — same call
// admins use in the directory. Owners/Admins only (canManage).
function removeSkill(s) {
  confirmSvc.require({
    header: 'Delete skill',
    message: `Delete "${s.name}" from your organization? Projects that installed it lose it too.`,
    acceptLabel: 'Delete',
    rejectLabel: 'Cancel',
    accept: async () => {
      busy.value = s.id;
      try {
        await api(`/api/skills/directory/${s.id}`, { method: 'DELETE' });
        available.value = available.value.filter(x => x.id !== s.id);
        installed.value = installed.value.filter(x => x.name !== s.name);
        toast.add({ severity: 'success', summary: `${s.name} deleted`, detail: 'Removed from the organization and all projects', life: 4000 });
      } catch (e) {
        if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Delete failed', detail: friendlyError(e, 'Could not delete the skill — please try again.'), life: 4000 });
      } finally { busy.value = ''; }
    },
  });
}

function toggleSkill(s) {
  if (installedNames.value.has(s.name)) { uninstall(s.name); return; }
  install(s);
}

function viewSkill(s) {
  contentDialog.value?.open({ name: s.name, source: installedNames.value.has(s.name) ? 'installed' : 'catalog', id: s.id, githubUrl: s.githubUrl });
}

defineExpose({ load });
</script>

<template>
  <WsPanel v-model:open="open" panel-id="skills" title="Skills" :count="installed.length || null"
           :busy="loading" :error="error" @retry="load" :width="272">
    <template #search>
      <input v-model="query" type="text" placeholder="Search skills" aria-label="Search skills"
             class="panel-search" />
    </template>
    <template #actions>
      <WsIconButton icon="plus" label="Add skill" @click="openGallery" />
    </template>

    <!-- No active project: the startup race / empty workspace -->
    <WsPanelEmpty v-if="!projectId" icon="bolt" label="No project open"
                  hint="Open or create a project to manage its skills." />
    <!-- No matches anywhere while searching -->
    <WsPanelEmpty v-else-if="query && !filteredRows.length" icon="search" label="No matches"
                  hint="No skills match your search." />
    <!-- One flat list — every org skill; the switch IS "installed in this
         project" (on = active, off = not installed). -->
    <WsPanelEmpty v-else-if="!filteredRows.length" icon="bolt" label="No skills yet"
                  hint="Browse the gallery or add your own from GitHub."
                  cta-label="Add skill" cta-variant="primary" @cta="openGallery" />
    <ul v-else class="rows">
      <li v-for="s in filteredRows" :key="s.id" class="row-item">
        <div class="row-main" role="button" tabindex="0" :aria-label="`View skill ${s.name}`"
             @click="viewSkill(s)" @keydown.enter="viewSkill(s)" @keydown.space.prevent="viewSkill(s)">
          <span class="row-leading">
            <WsIcon name="bolt" :size="14" :class="installedNames.has(s.name) ? 'led-on' : 'led-off'" />
          </span>
          <span class="row-body">
            <span class="row-title-row">
              <span class="row-title ws-truncate">{{ s.name }}</span>
              <WsChip v-if="s.isFeatured" title="Featured" class="featured-chip">Featured</WsChip>
            </span>
            <span v-if="s.description" class="row-desc ws-truncate">{{ s.description }}</span>
          </span>
          <!-- Switch = installed in this project: on = agents use it,
               off = not installed. -->
          <Switch :modelValue="installedNames.has(s.name)"
                  class="row-switch"
                  :title="installedNames.has(s.name) ? 'Installed — agents in this project use it' : 'Install for this project'"
                  :disabled="busy === s.id || busy === s.name"
                  :aria-label="`${installedNames.has(s.name) ? 'Uninstall' : 'Install'} ${s.name}`"
                  @click.stop
                  @update:modelValue="toggleSkill(s)" />
          <!-- Org-manager delete: removes the skill from the ORG library
               (all projects lose it; project installs are swept too). -->
          <WsIconButton v-if="canManage" icon="trash" label="Delete skill" danger
                        class="row-act" :disabled="busy === s.id || busy === s.name"
                        @click.stop="removeSkill(s)" />
        </div>
      </li>
    </ul>
  </WsPanel>

  <!-- Add skill: the gallery (agent/MCP/playbooks pattern). Catalog skills
       as cards — install-and-enable in one act — and "Custom skill" as the
       quiet dashed default (GitHub ingest, member-allowed). -->
  <WsDialog :open="galleryOpen" width="640px" @close="galleryOpen = false">
    <template #title>
      <span>Add skills</span>
      <span class="dialog-sub">Install into {{ chat.activeProject?.name || 'this project' }} — toggle on to activate</span>
    </template>
    <div class="dlg-col">
      <div class="gallery-scroll">
        <div class="card-grid">
          <button v-for="s in filteredRows" :key="s.id" type="button"
                  :disabled="busy === s.id || busy === s.name"
                  class="card" :class="{ 'card-on': installedNames.has(s.name) }"
                  @click="toggleSkill(s)">
            <span class="card-head">
              <WsIcon name="bolt" :size="14" :class="installedNames.has(s.name) ? 'led-on' : 'led-off'" />
              <span class="card-name ws-truncate">{{ s.name }}</span>
            </span>
            <span v-if="s.description" class="card-desc">{{ s.description }}</span>
            <span class="card-state" :class="installedNames.has(s.name) ? 'state-on' : ''">
              {{ installedNames.has(s.name) ? 'Active in project' : 'Not in project' }}
            </span>
          </button>
        </div>
      </div>
      <div class="src-grid">
        <button type="button" class="src-card" @click="openCustomMode('github')">
          <WsIcon name="download" :size="14" />
          From GitHub
        </button>
        <button type="button" class="src-card" @click="openCustomMode('zip')">
          <WsIcon name="box" :size="14" />
          Upload .zip
        </button>
        <button type="button" class="src-card" @click="openCustomMode('manual')">
          <WsIcon name="pencil" :size="14" />
          Write manually
        </button>
      </div>
    </div>
  </WsDialog>

  <!-- Custom skill: GitHub URL + name + description → ingested into org
       storage and the tenant catalog (member-allowed). -->
  <WsDialog :open="customOpen" :dismissible="!customBusy" width="480px" @close="!customBusy && (customOpen = false)">
    <template #title>
      <span>Add a custom skill</span>
      <span class="dialog-sub">
        {{ customMode === 'github' ? 'From a public GitHub folder with a SKILL.md'
         : customMode === 'zip' ? 'From a ZIP archive with a SKILL.md'
         : 'Write the SKILL.md right here' }}
      </span>
    </template>
    <div class="dlg-col">
      <div class="field">
        <label class="microlabel" for="skill-name">Name</label>
        <WsInput id="skill-name" v-model="customForm.name" placeholder="invoice-parser" :disabled="customBusy" />
      </div>
      <div class="field">
        <label class="microlabel" for="skill-desc">Description</label>
        <WsInput id="skill-desc" v-model="customForm.description" placeholder="What the skill does — agents read this" :disabled="customBusy" />
      </div>

      <!-- GitHub mode -->
      <div v-if="customMode === 'github'" class="field">
        <label class="microlabel" for="skill-url">GitHub folder URL</label>
        <WsInput id="skill-url" v-model="customForm.githubUrl"
                 placeholder="https://github.com/owner/repo/tree/main/skills/my-skill" :disabled="customBusy" />
      </div>

      <!-- ZIP mode -->
      <div v-else-if="customMode === 'zip'" class="field">
        <label class="microlabel" for="skill-zip">ZIP archive</label>
        <input id="skill-zip" ref="zipInput" type="file" accept=".zip" class="file-input" :disabled="customBusy" @change="pickZip" />
        <p class="field-hint">SKILL.md at the ZIP root (or one top-level folder) — supporting files ride along.</p>
      </div>

      <!-- Manual mode: name drives the frontmatter rewrite; editor preloaded -->
      <template v-else>
        <div class="field">
          <label class="microlabel" for="skill-md">SKILL.md</label>
          <div class="monaco-host">
            <MonacoEditor :value="manualMd" language="markdown" @update:value="manualMd = $event" />
          </div>
          <p class="field-hint">Starter template loaded — the name you typed is applied to the frontmatter on save.</p>
        </div>
      </template>

      <p v-if="customError" class="form-error">{{ customError }}</p>
    </div>
    <template #footer>
      <WsButton variant="secondary" size="lg" :disabled="customBusy" @click="customOpen = false">Cancel</WsButton>
      <WsButton variant="primary" size="lg"
                :disabled="customBusy || !customForm.name.trim()
                  || (customMode === 'github' && !customForm.githubUrl.trim())
                  || (customMode === 'zip' && !zipFile)
                  || (customMode === 'manual' && !manualMd.trim())"
                @click="submitCustom">
        {{ customBusy ? 'Adding…' : 'Add skill' }}
      </WsButton>
    </template>
  </WsDialog>

  <SkillContentDialog ref="contentDialog" />
</template>

<style scoped>
/* Rows: WsRow anatomy inlined (this panel needs multi-line rows — the
   38px single-line WsRow doesn't carry a title + desc + 3 trailing
   controls), built from the same token measures. */
.rows { list-style: none; margin: 0; padding: 4px 8px 12px; display: flex; flex-direction: column; gap: 2px; }
.row-item { border-radius: var(--ws-radius-md); }
.row-main {
  display: flex; align-items: flex-start; gap: 10px;
  min-height: 38px; padding: 6px 8px;
  border-radius: var(--ws-radius-md); cursor: pointer;
  color: var(--ws-muted); text-align: left; width: 100%;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.row-main:hover, .row-main:focus-visible { background: var(--ws-surface-50); color: var(--ws-ink); }
.row-main:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; }
.row-leading { flex: none; padding-top: 2px; display: inline-grid; place-items: center; }
.led-on { color: var(--ws-primary); }
.led-off { color: var(--ws-muted); }
.row-body { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 1px; }
.row-title-row { display: flex; align-items: center; gap: 6px; min-width: 0; }
.row-title { font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); min-width: 0; }
.featured-chip { flex: none; padding: 0 5px; font-size: var(--ws-fs-11); font-family: var(--ws-font-ui); }
.row-desc { font-size: var(--ws-fs-12); color: var(--ws-muted); }
.row-switch { flex: none; margin-top: 2px; }
.row-act { flex: none; }
/* Hover-reveal for the admin delete; touch devices keep it visible. */
@media (hover: hover) {
  .row-act { opacity: 0; }
  .row-item:hover .row-act, .row-item:focus-within .row-act { opacity: 1; }
}

/* Search slot input — borderless, hairline row comes from WsPanel */
.panel-search {
  width: 100%; background: none; border: 0; outline: none;
  font-size: var(--ws-fs-13); color: var(--ws-ink);
  font-family: var(--ws-font-ui);
}
.panel-search::placeholder { color: var(--ws-muted); }

/* Gallery dialog (40rem cards grid + 3 dashed sources) */
.dlg-col { display: flex; flex-direction: column; gap: 14px; }
.gallery-scroll { max-height: 50dvh; overflow-y: auto; overflow-x: hidden; padding-right: 4px; }
.card-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
.card {
  display: flex; flex-direction: column; align-items: flex-start; gap: 4px;
  padding: 12px; text-align: left; cursor: pointer;
  background: none; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
  font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.card:hover:not(:disabled) { border-color: var(--ws-primary); background: color-mix(in srgb, var(--ws-primary-light) 30%, transparent); }
.card:active:not(:disabled) { transform: scale(.985); }
.card:disabled { opacity: .5; cursor: not-allowed; }
.card-on { border-color: color-mix(in srgb, var(--ws-primary) 35%, var(--ws-border)); background: color-mix(in srgb, var(--ws-primary-light) 25%, transparent); }
.card-head { display: flex; align-items: center; gap: 8px; width: 100%; min-width: 0; }
.card-name { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); }
.card-desc {
  font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 18px;
  display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden;
}
.card-state { font-size: var(--ws-fs-11); font-weight: 500; color: var(--ws-muted); }
.card-state.state-on { color: var(--ws-primary); }
.src-grid { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 8px; }
.src-card {
  display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 4px;
  height: 60px; cursor: pointer; color: var(--ws-muted);
  background: none; border: 1px dashed var(--ws-border); border-radius: var(--ws-radius-lg);
  font-size: var(--ws-fs-12); font-weight: 500; font-family: var(--ws-font-ui);
  transition: color var(--ws-dur-fast) ease, border-color var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.src-card:hover { color: var(--ws-ink); border-color: var(--ws-muted); }
.src-card:active { transform: scale(.985); }
.src-card:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 2px; }

/* Custom-skill dialog */
.field { display: flex; flex-direction: column; gap: 4px; }
.microlabel {
  font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-muted);
  text-transform: uppercase; letter-spacing: .05em;
}
.field-hint { margin: 0; font-size: var(--ws-fs-11); color: var(--ws-muted); }
.form-error { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-error); }
.file-input { font-size: var(--ws-fs-12); color: var(--ws-muted); }
.monaco-host { height: 224px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md); overflow: hidden; }
.dialog-sub { display: block; margin-top: 1px; font-size: var(--ws-fs-11); font-weight: 400; color: var(--ws-muted); }

</style>
