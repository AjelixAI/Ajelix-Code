<!--
  KnowledgeBasePanel — org-level knowledge bases manager (right dock).
  Rebuilt on the Ws design system: WsPanel frame + row anatomy; ALL data
  logic preserved (open-refresh, workspace-changed + stream-end silent
  refresh, new-KB validation). A knowledge base is a named collection of
  files the agent searches for grounded context. KBs are org-scoped (not
  tied to the active project). Backend contract (BFF → /cloud/v1/knowledge):
  GET    /api/knowledge           → [{id, name, description, fileCount, chunkCount, failedCount, status, lastIndexedAt, myAction}]
  POST   /api/knowledge {name}    → 200 {id, name, description, workspaceId}
  DELETE /api/knowledge/{id}      → 204
  Files are managed in KnowledgeBaseContentDialog (per-KB routes). Mutations
  here and in the content dialog dispatch 'aj:knowledge-changed' so sibling
  panels (agents' KB tool catalog, header counts) stay fresh.
-->
<script setup>
import { ref, computed, watch, useTemplateRef, onBeforeUnmount } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { useToast } from 'primevue/usetoast';
import { useConfirm } from 'primevue/useconfirm';
import { api, ApiUnauthorized, friendlyError } from '../utils/api.js';
import { timeAgo } from '../utils/format.js';
import { WsIcon, WsIconButton, WsDialog, WsInput, WsButton } from '../ui/index.js';
import WsPanel from '../panels/WsPanel.vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';
import KnowledgeBaseContentDialog from './KnowledgeBaseContentDialog.vue';

const open = defineModel('open', { type: Boolean, default: true });
// Panel contract: the shell forwards @preview/@editai to every dock panel
// (dynamic <component> drops unbound events). Only FilePanel emits them today;
// declaring here keeps the listeners out of fallthrough attrs (Vue warn).
const emit = defineEmits(['preview', 'editai']);

const chat = useChatStore();
const toast = useToast();
const confirmSvc = useConfirm();

const installed = ref([]);            // [{ id, name, description, fileCount, chunkCount, failedCount, status, lastIndexedAt, myAction }]
const loading = ref(false);
const busy = ref('');
const error = ref('');
const query = ref('');

const contentDialog = useTemplateRef('contentDialog');
const filteredRows = computed(() => {
  const q = query.value.trim().toLowerCase();
  if (!q) return installed.value;
  return installed.value.filter(k => k.name.toLowerCase().includes(q));
});

// Backend derives status from the ledger: Empty | Indexing | NeedsAttention | Ready.
function statusLabel(status) {
  return { Empty: 'Empty', Indexing: 'Indexing…', NeedsAttention: 'Needs attention', Ready: 'Ready' }[status] || status || 'Empty';
}
function statusTone(status) {
  if (status === 'Indexing') return 'tone-indexing';
  if (status === 'NeedsAttention') return 'tone-warn';
  if (status === 'Ready') return 'tone-ready';
  return '';
}

async function load({ background = false } = {}) {
  // Foreground load (panel open) shows the placeholder.
  // Background refreshes (tool events, run completion) update the list in
  // place — same rationale as PlaybooksPanel: no swap-and-loading flicker.
  if (!background) loading.value = true;
  error.value = '';
  try {
    const rows = await api('/api/knowledge');
    installed.value = Array.isArray(rows) ? rows : (rows?.items ?? []);
  } catch (e) {
    if (!(e instanceof ApiUnauthorized) && !background) error.value = 'Could not load knowledge bases';
  } finally { loading.value = false; }
}

async function remove(kb) {
  if (busy.value) return;
  confirmSvc.require({
    header: 'Delete knowledge base',
    message: `Delete "${kb.name}"? Its files and the agent's access to them go away. This cannot be undone.`,
    acceptLabel: 'Delete',
    rejectLabel: 'Cancel',
    accept: async () => {
      busy.value = kb.id;
      try {
        await api(`/api/knowledge/${kb.id}`, { method: 'DELETE' });
        installed.value = installed.value.filter(k => k.id !== kb.id);
        // Agents' Knowledge tabs and any KB-count consumers refresh.
        window.dispatchEvent(new CustomEvent('aj:knowledge-changed'));
        window.dispatchEvent(new CustomEvent('aj:workspace-changed'));
        toast.add({ severity: 'success', summary: `${kb.name} deleted`, detail: 'The knowledge base was removed', life: 4000 });
      } catch (e) {
        if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Delete failed', detail: friendlyError(e, 'Could not delete the knowledge base — please try again.'), life: 4000 });
      } finally { busy.value = ''; }
    },
  });
}

// ── New KB dialog (manual creation) ──
// Folder-safe characters only (no slashes), 1–64 chars, unique in the list.
const newOpen = ref(false);
const newName = ref('');
const newDesc = ref('');   // what the KB contains + when the agent should search it — feeds the agent's tool description verbatim
const newError = ref('');
const creating = ref(false);

function validateKbName(raw) {
  const name = raw.trim();
  if (!name) return 'Name is required.';
  if (name.length > 64) return 'Keep the name under 64 characters.';
  if (!/^[A-Za-z0-9][A-Za-z0-9 _.-]*$/.test(name)) return 'Use letters, numbers, spaces, dots, dashes or underscores — no slashes.';
  if (installed.value.some(k => k.name.toLowerCase() === name.toLowerCase())) return 'A knowledge base with this name already exists.';
  return '';
}

async function create() {
  const err = validateKbName(newName.value);
  newError.value = err;
  if (err) return;
  creating.value = true;
  const name = newName.value.trim();
  const description = newDesc.value.trim();
  try {
    const created = await api('/api/knowledge', { method: 'POST', body: { name, description: description || null } });
    installed.value = [...installed.value, { id: created?.id, name, description: description || null, fileCount: 0, chunkCount: 0, status: 'Empty' }];
    newName.value = '';
    newDesc.value = '';
    newOpen.value = false;
    window.dispatchEvent(new CustomEvent('aj:knowledge-changed'));
    toast.add({ severity: 'success', summary: `${name} created`, detail: 'Add files to it — the agent can search them for context', life: 4000 });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) newError.value = friendlyError(e, 'Could not create the knowledge base — please try again.');
  } finally { creating.value = false; }
}

// Reload whenever the panel opens — and once at mount: the panel defaults
// to open, so a page refresh never flips `open` and must still fetch.
watch(open, (o) => { if (o) load(); }, { immediate: true });

// Refresh signals, four layers so the list never goes stale no matter HOW
// the KB was created/updated (agent tool, dialog, SSE broadcast). All
// SILENT (list updates in place, no loading placeholder). Debounced 800ms:
// several signals can fire for one save.
let refreshTimer = null;
function scheduleRefresh() {
  if (refreshTimer) return;
  refreshTimer = setTimeout(() => { refreshTimer = null; load({ background: true }); }, 800);
}
function onWorkspaceChanged() { scheduleRefresh(); }
function onKnowledgeChanged() { scheduleRefresh(); }
watch(() => chat.isStreaming, (streaming, prev) => { if (prev && !streaming) scheduleRefresh(); });
if (typeof window !== 'undefined') {
  window.addEventListener('aj:workspace-changed', onWorkspaceChanged);
  window.addEventListener('aj:knowledge-changed', onKnowledgeChanged);
}
onBeforeUnmount(() => {
  if (refreshTimer) { clearTimeout(refreshTimer); refreshTimer = null; }
  window.removeEventListener('aj:workspace-changed', onWorkspaceChanged);
  window.removeEventListener('aj:knowledge-changed', onKnowledgeChanged);
});
defineExpose({ load });

function openKb(k) {
  contentDialog.value?.open({ id: k.id, name: k.name, description: k.description, status: k.status, lastIndexedAt: k.lastIndexedAt });
}
</script>

<template>
  <WsPanel v-model:open="open" panel-id="knowledge" title="Knowledge Bases" :count="installed.length || null"
           :busy="loading" :error="error" @retry="load" :width="272">
    <template #search>
      <input v-model="query" type="text" placeholder="Search knowledge bases" aria-label="Search knowledge bases"
             class="panel-search" />
    </template>
    <template #actions>
      <WsIconButton icon="plus" label="New knowledge base" @click="newOpen = true" />
    </template>

    <WsPanelEmpty v-if="query && !filteredRows.length" icon="search" label="No matches"
                  hint="No knowledge bases match your search." />
    <WsPanelEmpty v-else-if="!filteredRows.length" icon="database" label="No knowledge bases yet"
                  hint="A private library the AI can search for grounded answers."
                  cta-label="New knowledge base" cta-variant="primary" @cta="newOpen = true" />
    <ul v-else class="rows">
      <li v-for="k in filteredRows" :key="k.id" class="row-item">
        <div class="row-main" role="button" tabindex="0" :aria-label="`Open knowledge base ${k.name}`"
             @click="openKb(k)" @keydown.enter="openKb(k)" @keydown.space.prevent="openKb(k)">
          <span class="row-leading">
            <WsIcon name="database" :size="14" class="led" />
          </span>
          <span class="row-body">
            <span class="row-title ws-truncate">{{ k.name }}</span>
            <span v-if="k.description" class="row-desc desc-clamp" :title="k.description">{{ k.description }}</span>
            <span class="row-meta" :title="k.lastIndexedAt ? `Last indexed ${timeAgo(k.lastIndexedAt)}` : 'Not indexed yet'">
              {{ k.fileCount ?? 0 }} {{ (k.fileCount ?? 0) === 1 ? 'file' : 'files' }} ·
              <span :class="statusTone(k.status)">{{ statusLabel(k.status) }}</span><template v-if="k.lastIndexedAt"> · {{ timeAgo(k.lastIndexedAt) }}</template>
            </span>
          </span>
          <WsIconButton icon="trash" label="Delete knowledge base" danger
                        class="row-act act-reveal" :disabled="busy === k.id"
                        @click.stop="remove(k)" />
        </div>
      </li>
    </ul>
  </WsPanel>

  <!-- New KB dialog: name + validation, no file plumbing (files are added
       inside the content dialog once the KB exists). -->
  <WsDialog :open="newOpen" width="384px" @close="newOpen = false">
    <template #title>New knowledge base</template>
    <div class="dlg-col">
      <div class="field">
        <label class="microlabel" for="kb-new-name">Name</label>
        <WsInput id="kb-new-name" v-model="newName" placeholder="e.g. product-docs" aria-label="Knowledge base name"
                 :invalid="!!newError" :disabled="creating" @keyup.enter="create" />
      </div>
      <div class="field">
        <label class="microlabel" for="kb-new-desc">Description <span class="lbl-soft">(what the AI should know about it)</span></label>
        <textarea id="kb-new-desc" v-model="newDesc" rows="2" class="desc-input"
                  placeholder="e.g. Latvian tax law acts from likumi.lv — search here for VAT rates, deadlines and article numbers"
                  aria-label="Knowledge base description" :disabled="creating"></textarea>
      </div>
      <p class="field-hint">Describe what's inside, so the AI knows when to search this knowledge base.</p>
      <p v-if="newError" class="form-error">{{ newError }}</p>
    </div>
    <template #footer>
      <WsButton variant="secondary" size="lg" @click="newOpen = false">Cancel</WsButton>
      <WsButton variant="primary" size="lg" :disabled="creating" @click="create">Create</WsButton>
    </template>
  </WsDialog>
  <KnowledgeBaseContentDialog ref="contentDialog" />
</template>

<style scoped>
/* Rows: WsRow anatomy inlined (multi-line rows), token measures. */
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
.row-title { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); min-width: 0; }
.row-desc { font-size: var(--ws-fs-11); color: var(--ws-muted); }
.desc-clamp {
  display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden;
}
.row-meta { font-size: var(--ws-fs-11); color: var(--ws-muted); font-variant-numeric: tabular-nums; }
.tone-indexing { color: var(--ws-primary); }
.tone-warn { color: color-mix(in srgb, var(--ws-ink) 45%, transparent); }
.tone-ready { color: var(--ws-primary); }
.row-act { flex: none; }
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

.dlg-col { display: flex; flex-direction: column; gap: 12px; }
.field { display: flex; flex-direction: column; gap: 4px; }
.microlabel {
  font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-muted);
  text-transform: uppercase; letter-spacing: .05em;
}
.lbl-soft { color: var(--ws-muted); font-weight: 500; text-transform: none; letter-spacing: 0; }
.desc-input {
  width: 100%; padding: 8px 12px; resize: vertical; min-height: 52px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); line-height: 1.6; font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease;
}
.desc-input:focus { border-color: var(--ws-primary); outline: none; }
.desc-input::placeholder { color: var(--ws-muted); }
@media (max-width: 640px) { .desc-input { font-size: var(--ws-fs-16); } }
.field-hint { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-muted); }
.form-error { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-error); }
</style>
