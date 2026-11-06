<!--
  KnowledgeBaseContentDialog — KB viewer (WsDialog chrome,
  PlaybookContentDialog anatomy). Org-level KBs: shows the indexed file
  ledger (path, size, status, indexedAt), add-file via multipart upload to
  the KB route, "add from project files" (picker over /api/storage/list
  scope project; the server pulls the bytes itself), per-file delete, and a
  test-search box hitting the KB search route so users can sanity-check
  retrieval. Every mutation (description save, upload, add-from-project,
  remove) dispatches 'aj:knowledge-changed' so the panel + agents' Knowledge
  tab stay fresh.
  Imperative: const d = useTemplateRef('d'); d.value?.open({ id, name, status?, lastIndexedAt? }).
-->
<script setup>
import { ref, computed, onBeforeUnmount } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { useToast } from 'primevue/usetoast';
import { useConfirm } from 'primevue/useconfirm';
import { api, ApiUnauthorized, friendlyError } from '../utils/api.js';
import { formatBytes, timeAgo } from '../utils/format.js';
import { iconSvgOf } from '../utils/fileIcon.js';
import { WsIcon, WsIconButton, WsDialog, WsButton, WsChip } from '../ui/index.js';

const visible = ref(false);
const loading = ref(true);
const error = ref('');
const kbId = ref('');
const name = ref('');
const description = ref('');        // AI-facing guidance: contents + when to search; PUTs to the KB row and feeds the agent's tool description
const descDirty = ref(false);
const descSaving = ref(false);
const kbStatus = ref('');
const kbIndexedAt = ref(null);
const files = ref([]);              // [{ path, sizeBytes, addedAt, status, chunkCount, error }]
const uploading = ref(false);
const busyPath = ref('');

// Pick-a-project-file mode: a tiny two-pane browse of the project storage —
// folders on click, files selectable. Reuses the workspace list route.
const picking = ref(false);
const pickDir = ref('');
const pickRows = ref([]);           // [{ kind: 'folder'|'file', name, path, size }]
const pickLoading = ref(false);
const pickSelected = ref(new Set());

const chat = useChatStore();
const toast = useToast();
const confirmSvc = useConfirm();

const pid = () => chat.activeProject?.id || '';

const sortedFiles = computed(() =>
  [...files.value].sort((a, b) => String(a.path).localeCompare(String(b.path), undefined, { numeric: true })));

async function open(opts) {
  visible.value = true;
  loading.value = true; error.value = '';
  kbId.value = opts.id || '';
  name.value = opts.name || '';
  description.value = opts.description || '';
  descDirty.value = false;
  kbStatus.value = opts.status || '';
  kbIndexedAt.value = opts.lastIndexedAt || null;
  files.value = [];
  closePicker();
  await loadFiles();
}

// Close-with-pending-edits: auto-save instead of discarding (or nagging).
// Fire-and-forget — the PUT is idempotent and the toast still confirms.
function autoSaveDescription() {
  if (descDirty.value && !descSaving.value) void saveDescription();
}

async function saveDescription() {
  if (!kbId.value || !descDirty.value) return;
  descSaving.value = true;
  try {
    await api(`/api/knowledge/${kbId.value}`, { method: 'PUT', body: { name: name.value, description: description.value.trim() || null } });
    descDirty.value = false;
    toast.add({ severity: 'success', summary: 'Description saved', detail: 'The AI agent sees it on its next run', life: 4000 });
    window.dispatchEvent(new CustomEvent('aj:workspace-changed'));
    window.dispatchEvent(new CustomEvent('aj:knowledge-changed'));
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Save failed', detail: friendlyError(e, 'Could not save the description — please try again.'), life: 5000 });
  } finally { descSaving.value = false; }
}

async function loadFiles() {
  try {
    const data = await api(`/api/knowledge/${kbId.value}/files`);
    const rows = Array.isArray(data) ? data : (data?.files ?? []);
    files.value = rows.map(f => ({
      path: f.storagePath ?? f.StoragePath ?? '',
      sizeBytes: f.size ?? f.Size ?? null,
      addedAt: f.indexedAt ?? f.IndexedAt ?? null,
      status: f.status ?? f.Status ?? '',
      chunkCount: f.chunkCount ?? f.ChunkCount ?? 0,
      error: f.error ?? f.Error ?? '',
    }));
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) error.value = 'Could not load the knowledge base contents';
  } finally { loading.value = false; }
}

// ── add files: device upload (multipart to the KB route) ──
const fileInput = ref(null);
async function onFilesPicked(ev) {
  const picked = [...(ev.target.files || [])];
  ev.target.value = '';
  if (!picked.length) return;
  uploading.value = true;
  const failed = await uploadFiles(picked);
  uploading.value = false;
  if (failed.length) toast.add({ severity: 'error', summary: 'Upload failed', detail: `Could not add: ${failed.join(', ')}`, life: 4000 });
  window.dispatchEvent(new CustomEvent('aj:knowledge-changed'));
  await loadFiles();
}

async function uploadFiles(blobs) {
  const failed = [];
  for (const f of blobs) {
    const fd = new FormData();
    fd.append('file', f);
    try {
      const res = await api(`/api/knowledge/${kbId.value}/files`, { method: 'POST', body: fd });
      // Ingest is synchronous (direct to the pod) — the response reports a
      // Failed row when the pod couldn't index the file.
      for (const r of res?.files ?? []) {
        if (r.status === 'Failed') failed.push(`${r.name || f.name}${r.error ? ` (${r.error})` : ''}`);
      }
    } catch (e) {
      if (e instanceof ApiUnauthorized) return failed;
      failed.push(f.name);
    }
  }
  return failed;
}

// ── add from project files ──
function openPicker() {
  picking.value = true;
  pickDir.value = '';
  pickSelected.value = new Set();
  browsePick('');
}
function closePicker() {
  picking.value = false;
  pickDir.value = '';
  pickRows.value = [];
  pickSelected.value = new Set();
}
async function browsePick(dir) {
  pickLoading.value = true;
  try {
    const q = new URLSearchParams({ scope: 'project:' + pid() });
    if (dir) q.set('path', dir);
    const data = await api('/api/storage/list?' + q.toString());
    const folders = (data?.folders || data?.Folders || []).map(f => ({ kind: 'folder', name: f.name ?? f.Name, path: f.path ?? f.Path }));
    const ffiles = (data?.files || data?.Files || []).map(f => ({ kind: 'file', name: f.name ?? f.Name, path: f.path ?? f.Path, size: f.size ?? f.Size ?? 0 }));
    pickRows.value = [...folders, ...ffiles];
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Could not list project files', detail: friendlyError(e, 'Please try again.'), life: 4000 });
    pickRows.value = [];
  } finally { pickLoading.value = false; }
}
function enterPickFolder(row) {
  pickDir.value = row.path;
  browsePick(row.path);
}
function upPickDir() {
  const parent = pickDir.value.split('/').slice(0, -1).join('/');
  pickDir.value = parent;
  browsePick(parent);
}
function togglePick(row) {
  const next = new Set(pickSelected.value);
  if (next.has(row.path)) next.delete(row.path); else next.add(row.path);
  pickSelected.value = next;
}
async function addPicked() {
  const paths = [...pickSelected.value];
  if (!paths.length) return;
  uploading.value = true;
  // ONE server request: the API pulls the bytes from project storage itself
  // (same volume the sandbox mounts) and runs extract→chunk→embed→ingest
  // with bounded parallelism — no browser download/re-upload round-trip,
  // no per-file POSTs. Bounded at 200 paths per request (server contract).
  const failed = [];
  for (let i = 0; i < paths.length; i += 200) {
    const batch = paths.slice(i, i + 200);
    try {
      const res = await api(`/api/knowledge/${kbId.value}/files/from-project`, {
        method: 'POST',
        body: { project: pid(), paths: batch },
      });
      for (const r of res?.files ?? []) {
        if (r.status === 'Failed') failed.push(`${r.name}${r.error ? ` (${r.error})` : ''}`);
      }
    } catch (e) {
      if (e instanceof ApiUnauthorized) { uploading.value = false; return; }
      failed.push(...batch);
    }
  }
  uploading.value = false;
  closePicker();
  if (failed.length) toast.add({ severity: 'error', summary: 'Some files could not be added', detail: failed.join(', '), life: 6000 });
  window.dispatchEvent(new CustomEvent('aj:knowledge-changed'));
  await loadFiles();
}

// Select-all: every FILE in the currently browsed folder (folders toggle to
// recurse later — bulk-add is flat per folder, which matches the mental
// model of "add this folder's documents").
function selectAllInFolder() {
  const files = pickRows.value.filter(r => r.kind === 'file');
  const next = new Set(pickSelected.value);
  const allSelected = files.length > 0 && files.every(f => next.has(f.path));
  for (const f of files) {
    if (allSelected) next.delete(f.path);
    else next.add(f.path);
  }
  pickSelected.value = next;
}

// ── delete one file ──
function removeFile(f) {
  confirmSvc.require({
    header: 'Remove file',
    message: `Remove "${f.path}" from this knowledge base? The file itself stays in project storage if it came from there.`,
    acceptLabel: 'Remove',
    rejectLabel: 'Cancel',
    accept: async () => {
      busyPath.value = f.path;
      try {
        await api(`/api/knowledge/${kbId.value}/files?path=${encodeURIComponent(f.path)}`, { method: 'DELETE' });
        files.value = files.value.filter(x => x.path !== f.path);
        window.dispatchEvent(new CustomEvent('aj:knowledge-changed'));
      } catch (e) {
        if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Remove failed', detail: friendlyError(e, 'Could not remove the file — please try again.'), life: 4000 });
      } finally { busyPath.value = ''; }
    },
  });
}

onBeforeUnmount(() => { uploading.value = false; });
defineExpose({ open });
</script>

<template>
  <WsDialog :open="visible" width="640px" @close="autoSaveDescription(); visible = false">
    <template #title>
      <span class="head-row">
        <WsIcon name="database" :size="18" class="head-glyph" />
        <span class="head-name ws-truncate">{{ name }}</span>
        <!-- Status chip: one compact truth about the KB's index state -->
        <WsChip v-if="kbStatus" :title="kbStatus" class="status-chip" :class="statusClass(kbStatus)">
          <span class="status-dot" :class="dotClass(kbStatus)" />{{ kbStatus }}<template v-if="kbIndexedAt"> · {{ timeAgo(kbIndexedAt) }}</template>
        </WsChip>
      </span>
    </template>

    <div class="dlg-col">
      <div v-if="loading" class="state-note">Loading…</div>
      <div v-else-if="error" class="state-note">{{ error }}</div>

      <template v-else>
        <!-- ── 1. AI guidance ── what the agent reads verbatim when picking a KB -->
        <section class="sect">
          <div class="sect-head">
            <span class="microlabel">AI guidance</span>
            <WsButton v-if="descDirty" variant="primary" size="sm" :disabled="descSaving" @click="saveDescription">
              {{ descSaving ? 'Saving…' : 'Save' }}
            </WsButton>
          </div>
          <textarea v-model="description" rows="2" class="desc-input" @input="descDirty = true"
                    placeholder="What does this knowledge base contain, and when should the AI search it? e.g. 'Latvian tax laws from likumi.lv — VAT rates, deadlines, article numbers'"
                    aria-label="Knowledge base description for the AI agent"></textarea>
          <p class="field-hint">Describe what's inside, so the AI knows when to search this knowledge base.</p>
        </section>

        <!-- ── 2. Files ── the indexed document ledger + its add affordances -->
        <section class="sect">
          <div class="sect-head">
            <span class="microlabel">Files</span>
            <span class="count-note">{{ files.length }}</span>
            <!-- Add affordances live on the section header: one row, obvious -->
            <span class="sect-actions">
              <WsButton variant="secondary" size="sm" :disabled="uploading" @click="picking ? closePicker() : openPicker()">
                {{ picking ? 'Cancel' : 'From project' }}
              </WsButton>
              <WsButton variant="primary" size="sm" :disabled="uploading" @click="fileInput?.click()">
                {{ uploading ? 'Adding…' : 'Upload' }}
              </WsButton>
            </span>
            <input ref="fileInput" type="file" multiple class="hidden-input" @change="onFilesPicked" aria-label="Add files to knowledge base" />
          </div>

          <!-- Project-file picker: browse, tick, confirm (inline under Files) -->
          <div v-if="picking" class="picker">
            <div class="picker-bar">
              <button type="button" class="picker-up" :disabled="!pickDir" @click="upPickDir">↑ Up</button>
              <span class="picker-path ws-truncate">project:{{ pickDir ? '/' + pickDir : '/' }}</span>
              <button type="button" class="picker-all"
                      :disabled="!pickRows.some(r => r.kind === 'file')"
                      @click="selectAllInFolder">
                {{ pickRows.filter(r => r.kind === 'file').every(f => pickSelected.has(f.path)) && pickRows.some(r => r.kind === 'file') ? 'Deselect all' : 'Select all' }}
              </button>
            </div>
            <div class="picker-body">
              <div v-if="pickLoading" class="state-note">Loading…</div>
              <div v-else-if="!pickRows.length" class="state-note">Empty folder</div>
              <button v-for="r in pickRows" :key="r.kind + r.path" type="button"
                      class="picker-row" @click="r.kind === 'folder' ? enterPickFolder(r) : togglePick(r)">
                <WsIcon v-if="r.kind === 'folder'" name="folder" :size="14" class="led" />
                <span v-else class="pick-check" :class="pickSelected.has(r.path) ? 'checked' : ''">
                  <WsIcon name="check" :size="14" />
                </span>
                <span class="picker-name ws-truncate">{{ r.name }}</span>
                <span v-if="r.kind === 'file'" class="picker-size">{{ formatBytes(r.size) }}</span>
              </button>
            </div>
            <div class="picker-foot">
              <span class="picker-count">{{ pickSelected.size }} selected</span>
              <WsButton variant="primary" size="sm" :disabled="!pickSelected.size || uploading" @click="addPicked">
                Add selected
              </WsButton>
            </div>
          </div>

          <!-- The ledger: path · status chip · size · age · remove -->
          <div v-if="!files.length" class="empty-ledger">
            No files yet — the agent searches this knowledge base once files are added.
          </div>
          <div v-else class="ledger">
            <div v-for="(f, i) in sortedFiles" :key="f.path"
                 class="ledger-row" :class="i > 0 ? 'ledger-divided' : ''">
              <span class="file-icon" v-html="iconSvgOf(f.path)" />
              <span class="ledger-path ws-truncate" :title="f.error ? `${f.status}: ${f.error}` : f.path">{{ f.path }}</span>
              <WsChip v-if="f.status && f.status !== 'Indexed'"
                      :title="f.error || f.status" class="ledger-status"
                      :class="f.status === 'Failed' ? 'status-fail' : 'status-run'">{{ f.status }}</WsChip>
              <span v-if="f.sizeBytes != null" class="ledger-size">{{ formatBytes(f.sizeBytes) }}</span>
              <span v-if="f.addedAt" class="ledger-age">{{ timeAgo(f.addedAt) }}</span>
              <WsIconButton icon="trash" label="Remove file from knowledge base" danger small
                            class="ledger-remove act-reveal" :disabled="busyPath === f.path"
                            @click="removeFile(f)" />
            </div>
          </div>
        </section>
      </template>
    </div>

    <template #footer>
      <WsButton variant="primary" size="lg" @click="visible = false">Close</WsButton>
    </template>
  </WsDialog>
</template>

<script>
// helpers for the status chip classes (template-only); merged with setup.
export default {
  methods: {
    statusClass(s) { return s === 'Ready' ? 'chip-ready' : s === 'Failed' ? 'chip-fail' : ''; },
    dotClass(s) { return s === 'Ready' ? 'dot-ready' : s === 'Failed' ? 'dot-fail' : 'dot-idle'; },
  },
};
</script>

<style scoped>
.head-row { display: flex; align-items: center; gap: 8px; min-width: 0; }
.head-glyph { color: var(--ws-primary); flex: none; }
.head-name { font-size: var(--ws-fs-15); font-weight: 600; color: var(--ws-ink); }
.status-chip { flex: none; font-family: var(--ws-font-ui); }
.status-dot { width: 6px; height: 6px; border-radius: 999px; display: inline-block; margin-right: 4px; }
.dot-ready { background: var(--ws-primary); }
.dot-fail { background: var(--ws-error); }
.dot-idle { background: var(--ws-faint); }

.dlg-col { display: flex; flex-direction: column; gap: 20px; }
.state-note { padding: 32px 0; text-align: center; font-size: var(--ws-fs-13); color: var(--ws-muted); }

.sect { display: flex; flex-direction: column; gap: 6px; }
.sect-head { display: flex; align-items: center; gap: 8px; }
.sect-actions { margin-left: auto; display: inline-flex; align-items: center; gap: 6px; }
.count-note { font-size: var(--ws-fs-11); color: var(--ws-muted); }

.microlabel {
  font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-muted);
  text-transform: uppercase; letter-spacing: .05em;
}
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
.field-hint { margin: 0; font-size: var(--ws-fs-11); color: var(--ws-muted); }
.hidden-input { display: none; }

/* Project-file picker */
.picker { border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg); overflow: hidden; }
.picker-bar {
  display: flex; align-items: center; gap: 8px; padding: 0 12px; height: 36px;
  border-bottom: 1px solid var(--ws-border); background: var(--ws-surface-50);
  font-size: var(--ws-fs-12); color: var(--ws-muted);
}
.picker-up { border: 0; background: none; padding: 0; cursor: pointer; color: var(--ws-muted); font-size: var(--ws-fs-12); font-family: var(--ws-font-ui); }
.picker-up:hover:not(:disabled) { color: var(--ws-ink); }
.picker-up:disabled { opacity: .4; cursor: not-allowed; }
.picker-path { flex: 1; min-width: 0; }
.picker-all { border: 0; background: none; padding: 0; cursor: pointer; color: var(--ws-primary); font-size: var(--ws-fs-12); font-weight: 500; font-family: var(--ws-font-ui); }
.picker-all:disabled { opacity: .4; cursor: not-allowed; }
.picker-body { max-height: 224px; overflow-y: auto; overflow-x: hidden; padding: 6px; font-size: var(--ws-fs-13); }
.picker-row {
  display: flex; align-items: center; gap: 8px; width: 100%;
  padding: 6px 8px; border: 0; background: none; cursor: pointer;
  border-radius: var(--ws-radius-md); text-align: left; font-family: var(--ws-font-ui);
  transition: background var(--ws-dur-fast) ease;
}
.picker-row:hover { background: var(--ws-surface-50); }
.led { color: var(--ws-muted); flex: none; }
.pick-check { width: 16px; display: inline-flex; justify-content: center; flex: none; color: var(--ws-muted); }
.pick-check.checked { color: var(--ws-primary); }
.picker-name { flex: 1; min-width: 0; color: var(--ws-ink); }
.picker-size { flex: none; font-size: var(--ws-fs-11); color: var(--ws-muted); font-family: var(--ws-font-mono); }
.picker-foot {
  display: flex; align-items: center; justify-content: space-between;
  padding: 0 12px; height: 40px; border-top: 1px solid var(--ws-border); background: var(--ws-surface-50);
}
.picker-count { font-size: var(--ws-fs-12); color: var(--ws-muted); }

/* Ledger */
.empty-ledger {
  padding: 20px; text-align: center; font-size: var(--ws-fs-13); color: var(--ws-muted);
  border: 1px dashed var(--ws-border); border-radius: var(--ws-radius-lg);
}
.ledger { display: flex; flex-direction: column; }
.ledger-row {
  display: flex; align-items: center; gap: 8px; padding: 6px 4px;
  font-size: var(--ws-fs-13); color: var(--ws-ink); border-radius: var(--ws-radius-md);
  transition: background var(--ws-dur-fast) ease;
}
.ledger-row:hover { background: var(--ws-surface-50); }
.ledger-divided { border-top: 1px solid var(--ws-border); }
.ledger-divided:hover { border-top-color: transparent; }
.file-icon { width: 16px; height: 16px; flex: none; display: inline-flex; color: var(--ws-muted); }
.file-icon :deep(svg) { width: 100%; height: 100%; }
.ledger-path { flex: 1; min-width: 0; }
.ledger-status { flex: none; font-family: var(--ws-font-ui); }
.status-fail { color: var(--ws-error); }
.status-run { color: var(--ws-primary); }
.ledger-size { flex: none; font-size: var(--ws-fs-11); color: var(--ws-muted); font-family: var(--ws-font-mono); }
.ledger-age { flex: none; font-size: var(--ws-fs-11); color: var(--ws-muted); }
.ledger-remove { flex: none; }
@media (hover: hover) {
  .act-reveal { opacity: 0; }
  .ledger-row:hover .act-reveal, .ledger-row:focus-within .act-reveal { opacity: 1; }
}
</style>
