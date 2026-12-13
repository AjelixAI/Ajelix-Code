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
  Plugin bundles are managed in the Plugins panel. Skills contributed by a
  plugin appear here like any other, labelled with the plugin they came from —
  this panel answers "which skills can agents use", that one answers "what did
  I install".
-->
<script setup>
import { ref, computed, useTemplateRef, defineAsyncComponent } from 'vue';
import { useToast } from '../ui/toast.js';
import { useConfirm } from '../ui/confirm.js';
import { useChatStore } from '../stores/chat.js';
import { api, ApiError, ApiUnauthorized, friendlyError } from '../utils/api.js';
import { usePanelFeed } from '../composables/usePanelFeed.js';
import { WsChip, WsDialog, WsIcon, WsIconButton, WsInput, WsButton, WsMenu, WsMenuItem, WsMenuDivider } from '../ui/index.js';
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
// A plugin is ONE row in the Plugins panel, not fourteen rows here. Its skills
// are internals: listing them turned a tidy "install a plugin" mental model
// into a wall of `remotion:*` entries the user never chose individually.
// They stay reachable behind an explicit toggle for anyone who needs the raw
// list (debugging a bundle, checking what it actually shipped).
const showPluginSkills = ref(false);
const rows = computed(() => available.value.filter(s => showPluginSkills.value || !s.plugin));
/** Plugin-contributed skills exist but are hidden right now. */
const hiddenPluginSkills = computed(() => available.value.filter(s => s.plugin).length);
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
    // Read the archive in the renderer and send it through the app transport.
    // The old code POSTed FormData to `/api/skills/custom/zip`, which this build
    // has no handler for — `/api/*` is served by the local dispatcher, not HTTP,
    // so a raw `fetch` never reached the backend and the upload could not work.
    const buffer = await zipFile.value.arrayBuffer();
    const bytes = Array.from(new Uint8Array(buffer));
    await api('/api/skills/custom/zip', {
      method: 'POST',
      body: { name, description: (f.description || '').trim() || undefined, bytes },
    });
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

async function addCustom() {
  const f = customForm.value;
  const name = (f.name || '').trim().toLowerCase();
  if (!name || !f.githubUrl?.trim() || customBusy.value) return;
  customBusy.value = true;
  customError.value = '';
  try {
    // GitHub ingest downloads and extracts a whole repo server-side, so it is
    // legitimately slow — but a spinner that never resolves is worse than a
    // clear timeout. 90s is well past a normal repo and short enough that a
    // stuck request surfaces while the dialog is still open.
    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), 90_000);
    try {
      await api('/api/skills/custom', {
        method: 'POST',
        signal: ctrl.signal,
        body: { name, description: (f.description || '').trim() || `Custom skill ${name}`, githubUrl: f.githubUrl.trim() },
      });
    } finally { clearTimeout(timer); }   // never leave a pending abort behind
    lastDirLoadedAt = 0;                 // bust the directory TTL
    customOpen.value = false;
    toast.add({ severity: 'success', summary: `${name} added to your team's skills`, detail: 'Install it into a project from the gallery', life: 4500 });
    await load();
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      customError.value = e?.name === 'AbortError'
        ? 'The import took too long and was stopped. Check the GitHub URL points at ONE skill folder (the one containing SKILL.md), then try again.'
        : friendlyError(e, 'Could not add the skill — please try again.');
    }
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
  events: ['aj:skills-changed', 'aj:plugins-changed'],
  ttlMs: 0,
  errorMessage: 'Could not load skills',
  enabled: () => !!projectId.value,   // startup race: no project yet → skip (watcher refires on arrival)
  watchSources: [open, projectId, activeAgentKey],
  fetch: async ({ force = false } = {}) => {
    const pid = projectId.value;
    const key = activeAgentKey.value;
    // Fetch the selected agent's installed skills whenever one is chosen. This
    // used to be skipped for the internal 'workspace' agent (it had none); that
    // agent is gone and 'general-agent' is a real definition that may carry
    // agent-scoped skills, so the call always runs (an empty list is cheap).
    const aReq = key
      ? api(`/api/skills/agent/${encodeURIComponent(key)}/installed`).catch(() => [])
      : Promise.resolve([]);
    const useDirCache = !force && Date.now() - lastDirLoadedAt < DIR_TTL_MS && available.value.length;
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
  // Turning the switch OFF used to DELETE the skill from the shared catalog —
  // every project and every agent lost it, with no undo. It is now a
  // reversible disable, so there is nothing destructive to confirm: flip it,
  // flip it back.
  void doUninstall(name);
}

async function doUninstall(name) {
  const pid = projectId.value;
  if (!pid || busy.value) return;
  busy.value = name;
  try {
    await api(`/api/skills/uninstall/${encodeURIComponent(name)}?projectId=${pid}`, { method: 'DELETE' });
    installed.value = installed.value.filter(s => s.name !== name);
    toast.add({ severity: 'success', summary: `${name} turned off`, detail: 'Agents no longer use it. Turn it back on any time.', life: 4000 });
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

/**
 * Open a skill's SKILL.md in the SHARED preview dock — the same editor that
 * already edits workspace markdown, so there is one editing surface rather than
 * a bespoke modal.
 *
 * Official/tenant-wide skills are read-only in place (writing there would change
 * every tenant's copy), but the preview still offers Edit: the first edit forks
 * the skill into this workspace and switches the dock to that copy. The fork
 * keeps the NAME, and the resolver prefers the nearer layer, so the copy shadows
 * the original with no extra rule.
 */
/**
 * Save an official/tenant-wide skill's edit as a NEW skill.
 *
 * The original stays untouched — platform-owned content is never written. The
 * server copies the skill's whole folder (supporting files included) and writes
 * the edited SKILL.md into the copy, under a distinct name ("pdf (edited)"), so
 * the user can see exactly what they created instead of a same-name row that is
 * indistinguishable from the original.
 *
 * Resolves to the new copy's target so the dock retargets to it; a later Save
 * then writes to the copy, which IS editable in place.
 */
async function forkSkillForEdit(s, markdown) {
  try {
    const res = await api(`/api/skills/directory/${s.id}/fork`, {
      method: 'POST',
      body: { markdown },
    });
    // Invalidate the directory cache so the new copy appears immediately.
    lastDirLoadedAt = 0;
    await load();
    const data = await api(`/api/skills/directory/${res.id}/content`);
    toast.add({
      severity: 'success',
      summary: `Saved as “${res.name}”`,
      detail: 'The original is unchanged — this copy is yours to edit.',
      life: 5000,
    });
    return {
      path: `.skills/${data.name}/SKILL.md`,
      scope: data.scope || 'org',
      content: data.skillMd,
      // The dock adopts the copy as the file it is editing from now on.
      id: res.id,
      name: data.name,
    };
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({ severity: 'error', summary: 'Could not save the copy',
        detail: friendlyError(e, 'Try again.'), life: 4000 });
    }
    return null;
  }
}

async function viewSkill(s) {
  try {
    const data = await api(`/api/skills/directory/${s.id}/content`);
    const scope = data.scope || 'org';
    emit('preview', {
      // The real layout is `skills/{id}/SKILL.md` inside the workspace store.
      // The old value followed a Cloud-era `.skills/{name}/` convention that
      // this build never creates, so the preview always failed with "This file
      // isn't in the workspace." The id is the folder name.
      path: `skills/${s.id}/SKILL.md`,
      name: 'SKILL.md',
      skillId: s.id,
      skillName: data.name,
      scope,
      // A workspace row is ours to edit in place; anything else forks first.
      readOnly: data.editable !== true,
      // Only meaningful while read-only: Edit forks into this workspace.
      forkForEdit: data.editable === true ? null : (markdown) => forkSkillForEdit(s, markdown),
      // Persist edited SKILL.md straight to the skill store instead of letting
      // FilePreview fall through to `/api/storage/upload` (which writes into the
      // active project folder and leaves the workspace skill untouched).
      saveOverride: data.editable === true
        ? async (markdown) => {
          await api(`/api/skills/directory/${s.id}`, {
            method: 'PUT',
            body: { content: markdown },
          });
          lastDirLoadedAt = 0;
          void load();
          window.dispatchEvent(new CustomEvent('aj:skills-changed', { detail: { name: data.name || s.name } }));
          toast.add({ severity: 'success', summary: 'Skill saved', detail: 'SKILL.md updated.', life: 3000 });
        }
        : null,
    });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Could not open skill', detail: friendlyError(e, 'Try again.'), life: 4000 });
  }
}

defineExpose({ load });
</script>

<template>
  <WsPanel v-model:open="open" panel-id="skills" title="Skills" :count="installed.length || null"
           hint="Skills installed here apply to this project only. Agent skill overrides any project skill of the same name while the agent works in this project."
           :busy="loading" :error="error" @retry="load" :width="272">
    <template #search>
      <input v-model="query" type="text" placeholder="Search skills" aria-label="Search skills"
             class="panel-search" />
    </template>
    <template #actions>
      <!-- Add skill: a 3-option menu, not a modal. The old gallery dialog
           re-listed this same panel as cards and only added the source
           buttons — two renderings of one list. -->
      <WsMenu align="right">
        <template #trigger="{ toggle: tgl, open: mo }">
          <WsIconButton icon="plus" label="Add skill" :aria-expanded="mo" @click="tgl" />
        </template>
        <template #default="{ close }">
          <WsMenuItem icon="download" @click="close(); openCustomMode('github')">From GitHub</WsMenuItem>
          <WsMenuItem icon="box" @click="close(); openCustomMode('zip')">Upload .zip</WsMenuItem>
          <WsMenuDivider />
          <WsMenuItem icon="pencil" @click="close(); openCustomMode('manual')">Write manually</WsMenuItem>
        </template>
      </WsMenu>
    </template>

    <!-- No active project: the startup race / empty workspace -->
    <WsPanelEmpty v-if="!projectId" icon="bolt" label="No project open"
                  hint="Open or create a project to manage its skills." />
    <!-- No matches anywhere while searching -->
    <WsPanelEmpty v-else-if="query && !filteredRows.length" icon="search" label="No matches"
                  hint="No skills match your search." />
    <!-- One flat list — every org skill; the switch IS "installed in this
         project" (on = active, off = not installed). -->
    <template v-else-if="!filteredRows.length && hiddenPluginSkills">
      <WsPanelEmpty icon="box" label="No skills of your own"
                    hint="Skills you write appear here. Plugin skills are managed in the Plugins panel." />
      <div class="section-foot">
        <button type="button" class="foot-link" @click="showPluginSkills = true">
          Show {{ hiddenPluginSkills }} plugin {{ hiddenPluginSkills === 1 ? 'skill' : 'skills' }}
        </button>
      </div>
    </template>
    <WsPanelEmpty v-else-if="!filteredRows.length" icon="bolt" label="No skills yet"
                  hint="Browse the gallery or add your own from GitHub."
                  cta-label="Add skill" cta-variant="primary" @cta="openCustomMode('github')" />
    <template v-else>
      <ul class="rows">
        <li v-for="s in filteredRows" :key="s.id" class="row-item">
          <div class="row-main" role="button" tabindex="0" :aria-label="`Open ${s.name}`"
               @click="viewSkill(s)" @keydown.enter="viewSkill(s)" @keydown.space.prevent="viewSkill(s)">
            <span class="row-leading">
              <WsIcon name="bolt" :size="14" :class="installedNames.has(s.name) ? 'led-on' : 'led-off'" />
            </span>
            <span class="row-body">
              <span class="row-title-row">
                <!-- Both lines truncate (.ws-truncate), so hover is the only way
                     to read the full text. PrimeVue tooltip (top, showDelay 0)
                     matches Cloud Chat's SkillsPanel, WsPanel's hint, and
                     AgentEditorDialog; the native `title` stays as fallback. -->
                <span class="row-title ws-truncate" :title="s.name"
                      v-tooltip.top="{ value: s.name, showDelay: 0 }">{{ s.name }}</span>
                <WsChip v-if="s.isFeatured" title="Featured" class="featured-chip">Featured</WsChip>
              </span>
              <span v-if="s.description" class="row-desc ws-truncate" :title="s.description"
                    v-tooltip.top="{ value: s.description, showDelay: 0 }">{{ s.description }}</span>
              <span v-if="s.plugin" class="row-desc ws-truncate plugin-origin" :title="`via ${s.plugin}`"
                    v-tooltip.top="{ value: `via ${s.plugin}`, showDelay: 0 }">via {{ s.plugin }}</span>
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
      <div v-if="hiddenPluginSkills" class="section-foot">
        <button type="button" class="foot-link" @click="showPluginSkills = !showPluginSkills">
          {{ showPluginSkills
            ? `Hide ${hiddenPluginSkills} plugin ${hiddenPluginSkills === 1 ? 'skill' : 'skills'}`
            : `Show ${hiddenPluginSkills} plugin ${hiddenPluginSkills === 1 ? 'skill' : 'skills'}` }}
        </button>
      </div>
    </template>
  </WsPanel>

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

.plugin-origin { opacity: .7; font-size: var(--ws-fs-11); }
.section-foot { padding: 8px 16px 12px; }
.foot-link {
  border: 0; background: none; padding: 0; cursor: pointer;
  color: var(--ws-muted); font-size: var(--ws-fs-12); font-family: var(--ws-font-ui);
}
.foot-link:hover { color: var(--ws-ink); text-decoration: underline; }
</style>
