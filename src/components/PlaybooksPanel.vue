<!--
  PlaybooksPanel — per-project playbooks manager (right dock). Rebuilt on
  the Ws design system: WsPanel frame + row anatomy; ALL data logic preserved
  verbatim (hand-rolled refresh stack, official catalog,
  play-into-chat). A playbook is an AI-authored checklist stored in project
  storage at .ajelix/playbooks/{name}/PLAYBOOK.md; the agent reads and
  executes it step by step (todo panel pre-seeded by the /play endpoint).
  Scope follows the ACTIVE PROJECT (same contract as files). Backend:
  GET    /api/playbooks/installed?projectId={id}
  DELETE /api/playbooks/{name}?projectId={id}
  POST   /api/playbooks/{name}/play {projectId, chatId}
-->
<script setup>
import { ref, computed, watch, onBeforeUnmount, inject } from 'vue';
import { invoke } from '@tauri-apps/api/core';
import { useChatStore } from '../stores/chat.js';
import { useToast } from '../ui/toast.js';
import { useConfirm } from '../ui/confirm.js';
import { api, ApiError, ApiUnauthorized, friendlyError } from '../utils/api.js';
import { WsDialog, WsIcon, WsIconButton, WsButton } from '../ui/index.js';
import WsPanel from '../panels/WsPanel.vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';
import PlaybookScheduleDialog from './PlaybookScheduleDialog.vue';

const open = defineModel('open', { type: Boolean, default: true });
// Panel contract: the shell forwards @preview/@editai to every dock panel
// (dynamic <component> drops unbound events). Only FilePanel emits them today;
// declaring here keeps the listeners out of fallthrough attrs (Vue warn).
const emit = defineEmits(['preview', 'editai']);
const playbooksOpen = open;

const chat = useChatStore();
const toast = useToast();
const confirmSvc = useConfirm();
const shell = inject('ws-shell', null);
const runningIds = computed(() => new Set(shell?.runningPlaybookIds?.value || []));
const isPlaybookRunning = (p) => Boolean(p?.id && runningIds.value.has(p.id));

const installed = ref([]);             // [{ name, description, version, stepCount }]
const official = ref([]);              // Provided by Ajelix: [{ id, name, description, category, updatedAt }]
const loading = ref(false);
const busy = ref('');
const error = ref('');
const query = ref('');
const scheduleTarget = ref(null);

// Native master-detail Runs feed inside the Playbooks dock panel:
// clicking any run opens its full formatted Markdown report in the shared
// FilePreview dock beside this panel (no cramped modal <pre> box).
const panelTab = ref('playbooks');     // 'playbooks' | 'runs'
const allRuns = ref([]);
const runsLoading = ref(false);
const filterPlaybookId = ref('');      // optional single-playbook filter on Runs tab

function openSchedule(p) {
  scheduleTarget.value = p;
}

function formatRunTime(iso) {
  if (!iso) return '';
  try {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    return d.toLocaleString(undefined, {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
    });
  } catch {
    return iso;
  }
}

function formatRunDuration(ms) {
  if (!ms || ms < 1000) return `${ms || 0}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)}s`;
  return `${Math.floor(ms / 60_000)}m ${Math.round((ms % 60_000) / 1000)}s`;
}

function runStatusLabel(status) {
  if (status === 'notified') return 'Alert sent';
  if (status === 'error') return 'Failed';
  if (status === 'cancelled') return 'Cancelled';
  return 'Completed';
}

function openRunReport(rec) {
  if (!rec?.playbookId || !rec?.id) return;
  const label = runStatusLabel(rec.status);
  const when = formatRunTime(rec.startedAt);
  const dur = formatRunDuration(rec.durationMs);
  emit('preview', {
    path: `${rec.playbookId}/${rec.id}.md`,
    name: `${rec.playbookName || 'Playbook'} — Run.md`,
    scope: 'playbook-run',
    readOnly: true,
    metaLabel: `${label} · ${when} · ${dur}`,
  });
}

function isRunPreviewActive(rec) {
  const pf = chat.previewFile;
  return Boolean(pf && pf.scope === 'playbook-run' && pf.path === `${rec.playbookId}/${rec.id}.md`);
}

async function loadAllRuns({ background = false } = {}) {
  if (!background && !allRuns.value.length) runsLoading.value = true;
  try {
    const rows = await invoke('playbook_runs_all', { limit: 60 });
    allRuns.value = Array.isArray(rows) ? rows : [];
  } catch {
    if (!background) allRuns.value = [];
  } finally {
    runsLoading.value = false;
  }
}

function openRunsForPlaybook(p, { openLatest = true } = {}) {
  scheduleTarget.value = null;
  filterPlaybookId.value = p?.id || '';
  panelTab.value = 'runs';
  void loadAllRuns({ background: true }).then(() => {
    if (openLatest && p?.id) {
      const latest = allRuns.value.find(r => r.playbookId === p.id);
      if (latest) openRunReport(latest);
    }
  });
}

const latestRunByPlaybookId = computed(() => {
  const map = new Map();
  for (const r of allRuns.value) {
    if (r?.playbookId && !map.has(r.playbookId)) map.set(r.playbookId, r);
  }
  return map;
});

const filterPlaybookName = computed(() => {
  if (!filterPlaybookId.value) return '';
  const pb = installed.value.find(p => p.id === filterPlaybookId.value);
  if (pb?.name) return pb.name;
  const run = allRuns.value.find(r => r.playbookId === filterPlaybookId.value);
  return run?.playbookName || 'Playbook';
});

const runningPlaybooks = computed(() => {
  const ids = runningIds.value;
  if (!ids.size) return [];
  return [...ids]
    .filter(id => !filterPlaybookId.value || filterPlaybookId.value === id)
    .map(id => {
      const pb = installed.value.find(p => p.id === id);
      return { id, name: pb?.name || 'Playbook' };
    });
});

const filteredRuns = computed(() => {
  const q = query.value.trim().toLowerCase();
  return allRuns.value.filter(r => {
    if (filterPlaybookId.value && r.playbookId !== filterPlaybookId.value) return false;
    if (!q) return true;
    return (r.playbookName || '').toLowerCase().includes(q)
      || (r.summary || '').toLowerCase().includes(q)
      || (r.error || '').toLowerCase().includes(q);
  });
});

async function clearRuns() {
  const targetId = filterPlaybookId.value;
  const label = targetId ? `run history for "${filterPlaybookName.value}"` : 'all playbook run history';
  confirmSvc.require({
    header: 'Clear run log',
    message: `Clear ${label}?`,
    acceptLabel: 'Clear',
    rejectLabel: 'Cancel',
    accept: async () => {
      try {
        if (targetId) {
          await invoke('playbook_runs_clear', { id: targetId });
          allRuns.value = allRuns.value.filter(r => r.playbookId !== targetId);
        } else {
          await invoke('playbook_runs_clear_all');
          allRuns.value = [];
        }
        if (chat.previewFile?.scope === 'playbook-run') {
          if (!targetId || chat.previewFile.path.startsWith(`${targetId}/`)) {
            chat.previewFile = null;
          }
        }
      } catch (e) {
        toast.add({ severity: 'error', summary: 'Could not clear runs', detail: typeof e === 'string' ? e : friendlyError(e, 'Try again.'), life: 4000 });
      }
    },
  });
}

function scheduleSummary(p) {
  const s = p?.schedule;
  if (!s?.enabled) return '';
  const map = {
    '*/15 * * * *': 'Every 15m',
    '0 * * * *': 'Hourly',
    '0 9 * * *': 'Daily 9:00',
    '0 9 * * 1-5': 'Weekdays 9:00',
    '0 9 * * 1': 'Weekly Mon 9:00',
  };
  return map[String(s.cron || '').trim()] || s.cron || 'Scheduled';
}

const projectId = computed(() => chat.activeProject?.id || '');
const filteredRows = computed(() => {
  const q = query.value.trim().toLowerCase();
  if (!q) return installed.value;
  return installed.value.filter(s =>
    s.name.toLowerCase().includes(q) || (s.description || '').toLowerCase().includes(q));
});
// A playbook name that exists in BOTH scopes: the user copy wins (the store's
// resolution law) — tag it in the UI so the row reads as private.
const sourceOf = (p) => p.source || 'workspace';

async function load({ background = false } = {}) {
  // Foreground load (panel open) shows the placeholder. Background refreshes
  // (tool events, run completion) update the list in place — a visible
  // swap-and-loading flash on every agent command reads as flicker.
  if (!background) loading.value = true;
  error.value = '';
  try {
    // Playbooks belong to the WORKSPACE; projectId identifies it (the API
    // resolves project → workspace). No project = no library to list.
    const pid = projectId.value;
    if (!pid) { installed.value = []; return; }
    const rows = await api('/api/playbooks/installed?projectId=' + encodeURIComponent(pid));
    installed.value = Array.isArray(rows) ? rows : (rows?.items ?? []);
  } catch (e) {
    if (!(e instanceof ApiUnauthorized) && !background) error.value = 'Could not load playbooks';
  } finally { loading.value = false; }
}

// Official catalog (Provided by Ajelix): read-only rows + add-to-project.
// The catalog itself is global (no projectId); loads once with the panel and
// refreshes with it. Add copies the whole storage folder into THIS project.
async function loadOfficial({ background = false } = {}) {
  try {
    const rows = await api('/api/playbooks/official');
    official.value = Array.isArray(rows) ? rows : [];
  } catch (e) {
    if (!background && !(e instanceof ApiUnauthorized)) { /* catalog degrades silently */ }
    official.value = [];
  }
}

const officialFiltered = computed(() => {
  const q = query.value.trim().toLowerCase();
  if (!q) return official.value;
  return official.value.filter(p =>
    p.name.toLowerCase().includes(q) || (p.description || '').toLowerCase().includes(q));
});

async function addToProject(p) {
  // "Add" = fork the official playbook into YOUR library (whole folder:
  // PLAYBOOK.md + scripts/references). Project-independent — the library is
  // the user's, not the project's.
  if (busy.value) return;
  busy.value = p.id;
  try {
    await api(`/api/playbooks/official/${p.id}/add`, { method: 'POST', body: { projectId: projectId.value } });
    toast.add({ severity: 'success', summary: `${p.name} added`, detail: 'Copied to your playbooks — you can play or edit your copy', life: 4000 });
    await load({ background: true });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Could not add the playbook', detail: friendlyError(e, 'Please try again.'), life: 5000 });
  } finally { busy.value = ''; }
}

/**
 * Delete a playbook.
 *
 * The row was identified by NAME and passed to `DELETE /api/playbooks/{name}`,
 * but the backend keys playbooks by ID — so every delete answered
 * "playbook not found" and the library could never be cleaned up. The caller
 * now passes the row, and the id is what gets sent.
 */
async function remove(row) {
  const name = row?.name || '';
  const id = row?.id;
  if (busy.value || !id) return;
  confirmSvc.require({
    header: 'Delete playbook',
    message: `Delete "${name}"? This cannot be undone.`,
    acceptLabel: 'Delete',
    rejectLabel: 'Cancel',
    accept: async () => {
      busy.value = name;
      try {
        await api(`/api/playbooks/${encodeURIComponent(id)}`, { method: 'DELETE' });
        // Only the user-owned row leaves the list — a same-named SHARED row
        // stays (it lives in the org scope, untouched by this delete).
        installed.value = installed.value.filter(s => !(s.id === id && sourceOf(s) === 'workspace'));
        allRuns.value = allRuns.value.filter(r => r.playbookId !== id);
        if (filterPlaybookId.value === id) filterPlaybookId.value = '';
        if (chat.previewFile?.scope === 'playbook-run' && chat.previewFile.path?.startsWith(`${id}/`)) {
          chat.previewFile = null;
        }
        toast.add({ severity: 'success', summary: `${name} deleted`, detail: 'The playbook was removed from your library', life: 4000 });
      } catch (e) {
        // Surface the REAL reason: "Delete failed" with a generic message hid
        // a lookup mismatch for as long as this feature existed.
        if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Delete failed', detail: friendlyError(e, `Could not delete "${name}".`), life: 6000 });
      } finally { busy.value = ''; }
    },
  });
}

// Play: seed the chat's todo panel from the playbook steps, then hand the
// ── Add playbook: the gallery (agent/MCP pattern) ─────────────────────────
// Official playbooks as cards (Add to project copies the storage folder) +
// "Create with AI" as the quiet dashed default: a small modal captures WHAT
// the playbook should do, then starts a fresh chat and sends that as the
// creation brief — the agent builds it, and "Save as playbook" under any AI
// reply lands it in this panel (the web flow, already built).
const galleryOpen = ref(false);
const createOpen = ref(false);
const createTab = ref('ai'); // 'ai' | 'manual'
const createBrief = ref('');
const createBriefBusy = ref(false);
const createBriefError = ref('');
const manualName = ref('');
const manualDesc = ref('');
const manualContent = ref('');

function openCreate() {
  // Same degradation as the agent gallery: catalog unreachable → the modal
  // path still works, so the gallery only matters when templates exist.
  galleryOpen.value = officialFiltered.value.length > 0 || official.value.length > 0;
  createTab.value = 'ai';
  createBrief.value = '';
  createBriefError.value = '';
  manualName.value = '';
  manualDesc.value = '';
  manualContent.value = '';
  if (galleryOpen.value) {
    galleryOpen.value = true;
  } else {
    createOpen.value = true;
  }
}

function createFromScratch() {
  galleryOpen.value = false;
  createOpen.value = true;
}

async function saveManualPlaybook() {
  const name = manualName.value.trim();
  const content = manualContent.value.trim();
  if (!name || !content || createBriefBusy.value) return;
  createBriefBusy.value = true;
  createBriefError.value = '';
  try {
    const saved = await invoke('playbook_save', {
      playbook: {
        id: '',
        name,
        description: manualDesc.value.trim(),
        content,
        tags: [],
        schedule: null,
        createdAt: '',
        updatedAt: '',
      },
    });
    createOpen.value = false;
    await load({ background: true });
    toast.add({
      severity: 'success',
      summary: `Playbook "${saved?.name || name}" saved`,
      detail: 'Click the clock icon on it to set a recurring schedule.',
      life: 4000,
    });
  } catch (e) {
    createBriefError.value = typeof e === 'string' ? e : friendlyError(e, 'Could not save playbook.');
  } finally {
    createBriefBusy.value = false;
  }
}

async function startCreate() {
  const brief = createBrief.value.trim();
  if (!brief || !projectId.value || createBriefBusy.value) return;  // creation runs a chat, chats live in projects
  createBriefBusy.value = true;
  createBriefError.value = '';
  try {
    galleryOpen.value = false;
    createOpen.value = false;
    // Fresh conversation: the creation run doesn't pollute an existing chat.
    if (chat.chatId) chat.chatId = await chat.createChat();
    playbooksOpen.value = true;
    await chat.sendMessage(
      `Create a playbook using the \`playbook\` tool (action="save"): ${brief}\n\n` +
      'Work out clear numbered steps, save it directly via the `playbook` tool (including a cron schedule if I mentioned timing), and confirm once it is saved.');
    toast.add({ severity: 'info', summary: 'Building playbook with AI', detail: 'The agent will draft and save it directly into your Playbooks panel.', life: 4500 });
  } catch (e) {
    createBriefError.value = e instanceof ApiError ? e.message : friendlyError(e, 'Could not start the chat — please try again.');
    createOpen.value = true;
  } finally { createBriefBusy.value = false; }
}

// Run a playbook in the isolated background runner (never pollutes the
// active chat or chat sidebar) and open its full Markdown report natively
// in FilePreview once it finishes.
async function play(p) {
  if (!p?.id || isPlaybookRunning(p)) return;
  toast.add({ severity: 'info', summary: `Running ${p.name}…`, detail: 'Executing in background — full report will open when finished.', life: 2500 });
  try {
    const rec = await invoke('playbook_run_now', { id: p.id });
    await Promise.all([load({ background: true }), loadAllRuns({ background: true })]);
    if (rec?.id) {
      openRunReport(rec);
    }
    toast.add({
      severity: rec?.status === 'error' ? 'error' : rec?.status === 'cancelled' ? 'info' : 'success',
      summary: rec?.status === 'error'
        ? `${p.name} failed`
        : rec?.status === 'cancelled'
          ? `${p.name} stopped`
          : `${p.name} finished`,
      detail: rec?.summary || 'Opened full run report.',
      life: 4000,
    });
  } catch (e) {
    toast.add({
      severity: 'error',
      summary: 'Run failed',
      detail: typeof e === 'string' ? e : friendlyError(e, 'Could not run the playbook — please try again.'),
      life: 5000,
    });
  }
}

async function stopPlaybook(p) {
  const id = typeof p === 'string' ? p : p?.id;
  if (!id) return;
  try {
    await invoke('playbook_run_cancel', { id });
  } catch { /* ignore if already finished */ }
}

// Explicit interactive run: ALWAYS starts a fresh chat so an existing
// conversation is never polluted.
async function runInNewChat(p) {
  const pid = projectId.value;
  if (!p || !pid || busy.value) return;
  scheduleTarget.value = null;
  busy.value = p.name;
  try {
    chat.chatId = await chat.createChat();
    const resp = await api(`/api/playbooks/${encodeURIComponent(p.name)}/play`, {
      method: 'POST',
      body: { projectId: pid, chatId: chat.chatId },
    });
    chat.todos = Array.isArray(resp?.todos) ? resp.todos : [];
    await chat.sendMessage(`[PLAYBOOK_PLAY] Play the playbook "${p.name}".`);
    toast.add({ severity: 'success', summary: `Started ${p.name} in a new chat`, detail: `${p.stepCount} ${p.stepCount === 1 ? 'step' : 'steps'} loaded into Tasks.`, life: 4000 });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Play failed', detail: friendlyError(e, 'Could not start the playbook — please try again.'), life: 4000 });
  } finally { busy.value = ''; }
}

// Reload whenever the panel opens or the active project changes.
watch([open, projectId], ([o]) => { if (o) { load(); loadOfficial(); loadAllRuns({ background: true }); } }, { immediate: true });
watch(panelTab, (t) => { if (t === 'runs') loadAllRuns({ background: true }); });

// Refresh signals, four layers so the list never goes stale no matter HOW
// the playbook was created/updated. All SILENT (list updates in place,
// no loading placeholder — see load's background flag). Debounced 800ms:
// several signals can fire for one save.
let refreshTimer = null;
function scheduleRefresh() {
  if (refreshTimer) return;
  refreshTimer = setTimeout(() => {
    refreshTimer = null;
    load({ background: true });
    loadAllRuns({ background: true });
  }, 800);
}
function onPlaybooksChanged() { scheduleRefresh(); }
function onWorkspaceChanged() { scheduleRefresh(); }
watch(() => chat.isStreaming, (streaming, prev) => { if (prev && !streaming) scheduleRefresh(); });
if (typeof window !== 'undefined') {
  window.addEventListener('aj:playbooks-changed', onPlaybooksChanged);
  window.addEventListener('aj:workspace-changed', onWorkspaceChanged);
}
onBeforeUnmount(() => {
  if (refreshTimer) { clearTimeout(refreshTimer); refreshTimer = null; }
  window.removeEventListener('aj:playbooks-changed', onPlaybooksChanged);
  window.removeEventListener('aj:workspace-changed', onWorkspaceChanged);
});
defineExpose({ load });

/**
 * Open a playbook in the SHARED preview dock — the same surface that edits
 * skills and workspace markdown, so there is one editor in the app rather than
 * a bespoke modal.
 *
 * Playbooks keep their own save contract: PUT /api/playbooks/{name} forks
 * official content into the workspace, validates referenced files and rewrites
 * the frontmatter name. The preview delegates to it via saveOverride instead of
 * writing raw bytes into the folder.
 */
async function viewPlaybook(p) {
  try {
    const pid = projectId.value;
    if (!pid) {
      toast.add({ severity: 'error', summary: 'No project open', detail: 'Open a project to view its playbooks.', life: 4000 });
      return;
    }
    const res = await api(`/api/playbooks/${encodeURIComponent(p.name)}?projectId=${encodeURIComponent(pid)}`);
    const wsId = res.workspaceId || '';
    // Playbooks live in the WORKSPACE library; fall back to the org scope only
    // when the server reports no workspace (the read already resolved one).
    const scope = wsId ? `workspace:${wsId}` : 'org';
    emit('preview', {
      path: `.playbooks/${p.name}/PLAYBOOK.md`,
      name: 'PLAYBOOK.md',
      scope,
      readOnly: false,
      saveOverride: async (markdown) => {
        await api(`/api/playbooks/${encodeURIComponent(p.name)}`, {
          method: 'PUT',
          body: { markdown, projectId: pid },
        });
        window.dispatchEvent(new CustomEvent('aj:playbooks-changed', { detail: { action: 'edited', name: p.name } }));
        toast.add({ severity: 'success', summary: `${p.name} saved`, life: 3000 });
      },
    });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({ severity: 'error', summary: 'Could not open playbook', detail: friendlyError(e, 'Try again.'), life: 4000 });
    }
  }
}
</script>

<template>
  <WsPanel v-model:open="open" panel-id="playbooks" title="Playbooks" :count="installed.length || null"
           hint="Reusable AI and script routines you can run on demand or on a recurring cron schedule in the background."
           :busy="loading && panelTab === 'playbooks'" :error="error" @retry="load" :width="272">
    <template #search>
      <input v-model="query" type="text"
             :placeholder="panelTab === 'runs' ? 'Search runs' : 'Search playbooks'"
             :aria-label="panelTab === 'runs' ? 'Search runs' : 'Search playbooks'"
             class="panel-search" />
    </template>
    <template #actions>
      <WsIconButton icon="plus" label="Add playbook" @click="openCreate" />
    </template>

    <!-- Edge-to-edge underline tabs shared with PluginsPanel -->
    <div class="ws-panel-tabs" role="tablist" aria-label="Playbooks view">
      <button type="button" role="tab" :aria-selected="panelTab === 'playbooks'"
              class="ws-panel-tab" :class="{ on: panelTab === 'playbooks' }"
              @click="panelTab = 'playbooks'">
        Playbooks
      </button>
      <button type="button" role="tab" :aria-selected="panelTab === 'runs'"
              class="ws-panel-tab" :class="{ on: panelTab === 'runs' }"
              @click="panelTab = 'runs'">
        Runs
        <span v-if="runningIds.size" class="ws-spin pb-tab-spin" aria-hidden="true" />
        <span v-else-if="allRuns.length" class="ws-panel-tab-count">{{ allRuns.length }}</span>
      </button>
    </div>

    <!-- Playbooks tab -->
    <template v-if="panelTab === 'playbooks'">
      <WsPanelEmpty v-if="query && !filteredRows.length" icon="search" label="No matches"
                    hint="No playbooks match your search." />
      <WsPanelEmpty v-else-if="!filteredRows.length" icon="book" label="No playbooks yet"
                    hint="Reusable, one-click routines for work you repeat."
                    cta-label="Add playbook" cta-variant="primary" @cta="openCreate" />
      <ul v-else class="ws-rc-list">
        <li v-for="p in filteredRows" :key="p.name" class="ws-rc-card"
            :class="{ 'ws-rc-card--active': isPlaybookRunning(p) }">
          <div class="ws-rc-main row-main" role="button" tabindex="0" :aria-label="`View playbook ${p.name}`"
               @click="viewPlaybook(p)" @keydown.enter="viewPlaybook(p)" @keydown.space.prevent="viewPlaybook(p)">
            <div class="ws-rc-top">
              <span class="ws-rc-icon">
                <span v-if="isPlaybookRunning(p)" class="ws-spin pb-row-spin" aria-label="Running" />
                <WsIcon v-else name="book" :size="14" :class="p.schedule?.enabled ? 'led-on' : 'led-off'" />
              </span>
              <span class="ws-rc-title ws-truncate" :title="p.name">{{ p.name }}</span>
              <span v-if="sourceOf(p) === 'official'" title="Provided by Ajelix" class="ws-rc-tag ws-rc-tag--primary">Official</span>
            </div>
            <p v-if="p.description" class="ws-rc-desc" :title="p.description">{{ p.description }}</p>
            <div class="ws-rc-foot">
              <span class="ws-rc-meta">
                <span v-if="isPlaybookRunning(p)" class="row-running">Running…</span>
                <template v-else>{{ p.stepCount }} {{ p.stepCount === 1 ? 'step' : 'steps' }}</template>
                <button
                  v-if="p.schedule?.enabled"
                  type="button"
                  class="row-sched"
                  :data-status="p.schedule.lastStatus || 'ok'"
                  title="Open runs & latest report"
                  @click.stop="openRunsForPlaybook(p)"
                >
                  <span class="row-sched-dot" :data-status="p.schedule.lastStatus || 'ok'" aria-hidden="true" />
                  {{ scheduleSummary(p) }}
                </button>
                <button
                  v-else-if="latestRunByPlaybookId.get(p.id)"
                  type="button"
                  class="row-sched row-sched-quiet"
                  :data-status="latestRunByPlaybookId.get(p.id).status || 'ok'"
                  title="Open latest run report"
                  @click.stop="openRunReport(latestRunByPlaybookId.get(p.id))"
                >
                  <span class="row-sched-dot" :data-status="latestRunByPlaybookId.get(p.id).status || 'ok'" aria-hidden="true" />
                  Last run
                </button>
              </span>
              <span class="ws-rc-actions">
                <WsIconButton
                  icon="clock"
                  small
                  :label="p.schedule?.enabled ? `Scheduled (${scheduleSummary(p)})` : 'Configure schedule'"
                  :class="{ 'act-scheduled': p.schedule?.enabled }"
                  @click.stop="openSchedule(p)"
                />
                <WsIconButton
                  v-if="isPlaybookRunning(p)"
                  icon="stop"
                  small
                  danger
                  label="Stop running playbook"
                  @click.stop="stopPlaybook(p)"
                />
                <WsIconButton v-else icon="play" small label="Run playbook (isolated)"
                              :disabled="busy === p.name" @click.stop="play(p)" />
                <WsIconButton v-if="sourceOf(p) === 'workspace'" icon="trash" small label="Delete playbook" danger
                              class="ws-rc-reveal" :disabled="busy === p.name" @click.stop="remove(p)" />
              </span>
            </div>
          </div>
        </li>
      </ul>
    </template>

    <!-- Runs tab (master-detail: clicking any run opens full Markdown report in FilePreview) -->
    <template v-else>
      <div v-if="filterPlaybookId || filteredRuns.length" class="runs-bar">
        <span v-if="filterPlaybookId" class="runs-filter-chip">
          <span class="ws-truncate">{{ filterPlaybookName }}</span>
          <button type="button" class="runs-filter-clear" aria-label="Show all playbooks" @click="filterPlaybookId = ''">×</button>
        </span>
        <span v-else class="runs-bar-hint">Click a run to view report</span>
        <button v-if="filteredRuns.length" type="button" class="runs-clear-btn" @click="clearRuns">Clear</button>
      </div>

      <WsPanelEmpty v-if="runsLoading && !filteredRuns.length && !runningPlaybooks.length"
                    icon="clock" label="Loading runs…" hint="Reading recent playbook runs." />
      <WsPanelEmpty v-else-if="query && !filteredRuns.length && !runningPlaybooks.length"
                    icon="search" label="No matching runs" hint="Try a different search term." />
      <WsPanelEmpty v-else-if="!filteredRuns.length && !runningPlaybooks.length"
                    icon="clock" label="No runs yet"
                    hint="Click play on any playbook or enable a schedule to see reports here." />

      <ul v-else class="ws-rc-list">
        <!-- Active background runs pinned at top -->
        <li v-for="rp in runningPlaybooks" :key="'live-' + rp.id" class="ws-rc-card ws-rc-card--active">
          <div class="ws-rc-main ws-rc-static">
            <div class="ws-rc-top">
              <span class="ws-rc-icon">
                <span class="ws-spin pb-row-spin" aria-label="Running" />
              </span>
              <span class="ws-rc-title ws-truncate">{{ rp.name }}</span>
              <WsIconButton icon="stop" small danger label="Stop run" @click.stop="stopPlaybook(rp.id)" />
            </div>
            <p class="ws-rc-desc row-running">Running in background…</p>
          </div>
        </li>

        <!-- Completed runs -->
        <li v-for="r in filteredRuns" :key="r.id" class="ws-rc-card"
            :class="{ 'ws-rc-card--active': isRunPreviewActive(r) }">
          <button type="button" class="ws-rc-main"
                  :aria-label="`Open run report for ${r.playbookName}`"
                  @click="openRunReport(r)">
            <div class="ws-rc-top">
              <span class="ws-rc-icon">
                <span class="run-dot" :data-status="r.status || 'ok'" aria-hidden="true" />
              </span>
              <span class="ws-rc-title ws-truncate" :title="r.playbookName || 'Playbook'">{{ r.playbookName || 'Playbook' }}</span>
              <span v-if="r.status === 'notified'" class="ws-rc-tag ws-rc-tag--primary">Alert</span>
              <span v-else-if="r.status === 'error'" class="ws-rc-tag ws-rc-tag--err">Error</span>
              <span v-else-if="r.status === 'cancelled'" class="ws-rc-tag">Stopped</span>
            </div>
            <p class="ws-rc-desc">{{ r.summary || r.error || runStatusLabel(r.status) }}</p>
            <div class="ws-rc-foot">
              <span class="ws-rc-meta">{{ formatRunTime(r.startedAt) }} · {{ formatRunDuration(r.durationMs) }}</span>
              <span class="ws-rc-tag">{{ r.mode === 'script' ? 'Script' : 'AI' }}</span>
            </div>
          </button>
        </li>
      </ul>
    </template>
  </WsPanel>

  <!-- Add playbook: the gallery (agent/MCP pattern). Official playbooks as
       cards — Add to project copies the storage folder into this project —
       and "Create with AI" as the quiet dashed default. -->
  <WsDialog :open="galleryOpen" width="640px" @close="galleryOpen = false">
    <template #title>
      <span>Add playbook</span>
      <span class="dialog-sub">Pick a template or create one with AI</span>
    </template>
    <div class="dlg-col">
      <div class="card-grid">
        <button v-for="p in officialFiltered" :key="'off-' + p.id" type="button"
                :disabled="busy === p.id"
                class="card"
                @click="addToProject(p); galleryOpen = false">
          <span class="card-head">
            <WsIcon name="book" :size="14" class="led" />
            <span class="card-name ws-truncate">{{ p.name }}</span>
          </span>
          <span v-if="p.description" class="card-desc">{{ p.description }}</span>
        </button>
      </div>
      <button type="button" class="src-card src-card-wide" @click="createFromScratch">
        <WsIcon name="star" :size="14" />
        Create with AI
      </button>
    </div>
  </WsDialog>

  <!-- Create playbook: AI-assisted (saves via `playbook` tool) OR quick manual form -->
  <WsDialog :open="createOpen" :dismissible="!createBriefBusy" width="520px"
            @close="!createBriefBusy && (createOpen = false)">
    <template #title>
      <span>New playbook</span>
      <span class="dialog-sub">Build with AI or write steps directly</span>
    </template>
    <div class="ws-dialog-tabs" role="tablist">
      <button type="button" role="tab" :aria-selected="createTab === 'ai'"
              class="ws-dialog-tab" :class="{ on: createTab === 'ai' }" @click="createTab = 'ai'">
        Create with AI
      </button>
      <button type="button" role="tab" :aria-selected="createTab === 'manual'"
              class="ws-dialog-tab" :class="{ on: createTab === 'manual' }" @click="createTab = 'manual'">
        Write manually
      </button>
    </div>

    <div v-if="createTab === 'ai'" class="dlg-col">
      <div class="field">
        <label class="microlabel" for="playbook-brief">What should the playbook do?</label>
        <textarea id="playbook-brief" v-model="createBrief" rows="4" class="brief-input"
                  placeholder="e.g. Every hour, check my inbox script for urgent client emails or invoices and notify me if anything needs attention."
                  @keydown.ctrl.enter="startCreate"></textarea>
      </div>
      <p class="field-hint">Starts a chat where the agent drafts and saves the playbook (and optional schedule) directly into this panel.</p>
      <p v-if="createBriefError" class="form-error">{{ createBriefError }}</p>
    </div>

    <div v-else class="dlg-col">
      <div class="field">
        <label class="microlabel" for="pb-manual-name">Name</label>
        <input id="pb-manual-name" v-model="manualName" type="text" class="brief-input"
               placeholder="e.g. Hourly inbox triage" />
      </div>
      <div class="field">
        <label class="microlabel" for="pb-manual-desc">Description (optional)</label>
        <input id="pb-manual-desc" v-model="manualDesc" type="text" class="brief-input"
               placeholder="Short 1-line summary" />
      </div>
      <div class="field">
        <label class="microlabel" for="pb-manual-content">Instructions / steps (Markdown)</label>
        <textarea id="pb-manual-content" v-model="manualContent" rows="6" class="brief-input"
                  placeholder="1. Run check script or inspect files&#10;2. Summarize any urgent items&#10;3. Call notify_user only if something significant happened"
                  @keydown.ctrl.enter="saveManualPlaybook"></textarea>
      </div>
      <p v-if="createBriefError" class="form-error">{{ createBriefError }}</p>
    </div>

    <template #footer>
      <WsButton variant="secondary" size="lg" :disabled="createBriefBusy" @click="createOpen = false">Cancel</WsButton>
      <WsButton v-if="createTab === 'ai'" variant="primary" size="lg"
                :disabled="createBriefBusy || !createBrief.trim()" @click="startCreate">
        {{ createBriefBusy ? 'Starting…' : 'Start building' }}
      </WsButton>
      <WsButton v-else variant="primary" size="lg"
                :disabled="createBriefBusy || !manualName.trim() || !manualContent.trim()" @click="saveManualPlaybook">
        {{ createBriefBusy ? 'Saving…' : 'Save playbook' }}
      </WsButton>
    </template>
  </WsDialog>

  <PlaybookScheduleDialog
    :playbook="scheduleTarget"
    @close="scheduleTarget = null"
    @saved="load({ background: true })"
    @run-now="(p) => { scheduleTarget = null; play(p); }"
    @run-in-chat="runInNewChat"
    @open-runs="(p) => openRunsForPlaybook(p)"
  />
</template>

<style scoped>
.pb-tab-spin { width: 10px; height: 10px; border-width: 1.5px; }
.led-on { color: var(--ws-primary); }
.led-off { color: var(--ws-muted); }

.runs-bar {
  display: flex; align-items: center; justify-content: space-between; gap: 8px;
  padding: 0 2px 6px; font-size: var(--ws-fs-11); color: var(--ws-muted);
}
.runs-bar-hint { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.runs-filter-chip {
  display: inline-flex; align-items: center; gap: 4px; max-width: 185px;
  padding: 2px 6px 2px 8px; border-radius: 999px;
  background: color-mix(in srgb, var(--ws-primary-light) 55%, transparent);
  color: var(--ws-primary); font-weight: 500;
}
.runs-filter-clear {
  border: 0; background: none; color: inherit; cursor: pointer;
  padding: 0 2px; font-size: 13px; line-height: 1;
}
.runs-clear-btn {
  flex: none; border: 0; background: none; color: var(--ws-muted);
  font-size: var(--ws-fs-11); font-family: var(--ws-font-ui); cursor: pointer; padding: 0;
}
.runs-clear-btn:hover { color: var(--ws-error); text-decoration: underline; }

.run-dot { width: 7px; height: 7px; border-radius: 999px; background: var(--ws-success); flex: none; }
.run-dot[data-status="notified"] { background: var(--ws-primary); }
.run-dot[data-status="error"] { background: var(--ws-error); }
.run-dot[data-status="cancelled"] { background: var(--ws-faint); }

.row-sched {
  display: inline-flex; align-items: center; gap: 4px; padding: 0;
  border: 0; background: none; font: inherit; color: var(--ws-primary); font-weight: 500;
  cursor: pointer; white-space: nowrap;
}
.row-sched-quiet { color: var(--ws-muted); font-weight: 400; }
.row-sched-quiet:hover { color: var(--ws-ink); }
.row-sched:hover { text-decoration: underline; }
.row-sched[data-status="error"] { color: var(--ws-error); }
.row-sched-dot { width: 6px; height: 6px; border-radius: 999px; background: var(--ws-success); flex: none; }
.row-sched-dot[data-status="notified"] { background: var(--ws-primary); }
.row-sched-dot[data-status="error"] { background: var(--ws-error); }
.row-sched-dot[data-status="cancelled"] { background: var(--ws-faint); }
.row-running { color: var(--ws-primary); font-weight: 500; }
.pb-row-spin { width: 13px; height: 13px; border-width: 1.75px; }
.act-scheduled { color: var(--ws-primary); }

.panel-search {
  width: 100%; background: none; border: 0; outline: none;
  font-size: var(--ws-fs-13); color: var(--ws-ink);
  font-family: var(--ws-font-ui);
}
.panel-search::placeholder { color: var(--ws-muted); }

.dlg-col { display: flex; flex-direction: column; gap: 14px; }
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
.card-head { display: flex; align-items: center; gap: 8px; width: 100%; min-width: 0; }
.card-head .led { color: var(--ws-primary); }
.card-name { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); }
.card-desc {
  font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 18px;
  display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden;
}
.src-card {
  display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 4px;
  height: 56px; cursor: pointer; color: var(--ws-muted);
  background: none; border: 1px dashed var(--ws-border); border-radius: var(--ws-radius-lg);
  font-size: var(--ws-fs-13); font-weight: 500; font-family: var(--ws-font-ui);
  transition: color var(--ws-dur-fast) ease, border-color var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.src-card-wide { flex-direction: row; }
.src-card:hover { color: var(--ws-ink); border-color: var(--ws-muted); }
.src-card:active { transform: scale(.985); }
.src-card:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 2px; }

.field { display: flex; flex-direction: column; gap: 4px; }
.microlabel {
  font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-muted);
  text-transform: uppercase; letter-spacing: .05em;
}
.brief-input {
  width: 100%; padding: 8px 12px; resize: vertical;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); line-height: 1.6; font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease;
}
.brief-input:focus { border-color: var(--ws-primary); outline: none; }
.brief-input::placeholder { color: var(--ws-muted); }
@media (max-width: 640px) { .brief-input { font-size: var(--ws-fs-16); } }
.field-hint { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-muted); }
.form-error { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-error); }
.dialog-sub { display: block; margin-top: 1px; font-size: var(--ws-fs-11); font-weight: 400; color: var(--ws-muted); }
</style>
