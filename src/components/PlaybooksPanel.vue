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
import { ref, computed, watch, onBeforeUnmount } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { useToast } from '../ui/toast.js';
import { useConfirm } from '../ui/confirm.js';
import { api, ApiError, ApiUnauthorized, friendlyError } from '../utils/api.js';
import { WsChip, WsDialog, WsIcon, WsIconButton, WsButton } from '../ui/index.js';
import WsPanel from '../panels/WsPanel.vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';

const open = defineModel('open', { type: Boolean, default: true });
// Panel contract: the shell forwards @preview/@editai to every dock panel
// (dynamic <component> drops unbound events). Only FilePanel emits them today;
// declaring here keeps the listeners out of fallthrough attrs (Vue warn).
const emit = defineEmits(['preview', 'editai']);
const playbooksOpen = open;

const chat = useChatStore();
const toast = useToast();
const confirmSvc = useConfirm();

const installed = ref([]);             // [{ name, description, version, stepCount }]
const official = ref([]);              // Provided by Ajelix: [{ id, name, description, category, updatedAt }]
const loading = ref(false);
const busy = ref('');
const error = ref('');
const query = ref('');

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
const createBrief = ref('');
const createBriefBusy = ref(false);
const createBriefError = ref('');

function openCreate() {
  // Same degradation as the agent gallery: catalog unreachable → the modal
  // path still works, so the gallery only matters when templates exist.
  galleryOpen.value = officialFiltered.value.length > 0 || official.value.length > 0;
  createBrief.value = '';
  createBriefError.value = '';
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
      `I want to create a playbook: ${brief}. ` +
      'Work out the steps with me, then save it as a playbook when it is right.');
    toast.add({ severity: 'info', summary: 'Playbook draft started', detail: 'The agent will walk you through it — save it as a playbook when done.', life: 4500 });
  } catch (e) {
    createBriefError.value = e instanceof ApiError ? e.message : friendlyError(e, 'Could not start the chat — please try again.');
    createOpen.value = true;
  } finally { createBriefBusy.value = false; }
}

// run to the agent with an instruction to execute them in order. While a
// run is already streaming the instruction steers it at the next tool boundary.
// Todo seeding skips when a run is active — that run owns its todo list.
async function play(p) {
  const pid = projectId.value;
  if (!pid || busy.value) return;
  busy.value = p.name;
  try {
    if (!chat.chatId) chat.chatId = await chat.createChat();
    if (!chat.isStreaming) {
      const resp = await api(`/api/playbooks/${encodeURIComponent(p.name)}/play`, {
        method: 'POST',
        body: { projectId: pid, chatId: chat.chatId },
      });
      chat.todos = Array.isArray(resp?.todos) ? resp.todos : [];
    }
    const text = `[PLAYBOOK_PLAY] Play the playbook "${p.name}".`;
    if (chat.isStreaming) {
      // Graceful steer: finish the current action, then run this directive as
      // the next normal user turn.
      await chat.steer(text);
    } else {
      await chat.sendMessage(text);
    }
    toast.add({ severity: 'success', summary: `Playing ${p.name}`, detail: `${p.stepCount} ${p.stepCount === 1 ? "step" : "steps"} — watch the progress in the Tasks panel`, life: 4000 });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Play failed', detail: friendlyError(e, 'Could not start the playbook — please try again.'), life: 4000 });
  } finally { busy.value = ''; }
}

// Reload whenever the panel opens or the active project changes.
watch([open, projectId], ([o]) => { if (o) { load(); loadOfficial(); } }, { immediate: true });

// Refresh signals, four layers so the list never goes stale no matter HOW
// the playbook was created/updated. All SILENT (list updates in place,
// no loading placeholder — see load's background flag). Debounced 800ms:
// several signals can fire for one save.
let refreshTimer = null;
function scheduleRefresh() {
  if (refreshTimer) return;
  refreshTimer = setTimeout(() => { refreshTimer = null; load({ background: true }); }, 800);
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
           :busy="loading" :error="error" @retry="load" :width="272">
    <template #search>
      <input v-model="query" type="text" placeholder="Search playbooks" aria-label="Search playbooks"
             class="panel-search" />
    </template>
    <template #actions>
      <WsIconButton icon="plus" label="Add playbook" @click="openCreate" />
    </template>

    <WsPanelEmpty v-if="query && !filteredRows.length" icon="search" label="No matches"
                  hint="No playbooks match your search." />
    <WsPanelEmpty v-else-if="!filteredRows.length" icon="list" label="No playbooks yet"
                  hint="Reusable, one-click routines for work you repeat."
                  cta-label="Add playbook" cta-variant="primary" @cta="openCreate" />
    <ul v-else class="rows">
      <li v-for="p in filteredRows" :key="p.name" class="row-item">
        <div class="row-main" role="button" tabindex="0" :aria-label="`View playbook ${p.name}`"
             @click="viewPlaybook(p)" @keydown.enter="viewPlaybook(p)" @keydown.space.prevent="viewPlaybook(p)">
          <span class="row-leading">
            <WsIcon name="list" :size="14" class="led" />
          </span>
          <span class="row-body">
            <span class="row-title-row">
              <span class="row-title ws-truncate">{{ p.name }}</span>
              <WsChip v-if="sourceOf(p) === 'official'" title="Provided by Ajelix" class="shared-chip">Official</WsChip>
            </span>
            <span v-if="p.description" class="row-desc ws-truncate">{{ p.description }}</span>
            <span class="row-meta">{{ p.stepCount }} steps</span>
          </span>
          <span class="row-acts">
            <WsIconButton icon="play" label="Play playbook" :disabled="busy === p.name" @click.stop="play(p)" />
            <!-- Delete only the workspace's own copy: an official playbook is
                 the platform's and is never removed from here. -->
            <WsIconButton v-if="sourceOf(p) === 'workspace'" icon="trash" label="Delete playbook" danger
                          class="act-reveal" :disabled="busy === p.name" @click.stop="remove(p)" />
          </span>
        </div>
      </li>
    </ul>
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
            <WsIcon name="list" :size="14" class="led" />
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

  <!-- Create with AI: capture the brief, start a fresh chat with the brief
       as the creation prompt. The agent walks the user through it; "Save as
       playbook" under any AI reply lands it in this panel. -->
  <WsDialog :open="createOpen" :dismissible="!createBriefBusy" width="480px"
            @close="!createBriefBusy && (createOpen = false)">
    <template #title>
      <span>Create a playbook with AI</span>
      <span class="dialog-sub">Describe it — the agent will build it with you</span>
    </template>
    <div class="dlg-col">
      <div class="field">
        <label class="microlabel" for="playbook-brief">What should the playbook do?</label>
        <textarea id="playbook-brief" v-model="createBrief" rows="4" class="brief-input"
                  placeholder="e.g. Every Monday: open the weekly sales file, extract KPIs into a summary sheet, and email the team."
                  @keydown.ctrl.enter="startCreate"></textarea>
      </div>
      <p class="field-hint">A fresh chat starts with this brief. Save the result as a playbook when it works.</p>
      <p v-if="createBriefError" class="form-error">{{ createBriefError }}</p>
    </div>
    <template #footer>
      <WsButton variant="secondary" size="lg" :disabled="createBriefBusy" @click="createOpen = false">Cancel</WsButton>
      <WsButton variant="primary" size="lg" :disabled="createBriefBusy || !createBrief.trim()" @click="startCreate">
        {{ createBriefBusy ? 'Starting…' : 'Start building' }}
      </WsButton>
    </template>
  </WsDialog>

</template>

<style scoped>
/* Rows: WsRow anatomy inlined (multi-line rows — title + desc + meta +
   3 trailing controls don't fit the single-line WsRow), token measures. */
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
.led { color: var(--ws-muted); }
.row-body { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 1px; }
.row-title-row { display: flex; align-items: center; gap: 6px; min-width: 0; }
.row-title { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); min-width: 0; }
.shared-chip { flex: none; color: var(--ws-primary); background: color-mix(in srgb, var(--ws-primary-light) 55%, transparent); font-family: var(--ws-font-ui); }
.row-desc { font-size: var(--ws-fs-12); color: var(--ws-muted); }
.row-meta { font-size: var(--ws-fs-11); color: var(--ws-muted); font-variant-numeric: tabular-nums; }
.row-acts { flex: none; display: inline-flex; align-items: center; gap: 2px; }
/* Hover-reveal for share/delete (play stays visible — it's the row's main
   action); touch devices keep everything visible. */
@media (hover: hover) {
  .act-reveal { opacity: 0; }
  .row-item:hover .act-reveal, .row-item:focus-within .act-reveal { opacity: 1; }
}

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
