<!--
  PlaybookContentDialog — PLAYBOOK.md viewer (WsDialog chrome,
  SkillContentDialog anatomy). Shows: playbook glyph header, parsed
  frontmatter as meta rows, the markdown body rendered, and a Files section
  (supporting scripts/references) with filename + download links.
  Imperative: const d = useTemplateRef('d'); d.value?.open({ name, projectId? }).
-->
<script setup>
import { ref, computed, defineAsyncComponent } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { api, ApiUnauthorized } from '../utils/api.js';
import { iconSvgOf } from '../utils/fileIcon.js';
import { Markdown } from 'vue-stream-markdown';
import { smComponents, smHardenOptions, smExtensions, smUiComponents } from '../utils/smConfig.js';
import { WsIcon, WsDialog, WsButton } from '../ui/index.js';
const MonacoEditor = defineAsyncComponent(() => import('./MonacoEditor.vue'));

const visible = ref(false);
const loading = ref(true);
const error = ref('');
const name = ref('');
const frontmatter = ref([]);        // [{ key, value }] — display only
let frontmatterRaw = '';            // verbatim block — reconstruction for edit
const files = ref([]);              // [{ name, path, size }]
const bodyRaw = ref('');            // markdown body after frontmatter strip
let listScope = '';
let listBase = '';
let projectId = '';


// ── Editor: ONE Monaco markdown editor over the FULL PLAYBOOK.md —
//    frontmatter, steps, notes, everything. The user edits what is; we save
//    what they see. No field/section sync, no round-trip heuristics.
const editing = ref(false);
const editSaving = ref(false);
const editError = ref('');
const editMarkdown = ref('');

function startEdit() {
  // Full file, frontmatter included — one editor, one truth.
  editMarkdown.value = (frontmatterRaw ? `---\n${frontmatterRaw}\n---\n` : '') + bodyRaw.value;
  editError.value = '';
  editing.value = true;
}
function cancelEdit() {
  editing.value = false;
  editError.value = '';
}
async function saveEdit() {
  if (editSaving.value) return;
  const md = editMarkdown.value.trim();
  if (!md) { editError.value = 'The playbook cannot be empty.'; return; }
  editSaving.value = true;
  editError.value = '';
  try {
    // projectId identifies the WORKSPACE library the save lands in.
    await api(`/api/playbooks/${encodeURIComponent(name.value)}`, {
      method: 'PUT',
      body: { markdown: md, projectId: projectId },
    });
    // Re-parse locally — the viewer refreshes without a refetch.
    const { fm, body, rawFm } = parseFrontmatter(md);
    frontmatter.value = fm;
    frontmatterRaw = rawFm;
    bodyRaw.value = body;
    editing.value = false;
    window.dispatchEvent(new CustomEvent('aj:playbooks-changed', { detail: { action: 'edited', name: name.value } }));
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) editError.value = e?.message || 'Could not save the playbook — please try again.';
  } finally { editSaving.value = false; }
}

const chat = useChatStore();


/** Split PLAYBOOK.md into frontmatter key/values + markdown body. */
function parseFrontmatter(raw) {
  if (!raw) return { fm: [], body: '', rawFm: '' };
  const m = raw.match(/^---\r?\n([\s\S]*?)\r?\n---\r?\n?([\s\S]*)$/);
  if (!m) return { fm: [], body: raw, rawFm: '' };
  const fm = [];
  for (const line of m[1].split(/\r?\n/)) {
    const kv = line.match(/^([A-Za-z0-9_-]+)\s*:\s*(.*)$/);
    if (kv && kv[2].trim()) fm.push({ key: kv[1], value: kv[2].trim().replace(/^["']|["']$/g, '') });
  }
  return { fm, body: m[2], rawFm: m[1] };
}

async function open(opts) {
  visible.value = true;
  loading.value = true; error.value = '';
  name.value = opts.name || '';
  frontmatter.value = []; files.value = []; bodyRaw.value = '';
  editing.value = false; editError.value = '';
  listScope = ''; listBase = '';

  try {
    projectId = opts.projectId || chat.activeProject?.id || '';
    // Playbooks live in the WORKSPACE; the read endpoint resolves one for us
    // and returns its id, so the file listing uses the SAME scope.
    const base = `.playbooks/${opts.name}`;

    // Playbook markdown + parsed steps in one call (server-side parse,
    // resolved workspace → official; source tells which scope served it).
    const res = await api(`/api/playbooks/${encodeURIComponent(opts.name)}?projectId=${encodeURIComponent(projectId)}`);
    const { fm, body, rawFm } = parseFrontmatter(res.markdown || '');
    frontmatter.value = fm;
    frontmatterRaw = rawFm;
    bodyRaw.value = body;

    // Supporting files (scripts/, references/) — the WORKSPACE library, which
    // is where playbooks now live. The scope token carries the workspace id;
    // the API gates it on the workspace capability.
    const wsId = res.workspaceId || '';
    const wsScope = wsId ? `workspace:${wsId}` : 'user';
    const listing = await api(`/api/storage/list?scope=${encodeURIComponent(wsScope)}&path=${encodeURIComponent(base)}`);
    files.value = (listing?.files || []).filter(f => (f.name || f.Name || '').toUpperCase() !== 'PLAYBOOK.MD')
      .map(f => ({ name: f.name || f.Name, path: f.path || f.Path, size: f.size ?? f.Size ?? null }));
    listScope = wsScope;
    listBase = base;
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) error.value = 'Could not load playbook contents';
  } finally { loading.value = false; }
}

function downloadUrl(f) {
  return `/api/storage/download?scope=${encodeURIComponent(listScope)}&path=${encodeURIComponent(listBase ? listBase + '/' + f.path : f.path)}`;
}

defineExpose({ open });
</script>

<template>
  <WsDialog :open="visible" width="640px" @close="visible = false">
    <template #title>
      <span class="head-row">
        <WsIcon name="list" :size="18" class="head-glyph" />
        <span class="head-name ws-truncate">{{ name }}</span>
      </span>
    </template>
    <template #header-actions>
      <WsButton v-if="!loading && !error && !editing" variant="secondary" size="sm" @click="startEdit">
        Edit
      </WsButton>
    </template>

    <div class="dlg-col">
      <div v-if="loading" class="state-note">Loading…</div>
      <div v-else-if="error" class="state-note">{{ error }}</div>

      <template v-else-if="editing">
        <!-- One editor, one truth: the full PLAYBOOK.md in Monaco (markdown). -->
        <div class="edit-col">
          <div class="edit-head">
            <span class="microlabel">PLAYBOOK.md</span>
            <div class="edit-actions">
              <WsButton variant="ghost" size="sm" :disabled="editSaving" @click="cancelEdit">Cancel</WsButton>
              <WsButton variant="primary" size="sm" :disabled="editSaving" @click="saveEdit">
                {{ editSaving ? 'Saving…' : 'Save' }}
              </WsButton>
            </div>
          </div>
          <div class="monaco-host">
            <MonacoEditor :value="editMarkdown" language="markdown"
                          :options="{ lineNumbers: 'on', folding: true, renderLineHighlight: 'none', contextmenu: true, scrollBeyondLastLine: false, wordWrap: 'on', fontSize: 12.5, padding: { top: 10, bottom: 10 } }"
                          @update:value="editMarkdown = $event"
                          class="monaco-fill" />
          </div>
          <p v-if="editError" class="form-error">{{ editError }}</p>
        </div>
      </template>

      <template v-else>
        <!-- Frontmatter: quiet meta rows -->
        <dl v-if="frontmatter.length" class="fm-list">
          <div v-for="f in frontmatter" :key="f.key" class="fm-row">
            <dt class="fm-key">{{ f.key }}</dt>
            <dd class="fm-val">{{ f.value }}</dd>
          </div>
        </dl>

        <!-- PLAYBOOK.md body, rendered (static markdown — settled text) -->
        <div v-if="bodyRaw" class="md-body">
          <div class="sm-host"><Markdown :content="bodyRaw" mode="static" :extensions="smExtensions" :components="smComponents" :harden-options="smHardenOptions" :ui-components="smUiComponents" /></div>
        </div>

        <!-- Supporting files with download -->
        <div v-if="files.length" class="files-col">
          <span class="microlabel">Files</span>
          <a v-for="f in files" :key="f.path" :href="downloadUrl(f)" target="_blank" rel="noopener"
             class="file-row">
            <span class="file-icon" v-html="iconSvgOf(f.name)" />
            <span class="file-name ws-truncate">{{ f.name }}</span>
            <span v-if="f.size != null" class="file-size">{{ f.size }}</span>
            <WsIcon name="download" :size="14" class="file-dl" />
          </a>
        </div>
      </template>
    </div>
  </WsDialog>
</template>

<style scoped>
.head-row { display: flex; align-items: center; gap: 8px; min-width: 0; }
.head-glyph { color: var(--ws-primary); flex: none; }
.head-name { font-size: var(--ws-fs-15); font-weight: 600; color: var(--ws-ink); }

.dlg-col { display: flex; flex-direction: column; gap: 16px; }
.state-note { padding: 40px 0; text-align: center; font-size: var(--ws-fs-13); color: var(--ws-muted); }

.edit-col { display: flex; flex-direction: column; gap: 8px; }
.edit-head { display: flex; align-items: center; justify-content: space-between; }
.edit-actions { display: flex; align-items: center; gap: 6px; }
.monaco-host { height: 416px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg); overflow: hidden; }
.monaco-fill { width: 100%; height: 100%; }

.microlabel {
  font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-muted);
  text-transform: uppercase; letter-spacing: .05em;
}
.fm-list { margin: 0; display: flex; flex-direction: column; gap: 4px; font-size: var(--ws-fs-13); }
.fm-row { display: flex; gap: 8px; }
.fm-key { width: 112px; flex: none; color: var(--ws-muted); }
.fm-val { margin: 0; min-width: 0; color: var(--ws-ink); font-weight: 500; }

.md-body { color: var(--ws-ink); font-size: var(--ws-fs-13); line-height: 1.6; }
/* The library's task-list <li> carries `[&_p]:m-0`, but the <p> it wraps also
   ships `my-4` — and the utility loses on specificity, so every item kept 16px
   of dead vertical margin. Short items reserved ~42px and wrapped ones collided.
   Zero it here; the <li>'s own padding provides the rhythm. */
.md-body :deep(.task-list-item) { margin: 1px 0; }
/* A task item carries its own checkbox — the bullet is noise beside it, and
   the two markers stacked (disc + box) read as two separate controls. Keep the
   box, drop the disc, and pull the row left so the box sits where the bullet
   was. Ordinary bullets elsewhere in the body keep their disc. */
/* The library stamps the PARENT list `contains-task-list` and gives it
   `list-disc pl-5`; a `:has()` rule lost to that utility. Match the class the
   library actually sets — an ordinary <ul> keeps its disc. */
.md-body :deep(ul.contains-task-list) { list-style: none; padding-left: 2px; }
.md-body :deep(.task-list-item) { list-style: none; }
.md-body :deep(.task-list-item > p) { margin: 0; }
.md-body :deep(li > p) { margin: 0; }
.md-body :deep(h1) { font-size: var(--ws-fs-16); font-weight: 600; }
.md-body :deep(h2) { font-size: var(--ws-fs-14); font-weight: 600; }
.md-body :deep(p) { margin: 8px 0; }
.md-body :deep(ul) { margin: 8px 0; }
.md-body :deep(li) { margin: 2px 0; }
.md-body :deep(code) { font-size: var(--ws-fs-12); font-family: var(--ws-font-mono); }
.md-body :deep(pre) { background: var(--ws-code-bg); border-radius: var(--ws-radius-md); padding: 12px; font-size: var(--ws-fs-12); overflow-x: auto; }

.files-col { display: flex; flex-direction: column; gap: 4px; }
.file-row {
  display: flex; align-items: center; gap: 8px; padding: 2px 0;
  color: var(--ws-ink); font-size: var(--ws-fs-13); text-decoration: none;
  transition: color var(--ws-dur-fast) ease;
}
.file-row:hover { color: var(--ws-primary); }
.file-icon { width: 16px; height: 16px; flex: none; display: inline-flex; }
.file-icon :deep(svg) { width: 100%; height: 100%; }
.file-name { flex: 1; min-width: 0; }
.file-size { flex: none; font-size: var(--ws-fs-11); color: var(--ws-muted); font-variant-numeric: tabular-nums; }
.file-dl { flex: none; color: var(--ws-muted); }
.file-row:hover .file-dl { color: var(--ws-primary); }
.form-error { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-error); }
</style>
