<!--
  SkillContentDialog — SKILL.md viewer (WsDialog chrome). Shows: per-file
  icon header, parsed frontmatter as clean meta rows, the SKILL.md body
  rendered as markdown, and the file list (for installed skills; catalog
  skills show their GitHub source) with filename + download.
  Imperative: const d = useTemplateRef('d'); d.value?.open({ name, source:
  'installed' | 'catalog', id?, projectId? }).
-->
<script setup>
import { ref, computed, defineAsyncComponent } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { api, ApiUnauthorized } from '../utils/api.js';
import { iconSvgOf } from '../utils/fileIcon.js';
import { Markdown } from 'vue-stream-markdown';
import { smComponents, smHardenOptions, smExtensions, smUiComponents } from '../utils/smConfig.js';
import { WsChip, WsDialog, WsIcon, WsIconButton, WsButton } from '../ui/index.js';
const MonacoEditor = defineAsyncComponent(() => import('./MonacoEditor.vue'));

const visible = ref(false);
const loading = ref(true);
const error = ref('');

// ── Inline editor: ONE Monaco markdown editor over the FULL SKILL.md —
//    installed skills only (catalog skills are org-owned, admin-managed).
const editing = ref(false);
const editSaving = ref(false);
const editError = ref('');
const editMarkdown = ref('');
const name = ref('');
const isOfficial = ref(false);
const isFeatured = ref(false);
const frontmatter = ref([]);        // [{ key, value }]
const files = ref([]);              // installed: [{ name, path, size }]
const bodyRaw = ref('');            // markdown fallback if render throws
const source = ref('installed');    // 'installed' | 'catalog' — editing only for installed
let frontmatterRaw = '';          // the EXACT SKILL.md text — the editor buffer
const skillMdPath = ref('');        // storage path of SKILL.md (installed) — reactive: canEdit depends on it
let listScope = '';               // storage scope for file downloads
let listBase = '';                // folder base for file downloads

const chat = useChatStore();

const hasContent = computed(() => frontmatter.value.length > 0 || bodyRaw.value || files.value.length);
// Editing requires an INSTALLED skill with a SKILL.md on disk — catalog
// skills are org-owned and admin-managed.
// Editing works for BOTH sources: installed skills (project scope) and
// catalog skills (org scope — org storage is member-writable, same rule the
// My-files drive uses). Catalog edits land in the ORG library copy; they do
// not retroactively change project installs (install copies are snapshots).
// An INSTALLED skill is a project copy the caller owns — always editable.
//
// A CATALOG skill lives in org storage (.skills/{name}/). "Official" there means
// the row was published from the system org, NOT that the caller may not touch
// it: the owning org (Platform Administration) must be able to edit its own
// published skills, which is the whole point of the editor. Read-only applies to
// a tenant consuming someone ELSE's catalog — and that is already enforced
// server-side by the storage scope's capability check, so gating here on a flag
// the caller may not even receive only hid the button.
const canEdit = computed(() => !!skillMdPath.value && (source.value === 'installed' || source.value === 'catalog'));

/** Split SKILL.md into frontmatter key/values + markdown body. */
function parseFrontmatter(raw) {
  if (!raw) return { fm: [], body: '' };
  const m = raw.match(/^---\r?\n([\s\S]*?)\r?\n---\r?\n?([\s\S]*)$/);
  if (!m) return { fm: [], body: raw };
  const fm = [];
  for (const line of m[1].split(/\r?\n/)) {
    const kv = line.match(/^([A-Za-z0-9_-]+)\s*:\s*(.*)$/);
    if (kv && kv[2].trim()) fm.push({ key: kv[1], value: kv[2].trim().replace(/^["']|["']$/g, '') });
  }
  return { fm, body: m[2] };
}

async function open(opts) {
  visible.value = true;
  loading.value = true; error.value = '';
  name.value = opts.name || '';
  isOfficial.value = !!opts.isOfficial;
  isFeatured.value = !!opts.isFeatured;
  source.value = opts.source || 'installed';
  frontmatter.value = []; files.value = []; bodyRaw.value = '';
  editing.value = false; editError.value = '';
  listScope = ''; listBase = '';

  try {
    if (opts.source === 'catalog') {
      // Catalog: server reads SKILL.md + file list from ORG storage
      // (.skills/{name}/) — ingested at admin save time. No GitHub.
      const res = await api(`/api/skills/directory/${opts.id}/content`);
      const { fm, body } = parseFrontmatter(res.skillMd || '');
      frontmatter.value = fm;
      bodyRaw.value = body;
      files.value = (res.files || []).map(f => ({ name: f.name, path: f.name, size: f.size }));
      // Catalog file downloads come from the org scope.
      listScope = 'org';
      listBase = `.skills/${opts.name}`;
      // `skillMdPath` gates the Edit affordance, and the catalog branch never
      // set it — so a catalog skill could never be edited, despite the comment
      // on canEdit claiming it could. The path is known from listBase; the save
      // path (upload to listScope/listBase) already worked.
      skillMdPath.value = `${listBase}/SKILL.md`;
      // The editor buffer is `frontmatterRaw`, which this branch never set —
      // Edit would have opened an EMPTY editor and Save would have overwritten
      // SKILL.md with nothing. The full text is already in `res.skillMd`.
      frontmatterRaw = res.skillMd || '';
      // BUT: if this skill is ALSO installed in the active project (the panel
      // may pass source='catalog' on a name-format mismatch), prefer editing
      // the PROJECT copy — re-run the installed branch against it.
      const pid = opts.projectId || chat.activeProject?.id || '';
      if (pid) {
        try {
          // List the SKILLS ROOT and match the folder case-insensitively —
          // the catalog row name may differ in case/format from the install
          // folder name (both come from different sources).
          const root = await api(`/api/storage/list?scope=${encodeURIComponent('project:' + pid)}&path=${encodeURIComponent('.ajelix/skills')}`);
          const folders = (root?.folders || root?.Folders || [])
            .map(f => ({ name: f.name ?? f.Name, path: f.path ?? f.Path }));
          const match = folders.find(f => f.name.toLowerCase() === opts.name.toLowerCase());
          if (!match) throw new Error('not installed');
          const listing = await api(`/api/storage/list?scope=${encodeURIComponent('project:' + pid)}&path=${encodeURIComponent(match.path)}`);
          const mdFile = (listing?.files || listing?.Files || [])
            .map(f => ({ name: f.name ?? f.Name, path: f.path ?? f.Path }))
            .find(f => f.name.toUpperCase() === 'SKILL.MD');
          if (mdFile) return await openInstalled(opts, pid, mdFile);
        } catch { /* not installed — catalog view stands */ }
      }
    } else {
      const pid = opts.projectId || chat.activeProject?.id || '';
      await openInstalled(opts, pid, null);
    }
  } catch (e) {
    error.value = 'Could not load skill contents';
  } finally { loading.value = false; }
}

// Installed-skill content: files live in the project's storage scope.
async function openInstalled(opts, pid, mdFileOverride) {
  const base = `.ajelix/skills/${opts.name}`;
  listScope = `project:${pid}`;
  listBase = base;
  source.value = 'installed';
  const listing = await api(`/api/storage/list?scope=${encodeURIComponent('project:' + pid)}&path=${encodeURIComponent(base)}`);
  files.value = (listing?.files || []).map(f => ({
    name: f.name || f.Name,
    path: f.path || f.Path,
    size: f.size ?? f.Size ?? null,
  }));
  const mdFile = mdFileOverride
    || files.value.find(f => f.name.toUpperCase() === 'SKILL.MD');
  skillMdPath.value = '';
  if (mdFile) {
    skillMdPath.value = mdFile.path;
    const r = await fetch(`/api/storage/download?scope=${encodeURIComponent('project:' + pid)}&path=${encodeURIComponent(mdFile.path)}`, { credentials: 'include' });
    const raw = await r.text();
    frontmatterRaw = raw;
    const { fm, body } = parseFrontmatter(raw);
    frontmatter.value = fm;
    bodyRaw.value = body;
  }
}

function downloadUrl(f) {
  return `/api/storage/download?scope=${encodeURIComponent(listScope)}&path=${encodeURIComponent(listBase ? listBase + '/' + f.path : f.path)}`;
}

function startEdit() {
  editMarkdown.value = frontmatterRaw || '';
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
  if (!md) { editError.value = 'The skill file cannot be empty.'; return; }
  // Belt-and-braces: an empty buffer means the content never loaded, not that
  // the user cleared it. Refuse rather than overwrite SKILL.md with nothing.
  if (!frontmatterRaw) { editError.value = 'The current SKILL.md did not load — reopen the skill and try again.'; return; }
  editSaving.value = true;
  editError.value = '';
  try {
    const dfd = new FormData();
    dfd.append('path', listBase);
    dfd.append('file', new File([md], 'SKILL.md', { type: 'text/markdown' }));
    const r = await fetch(`/api/storage/upload?scope=${encodeURIComponent(listScope)}`, {
      method: 'POST', body: dfd, credentials: 'include',
    });
    if (!r.ok) throw new Error(`HTTP ${r.status}`);
    const { fm, body } = parseFrontmatter(md);
    frontmatter.value = fm;
    frontmatterRaw = md;
    bodyRaw.value = body;
    editing.value = false;
    window.dispatchEvent(new CustomEvent('aj:workspace-changed', { detail: { type: 'skill-edited', name: name.value } }));
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) editError.value = e?.message || 'Could not save the skill — please try again.';
  } finally { editSaving.value = false; }
}

defineExpose({ open });
</script>

<template>
  <WsDialog :open="visible" width="640px" @close="visible = false">
    <template #title>
      <span class="head-row">
        <span class="head-icon" v-html="iconSvgOf(name + '.md')" />
        <span class="head-name ws-truncate">{{ name }}</span>
        <WsChip v-if="isOfficial" title="Official" class="head-chip">Official</WsChip>
        <WsChip v-if="isFeatured" title="Featured" class="head-chip">Featured</WsChip>
      </span>
    </template>
    <div class="dlg-col">
      <div v-if="loading" class="state-note">Loading…</div>
      <div v-else-if="error" class="state-note">{{ error }}</div>
      <template v-else-if="editing">
        <div class="edit-col">
          <div class="edit-head">
            <span class="microlabel">SKILL.md</span>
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
        <!-- WHICH copy is on screen. Two copies exist and they are not the same
             file: the ORG catalog (.skills/{name}/) and this PROJECT's installed
             snapshot (.ajelix/skills/{name}/). Saying so is the difference
             between an honest editor and one that silently edits the wrong
             file. -->
        <p class="copy-note">
          <template v-if="source === 'installed'">This project's copy. The organization's catalog is a separate file — changes here do not update it.</template>
          <template v-else>Organization catalog. Installed projects keep their own snapshot until re-installed.</template>
        </p>

        <!-- Frontmatter: quiet meta rows -->
        <dl v-if="frontmatter.length" class="fm-list">
          <div v-for="f in frontmatter" :key="f.key" class="fm-row">
            <dt class="fm-key">{{ f.key }}</dt>
            <dd class="fm-val">{{ f.value }}</dd>
          </div>
        </dl>

        <!-- SKILL.md body, rendered (static markdown — settled text) -->
        <div v-if="bodyRaw" class="md-body">
          <div class="sm-host"><Markdown :content="bodyRaw" mode="static" :extensions="smExtensions" :components="smComponents" :harden-options="smHardenOptions" :ui-components="smUiComponents" /></div>
        </div>

        <!-- Installed: file list with filename + download -->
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

        <!-- Edit: opens the SKILL.md editor over THIS copy. Present but disabled
             when there is nothing editable (a skill with no SKILL.md on disk),
             with the reason in the tooltip rather than a vanished control. -->
        <div class="view-actions">
          <WsButton variant="primary" size="sm" :disabled="!canEdit" @click="startEdit"
                    :title="canEdit ? 'Edit SKILL.md' : 'No SKILL.md on disk to edit yet'">
            Edit SKILL.md
          </WsButton>
        </div>
      </template>
    </div>
  </WsDialog>
</template>

<style scoped>
.head-row { display: flex; align-items: center; gap: 8px; min-width: 0; }
.head-icon { width: 20px; height: 20px; flex: none; display: inline-flex; }
.head-icon :deep(svg) { width: 100%; height: 100%; }
.head-name { font-size: var(--ws-fs-15); font-weight: 600; color: var(--ws-ink); }
.head-chip { flex: none; font-family: var(--ws-font-ui); }

.dlg-col { display: flex; flex-direction: column; gap: 16px; }
.state-note { padding: 40px 0; text-align: center; font-size: var(--ws-fs-13); color: var(--ws-muted); }

.copy-note {
  margin: 0; font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 1.4;
}
.view-actions { display: flex; justify-content: flex-end; }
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
