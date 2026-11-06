<!--
  TransferDialog — move or copy ONE file/folder into a different workspace.

  Storage scopes are separate trees, so this is not a rename: it is a copy into
  the destination (then a delete from the source, for a move). The server
  endpoint is POST /storage/transfer, which authorizes BOTH ends — read on the
  source scope, write on the destination.

  Imperative API: const d = useTemplateRef('d'); d.value?.open(row, fromScope).
-->
<script setup>
import { ref, computed } from 'vue';
import { WsDialog, WsButton, WsIcon } from '../ui/index.js';
import { useSessionStore } from '../stores/session.js';
import { useFileOps } from '../composables/useFileOps.js';
import { emitGlobalToast } from '../utils/globalToast.js';

const emit = defineEmits(['transferred']);
const session = useSessionStore();

const visible = ref(false);
const row = ref(null);
const fromScope = ref('');
const fromLabel = ref('');     // the workspace/project you are moving FROM
const mode = ref('move');
const targetWs = ref('');        // destination workspace id
const targetProject = ref('');   // destination PROJECT id — files live in projects
const projects = ref([]);        // [{id,name}] of targetWs
const loadingProjects = ref(false);
const busy = ref(false);
const error = ref('');

// Every workspace the user can WRITE to, minus the one they are in (moving into
// the workspace you are already in is just an in-place move — the file panel's
// own drag/drop and Rename cover that, and the server would treat it as a
// same-scope operation anyway).
const destinations = computed(() => {
  const mine = fromScope.value.startsWith('workspace:') ? fromScope.value.slice('workspace:'.length) : '';
  return (session.workspaces || []).filter(w =>
    w.id !== mine &&
    (w.myAction === 'manage' || w.myAction === 'edit' || w.myAction === 'admin'));
});

const canSubmit = computed(() => !!targetProject.value && !busy.value);

async function loadProjects() {
  projects.value = [];
  targetProject.value = '';
  if (!targetWs.value) return;
  loadingProjects.value = true;
  try {
    const r = await fetch(`/api/projects/in/${encodeURIComponent(targetWs.value)}`, { credentials: 'include' });
    projects.value = r.ok ? (await r.json()) : [];
    targetProject.value = projects.value[0]?.id || '';
  } catch { projects.value = []; }
  finally { loadingProjects.value = false; }
}

function open(r, scope, label = '') {
  row.value = r;
  fromScope.value = scope;
  fromLabel.value = label;
  mode.value = 'move';
  targetWs.value = destinations.value[0]?.id || '';
  error.value = '';
  busy.value = false;
  visible.value = true;
  void loadProjects();
}

// The transfer names BOTH ends explicitly, so this composable's bound scope is
// never used — the source scope is passed per call. Binding it to '' here and
// relying on the default would send an empty fromScope.
const ops = useFileOps('', () => {});

async function submit() {
  if (!canSubmit.value) return;
  busy.value = true;
  error.value = '';
  try {
    // A file must land in a PROJECT. Sending the bare workspace scope put it in
    // the workspace LIBRARY (playbooks live there), which no file panel reads —
    // the file existed on disk and was invisible in every view (found live
    // 2026-10-25).
    const dest = 'project:' + targetProject.value;
    // Keep the file's own name; the server auto-suffixes on collision.
    const to = row.value.path.split('/').pop();
    const saved = await ops.transfer(row.value.path, to, dest, mode.value, fromScope.value);
    emitGlobalToast({
      severity: 'success',
      summary: mode.value === 'move' ? 'Moved' : 'Copied',
      detail: `“${saved}” is now in ${projects.value.find(p => p.id === targetProject.value)?.name || 'the project'}.`,
      life: 4000,
    });
    visible.value = false;
    // Tell the source panel. The dialog builds its own ops with a NO-OP change
    // callback, so without this the panel never learned the file had moved and
    // the row stayed until a manual refresh.
    emit('transferred', { path: row.value.path, mode: mode.value });
  } catch (e) {
    error.value = e?.message || 'The transfer failed.';
  } finally {
    busy.value = false;
  }
}

defineExpose({ open });
</script>

<template>
  <WsDialog :open="visible" title="Move to another workspace" width="440px"
            :dismissible="!busy" @close="visible = false">
    <div class="dlg-col">
      <p class="dlg-copy">
        <strong>{{ row?.name }}</strong> — choose a workspace. Files are copied into it,
        then removed from here when you move.
      </p>
      <p v-if="fromLabel" class="dlg-hint">
        Moving from <strong>{{ fromLabel }}</strong>
      </p>

      <div class="seg">
        <button type="button" class="seg-btn" :class="{ on: mode === 'move' }" @click="mode = 'move'">Move</button>
        <button type="button" class="seg-btn" :class="{ on: mode === 'copy' }" @click="mode = 'copy'">Copy</button>
      </div>

      <label class="ws-microlabel" for="xfer-ws">Workspace</label>
      <select id="xfer-ws" v-model="targetWs" class="ws-select" :disabled="busy" @change="loadProjects">
        <option v-for="w in destinations" :key="w.id" :value="w.id">
          {{ w.name }}
        </option>
      </select>

      <label class="ws-microlabel" for="xfer-proj">Project</label>
      <select id="xfer-proj" v-model="targetProject" class="ws-select" :disabled="busy || loadingProjects">
        <option v-if="loadingProjects" value="">Loading…</option>
        <option v-for="p in projects" :key="p.id" :value="p.id">{{ p.name }}</option>
      </select>
      <p v-if="!loadingProjects && targetWs && !projects.length" class="dlg-hint">
        That workspace has no projects yet. Create one there first — files live in projects.
      </p>

      <p v-if="!destinations.length" class="dlg-hint">
        You can only write to your own workspace right now. Ask an administrator
        for access to a shared workspace.
      </p>
      <p v-if="error" class="dlg-error">{{ error }}</p>
    </div>

    <template #footer>
      <WsButton variant="ghost" size="lg" :disabled="busy" @click="visible = false">Cancel</WsButton>
      <WsButton variant="primary" size="lg" :disabled="!canSubmit" @click="submit">
        {{ busy ? 'Working…' : (mode === 'move' ? 'Move here' : 'Copy here') }}
      </WsButton>
    </template>
  </WsDialog>
</template>

<style scoped>
.dlg-col { display: flex; flex-direction: column; gap: 10px; }
.dlg-copy { font-size: var(--ws-fs-13); color: var(--ws-muted); line-height: 1.45; margin: 0; }
.dlg-copy strong { color: var(--ws-ink); font-weight: 600; }
.dlg-hint { font-size: var(--ws-fs-12); color: var(--ws-muted); margin: 0; line-height: 1.4; }
.dlg-error { font-size: var(--ws-fs-12); color: var(--ws-danger, #dc2626); margin: 0; }

/* Segmented Move/Copy — two mutually exclusive modes, so a segmented control
   reads as one choice rather than two checkboxes. */
.seg { display: inline-flex; border: 1px solid var(--ws-border); border-radius: 6px; overflow: hidden; align-self: flex-start; }
.seg-btn {
  padding: 4px 14px; font-size: var(--ws-fs-12); background: transparent;
  color: var(--ws-muted); border: 0; cursor: pointer;
}
.seg-btn.on { background: var(--ws-primary); color: #fff; }

/* Same select treatment as AgentEditorDialog: padding, radius token, UI font,
   transition and a primary focus ring. The previous local style was an older
   minimal variant (6px 8px, hard-coded 6px radius, no focus state), which is why
   these dropdowns looked out of step with the rest of the app. */
.ws-select {
  width: 100%; padding: 8px 12px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease;
  appearance: auto;
}
.ws-select:focus { border-color: var(--ws-primary); outline: none; }
</style>
