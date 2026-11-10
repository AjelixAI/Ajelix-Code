<script setup>
import { ref, inject, computed, watch, watchEffect, onBeforeUnmount, nextTick, useTemplateRef, defineAsyncComponent } from 'vue';
import { formatBytes } from '../utils/format.js';
import { iconSvgOf, iconColorOf } from '../utils/fileIcon.js';
import { api, ApiUnauthorized, redirectLogin, openWorkspacePreview, setWorkspacePreviewBounds, hideWorkspacePreview } from '../utils/api.js';
import { timeAgo } from '../utils/format.js';
// Lazy: @git-diff-view statically pulls ~850KB of highlight.js (lowlight)
// into the Chat chunk for a view used only in the version-history drawer.
// Loads on first open (highlight stays OFF — plain text diff).
const DiffView = defineAsyncComponent(() => import('@git-diff-view/vue').then(m => m.DiffView));
import Timeline from 'primevue/timeline';
if (import.meta.env.DEV) import('@git-diff-view/vue/styles/diff-view.css');
import { useChatStore } from '../stores/chat.js';
import PreviewBody from './PreviewBody.vue';
import SaveAssetDialog from './SaveAssetDialog.vue';
import { WsIcon, WsIconButton, WsButton, WsPanelEmpty } from '../ui/index.js';
import UiSpinner from './UiSpinner.vue';
import { monacoLanguageOf } from '../utils/monacoLanguage.js';
// PDF viewer = pdf.js (~2MB + WASM worker): async chunk, fetched ONLY
// when a PDF opens. Non-PDF users never download it.
const PdfViewer = defineAsyncComponent({
  loader: () => import('./PdfViewer.vue'),
  delay: 100,
});
// Monaco in-preview editing (Vue-native): async chunk too — the editor
// mounts only when the user flips the Edit toggle. Fallback stays the
// plain-text code view (also what shows if the chunk fails to load).
const MonacoEditor = defineAsyncComponent({
  loader: () => import('./MonacoEditor.vue'),
  delay: 100,
});

// Artifact preview (B2C _FilePreview parity): slides in RIGHT of the chat,
// header with Preview/Code tabs + download/close, type-aware body.
// Native everything: css animations, <iframe sandbox>, <audio>/<video> —
// no viewer libs, no extra deps beyond the lazy editor.

const props = defineProps({
  // { path, name, size } workspace file; null = hidden
  file: { type: Object, default: null },
  // project id for the storage scope token
  projectId: { type: String, default: '' },
  /**
   * Storage scope token the file lives in. Defaults to this project, so every
   * existing caller is unchanged. A skill's SKILL.md lives in ORG or WORKSPACE
   * scope, which is why this exists — the same viewer edits both.
   */
  scope: { type: String, default: '' },
  /** A read-only source (e.g. an official skill) must not offer Save: the
      caller forks it into an editable scope first. */
  readOnly: { type: Boolean, default: false },
  /**
   * Optional: turn this read-only file into an editable copy. Called the first
   * time the user opens Edit; resolves to the new { path, scope }. Official
   * skills use it to shadow themselves into the caller's workspace, so the Edit
   * tab is available everywhere without ever writing platform-owned content.
   */
  forkForEdit: { type: Function, default: null },
  /**
   * Optional: replace the default byte-level Save. Called with the edited text
   * and must persist it; a playbook uses it to route through PUT
   * /api/playbooks/{name}, which also forks official content, validates
   * referenced files and rewrites the frontmatter name. Without this, saving a
   * PLAYBOOK.md as raw bytes would skip all of that.
   */
  saveOverride: { type: Function, default: null },
  // workspace panel collapsed state — docks the preview beside it or at the edge
});
const emit = defineEmits(['close']);

const isMobile = inject('isMobile', ref(false));

/** The ONE storage scope token: explicit prop wins, else this project. */
const scopeToken = computed(() => props.scope || ('project:' + props.projectId));

// B2C fullscreen preview mode (fixed inset-0). ESC exits body-first.
const fullscreen = ref(false);
// Keyboard focus hygiene: remember what had focus when the preview opened
// and restore it on close — closing via ✕ or Escape must not strand the
// user's focus on <body>.
let openerFocus = null;
watch(() => props.file, (f) => {
  if (f && !openerFocus) openerFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  if (!f) openerFocus = null;
  // Save-to-workspace state is per FILE: a virtual artifact's "Saved as …"
  // header + Edit-with-AI target belonged to the PREVIOUS artifact after
  // switching files inside the same open preview session.
  savedToWorkspace.value = false;
  savedFileName.value = '';
});
function restoreFocus() {
  try { openerFocus?.focus?.(); } catch { /* removed from DOM meanwhile */ }
  openerFocus = null;
}
function onEsc() {
  if (fullscreen.value) { fullscreen.value = false; return; }
  emit('close');
}

// Geometry for the two preview modes — animatable because both stay 'fixed':
// docked = right-docked, below the 56px header; fullscreen = full viewport.
// Docked mode respects the workspace panel: the preview's right edge sits at
// the panel's LEFT edge (272px), not on top of it. When the panel collapses
// (B2C width→0) the inset restores to 0 — same animated curve, no jump.
const DOCKED = { width: '480px', maxWidth: '40vw' };
const FULL = { width: '100vw', maxWidth: 'none' };
// Collabora editor host — imperative, single-lived iframe (B2B invariant):
// replaceChildren ONLY when the url actually changes; component unmount tears
function closePanel() { fullscreen.value = false; emit('close'); restoreFocus(); }
// Segmented-chip tablist roving: ArrowLeft/Right move selection (and
// activate — the chips ARE the state, no separate focus/activation step).
// NO "Code" tab. It showed the same bytes as Edit, and for texty types the
// Preview branch already renders the highlighted source (PreviewBody's
// `isTexty` <pre>) — so it was a third way to look at one thing. The preview is
// now Preview, plus Edit where the file is actually editable.
const tabButtons = computed(() => (isEditableFile.value ? ['Preview', 'Edit'] : ['Preview']));
const activeTabIdx = computed(() => (editOpen.value ? 1 : 0));
function onTablistKey(e) {
  if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
  if (tabButtons.value.length < 2) return;
  e.preventDefault();
  const next = e.key === 'ArrowRight'
    ? (activeTabIdx.value + 1) % tabButtons.value.length
    : (activeTabIdx.value - 1 + tabButtons.value.length) % tabButtons.value.length;
  const name = tabButtons.value[next];
  setView(name.toLowerCase());
  nextTick(() => {
    document.querySelector('.fp-tabs .fp-tab[tabindex="0"]')?.focus();
  });
}

// Header toggle visibility = the same condition PreviewBody uses for tabs
// (mirrored here so the control renders deterministically with the header —
// no dependency on child mount timing).
const hasHeaderTabs = computed(() =>
  ['html', 'markdown', 'svg', 'code', 'text', 'data', 'csv', 'latex', 'mermaid'].includes(type.value));

// Virtual = artifact-chip preview (no workspace path yet). The header gains
// Save-to-workspace + Edit-with-AI to complete the generate -> persist ->
// iterate loop; real files only get Download (they're already persisted).
const isVirtual = computed(() => !!props.file && !props.file.path && !!props.file.virtualContent);
const savedToWorkspace = ref(false);
const savedFileName = ref('');
const chat = useChatStore();
const saveDialog = useTemplateRef('saveDialog');

// Default base name from the artifact title or first heading. The extension is
// chosen in the dialog from the DECLARED language only — no content sniffing,
// which kept misdetecting (Rust read as Swift).
const DECLARED_EXT = {
  javascript: 'js', js: 'js', jsx: 'js', typescript: 'ts', ts: 'ts', tsx: 'ts',
  python: 'py', py: 'py', sql: 'sql', shell: 'sh', sh: 'sh', bash: 'sh',
  html: 'html', htm: 'html', css: 'css', json: 'json', yaml: 'yaml', yml: 'yaml',
  markdown: 'md', md: 'md', rust: 'rs', go: 'go', java: 'java', ruby: 'rb',
};
function suggestAssetName() {
  const code = props.file?.virtualContent || '';
  const lang = (props.file?.lang || '').toLowerCase();
  const ext = DECLARED_EXT[lang] || 'txt';
  const a = props.file;
  if (a?.title) {
    // The AI is now asked to name every artifact (title="name.ext"), so prefer
    // the extension it declared in the filename over the fence language.
    const m = a.title.match(/\.(\w+)$/);
    return { base: a.title.replace(/\.\w+$/, ''), ext: m ? m[1].toLowerCase() : ext };
  }
  const md = code.match(/^#\s+(.+)$/m);
  if (md) return { base: md[1].trim(), ext };
  const htmlTitle = code.match(/<title>([^<]+)<\/title>/i);
  if (htmlTitle) return { base: htmlTitle[1].trim(), ext };
  const h1 = code.match(/<h1[^>]*>([^<]+)<\/h1>/i);
  if (h1) return { base: h1[1].trim(), ext };
  return { base: 'snippet', ext };
}

function saveToWorkspace() {
  if (!props.file?.virtualContent) return;
  const { base, ext } = suggestAssetName();
  saveDialog.value?.open(props.file.artifactHash, base, ext);
}
function onAssetSaved(name) {
  savedFileName.value = name;
  savedToWorkspace.value = true;
}
// ── File history (real files only): browse run-commits touching this file,
// view any version, restore the workspace to any checkpoint. Data: the
// per-project git repo via /api/storage/project/{id}/git/*.
const historyOpen = ref(false);
// ── File history (real files only) ──
// Run-boundary commits touching this file, newest first. A version opens
// INLINE in a quiet diff-style panel; restore asks for a confirmation FIRST
// (it rewrites the WHOLE workspace, not just this file — never a surprise).
// The version endpoint returns plain text (Results.Content) — raw fetch,
// NOT the JSON api() helper (parsing text as JSON yields null → "null" in
// the viewer, the bug this rewrite fixes).
const historyRows = ref([]);            // [{ sha, when, outcome, change }]
const historyLoading = ref(false);
const viewingSha = ref('');             // expanded row's sha ('' = none)
const versionContent = ref('');
const diffBundle = ref(null);         // { oldFile, newFile, hunks } for @git-diff-view/vue
const diffError = ref('');             // 'no change to this file in that run' etc.
const versionLoading = ref(false);
const confirmingSha = ref('');          // restore-confirmation target
const restoringSha = ref('');

// Per-run status chip: the RunOutcome enum (Completed/Cancelled/…) is
// machine state — shown as one glyph, never as the row title.
const runOk = (outcome) => /^(completed|run)/i.test(outcome || '');
// Diff presentation: parse the unified patch into colored line rows.
const diffLines = computed(() => versionContent.value.split('\n').filter((l, i, a) => !(i === a.length - 1 && l === '')));
const diffStats = computed(() => {
  let plus = 0, minus = 0;
  for (const l of diffLines.value) {
    if (l.startsWith('+') && !l.startsWith('+++')) plus++;
    else if (l.startsWith('-') && !l.startsWith('---')) minus++;
  }
  return { plus, minus };
});
const diffLineClass = (l) => l.startsWith('@@') ? 'text-main-600 bg-main-50/60'
  : l.startsWith('+') && !l.startsWith('+++') ? 'diff-add'
  : l.startsWith('-') && !l.startsWith('---') ? 'diff-del'
  : l.startsWith('+++') || l.startsWith('---') ? 'text-gray-300'
  : '';
// Row title = the commit SUBJECT (what the run did — e.g. "Created
// landing page"); a "run <id> · " prefix is stripped. The change verb
// (Created/Edited/…) is the fallback when the subject adds nothing.
// Row title = the commit SUBJECT (what the run did); 'run <id> · ' prefix
// stripped, machine-only outcomes fall back to the change verb.
const subjectTitle = (row) => {
  // Server names the change (Created/Edited/… + isSnapshot) — the client
  // renders it verbatim. ONE source of truth, no client-side mapping.
  if (row.isSnapshot) return 'Snapshot';
  return row.change || 'Changed';
};

// GitHub-commits grouping: rows bucketed by calendar day; a day header
// between groups ("Commits on Oct 22, 2025"). computed keeps grouping
// reactive to hydration updates (counts/kinds fill in per row).
const groupedHistory = computed(() => {
  const groups = [];
  const dayFmt = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric', year: 'numeric' });
  let cur = null;
  for (const row of historyRows.value) {
    const key = new Date(row.when).toDateString();
    if (!cur || cur.key !== key) {
      cur = { key, label: 'Versions on ' + dayFmt.format(new Date(row.when)), rows: [] };
      groups.push(cur);
    }
    cur.rows.push(row);
  }
  return groups;
});

// Badge prefetch: fetch the version LIST when the file opens (no diffs —
// cheap) so the count bubble on the clock button is correct before the
// user ever clicks it. toggleHistory reuses the fresh list when present.
let countSeq = 0;
async function prefetchCount() {
  const seq = ++countSeq;
  const pid = props.projectId;
  const path = props.file?.path;
  if (!pid || !path) return;
  try {
    const rows = await api(`/api/storage/project/${pid}/git/history?path=${encodeURIComponent(path)}`);
    if (seq !== countSeq) return;              // superseded by a newer file/count
    historyRows.value = rows || [];
  } catch { /* badge stays hidden — non-fatal */ }
}
// The run just wrote files (debounced signal from the store): re-prefetch so
// the version badge reflects the run's commit that lands right after.
const onWsChanged = () => { void prefetchCount(); };
window.addEventListener('aj:workspace-changed', onWsChanged);
onBeforeUnmount(() => window.removeEventListener('aj:workspace-changed', onWsChanged));

async function toggleHistory() {
  historyOpen.value = !historyOpen.value;
  if (!historyOpen.value) { viewingSha.value = ''; confirmingSha.value = ''; versionContent.value = ''; diffBundle.value = null; diffError.value = ''; return; }
  // ALWAYS refetch: the prefetch ran when the file OPENED — a run that
  // commits after that (or the just-ended run that created the file) leaves
  // the cached list empty/stale. The old skip-on-nonempty made the panel say
  // "No versions yet" until a reload. Old rows stay visible until the fresh
  // list lands (no badge flash to zero).
  historyLoading.value = true;
  try {
    const pid = props.projectId;
    const path = props.file?.path;
    if (!pid || !path) return;
    const rows = await api(`/api/storage/project/${pid}/git/history?path=${encodeURIComponent(path)}`);
    // Per-commit file counts make the row informative ("3 files changed")
    // without a second request per row — one batched files-list per commit
    // would be N calls; the endpoint accepts a sha so we hydrate lazily on
    // expand instead (see viewVersion).
    historyRows.value = (rows || []).map(r => ({
      sha: r.sha,
      when: new Date(r.when),
      outcome: r.outcome || 'Run',
      subject: r.subject || '',
      author: r.author || '',
      topic: r.topic || '',
      // Server-provided kind when present; else hydrated below from the
      // diff itself (older APIs without the enrichment still get correct
      // labels + counts — one small text fetch per row, in parallel).
      change: r.change || null,        // server-named (Created/Edited/…)
      isSnapshot: !!r.isSnapshot,
      added: r.added ?? null,
      deleted: r.deleted ?? null,
    }));
    hydrateRows(pid, path);
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) error.value = 'Could not load file history';
  } finally { historyLoading.value = false; }
}

// Client-side hydration: for rows the API couldn't classify (no 'change'
// field), fetch the diff once and derive label + counts locally. Parallel,
// idempotent, fire-and-forget — rows render immediately with 'Changed' and
// fill in as each diff lands.
async function hydrateRows(pid, path) {
  await Promise.all(historyRows.value.filter(r => r.change == null || r.added == null).map(async (row) => {
    try {
      const res = await fetch(`/api/storage/project/${pid}/git/file-diff?sha=${encodeURIComponent(row.sha)}&path=${encodeURIComponent(path)}`, { credentials: 'same-origin' });
      if (!res.ok) return;
      const patch = await res.text();
      let added = 0, deleted = 0;
      for (const line of patch.split('\n')) {
        if (line.startsWith('+++') || line.startsWith('---') || line.startsWith('@@')) continue;
        if (line.startsWith('+')) added++;
        else if (line.startsWith('-')) deleted++;
      }
      const live = historyRows.value.find(r => r.sha === row.sha);
      if (!live) return;
      if (live.change == null) {
        // classification from the patch itself: every line added and the
        // diff carries no deletion range -> file was CREATED; deletions
        // only -> Deleted; otherwise Edited.
        if (added > 0 && deleted === 0 && patch.includes('@@ -0,0')) live.change = 'Created';
        else if (deleted > 0 && added === 0) live.change = 'Edited';
        else live.change = 'Edited';
      }
      if (added || deleted || live.added == null) { live.added = added; live.deleted = deleted; }
    } catch { /* hydration is best-effort */ }
  }));
}

async function viewVersion(row) {
  if (viewingSha.value === row.sha) { viewingSha.value = ''; versionContent.value = ''; confirmingSha.value = ''; return; }
  viewingSha.value = row.sha;
  confirmingSha.value = '';
  versionContent.value = '';
  diffBundle.value = null;
  diffError.value = '';
  versionLoading.value = true;
  try {
    const pid = props.projectId;
    const path = props.file?.path;
    // The diff endpoint returns a text/plain patch — raw fetch (the JSON
    // api() helper on a text payload parses null → "null", the old bug).
    const res = await fetch(`/api/storage/project/${pid}/git/file-diff?sha=${encodeURIComponent(row.sha)}&path=${encodeURIComponent(path)}`, { credentials: 'same-origin' });
    if (res.status === 401) { redirectLogin(); return; }
    if (!res.ok) throw new Error(res.status === 404 ? 'No change to this file in that run.' : `HTTP ${res.status}`);
    const patch = await res.text();
    versionContent.value = patch;
    // git-diff-view parses the FULL git patch (diff --git / index / --- / +++
    // headers + hunks) — pass it as a single element; manual @@ splitting
    // produced zero lines (verified against the lib's parser).
    if (!patch.includes('@@')) { diffError.value = 'No text changes'; versionLoading.value = false; return; }
    // The component builds its own line model from data.hunks when given
    // the FULL git patch (verified: initRaw/buildSplit run internally).
    diffBundle.value = {
      oldFile: { fileName: props.file?.name, content: null },
      newFile: { fileName: props.file?.name, content: null },
      hunks: [patch],
    };
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) error.value = 'Could not load that change';
    viewingSha.value = '';
  } finally { versionLoading.value = false; }
}

// Per-file restore: primary action. Checkout of ONE path from the commit —
// the rest of the workspace is untouched.
async function restoreFileTo(row) {
  if (restoringSha.value) return;
  restoringSha.value = row.sha;
  try {
    const pid = props.projectId;
    const path = props.file?.path;
    await api(`/api/storage/project/${pid}/git/restore-file`, { method: 'POST', body: { sha: row.sha, path } });
    viewingSha.value = ''; confirmingSha.value = '';
    historyOpen.value = false;
    await load();
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) error.value = 'Could not restore that version';
  } finally { restoringSha.value = ''; }
}

function askRestore(row) {
  confirmingSha.value = confirmingSha.value === row.sha ? '' : row.sha;
}

function editWithAi() {
  if (!savedFileName.value) return;
  closePanel();
  chat?.newChatForPath(savedFileName.value, savedFileName.value,
    `I want to iterate on this file you generated. Read it first, then ask what I'd like to change.`);
}


const loading = ref(false);
const error = ref(null);
// 404 specifically: the reference is wrong, not the service. Distinguishing
// them matters — one is fixed by the agent, the other by retrying.
const notFound = ref(false);
const content = ref('');
const blobUrl = ref(null);

const name = computed(() => props.file?.name || '');
const ext = computed(() => {
  const n = name.value;
  const i = n.lastIndexOf('.');
  return i > 0 ? n.slice(i + 1).toLowerCase() : '';
});

// type map — B2C getFilePreviewType condensed to the branches we render
const IMG = ['jpg', 'jpeg', 'png', 'gif', 'webp', 'bmp', 'ico', 'tiff', 'tif', 'avif'];
const VID = ['mp4', 'webm', 'mov', 'avi', 'mkv', 'm4v'];
const AUD = ['mp3', 'wav', 'ogg', 'm4a', 'flac', 'aac', 'opus'];
const CODE = ['js', 'jsx', 'ts', 'tsx', 'mjs', 'cjs', 'py', 'pyw', 'java', 'c', 'h', 'cpp', 'hpp', 'cs', 'go', 'rs', 'rb', 'php', 'swift', 'kt', 'sh', 'bash', 'zsh', 'ps1', 'bat', 'sql', 'css', 'scss', 'less', 'vue', 'svelte', 'dart', 'lua', 'r', 'pl', 'tf', 'hcl', 'groovy', 'gradle', 'makefile', 'dockerfile'];

const type = computed(() => {
  // Virtual artifacts carry an explicit type hint (from the artifact's language):
  // chat titles have no extension, so the extension fallback would misread them.
  if (isVirtual.value && props.file?.type) return props.file.type;
  const e = ext.value;
  if (e === 'svg') return 'svg';
  if (IMG.includes(e)) return 'image';
  if (e === 'pdf') return 'pdf';
  if (VID.includes(e)) return 'video';
  if (AUD.includes(e)) return 'audio';
  if (e === 'html' || e === 'htm') return 'html';
  if (e === 'md' || e === 'markdown') return 'markdown';
  if (e === 'json' || e === 'xml') return 'data';
  if (e === 'csv' || e === 'tsv') return 'csv';
  // Mermaid source files render as diagrams, not text. Without this branch the
  // extension fell through to 'other', which has no preview tab at all — the
  // dock showed "Preview not available" for every .mermaid/.mmd file, so the
  // PreviewBody mermaid pass never ran.
  if (e === 'mermaid' || e === 'mmd') return 'mermaid';
  if (CODE.includes(e) || ['dockerfile', 'makefile', 'gitignore'].includes(e) || !e) return 'code';
  if (e === 'txt' || e === 'log') return 'text';
  return 'other';
});

// Office family → Collabora editor (B2B portal pattern). The editor iframe
// mounts in either preview state and is created ONCE per editor url (the B2B
// CollabIframe invariant: tearing down cool.js mid-handshake thrashes its
// reconnect loop).
const OFFICE = ['xlsx', 'xls', 'xlsm', 'docx', 'doc', 'pptx', 'ppt', 'odt', 'ods', 'odp'];
const officeFamily = computed(() => {
  const e = ext.value;
  if (['xlsx', 'xls', 'xlsm', 'ods'].includes(e)) return 'sheet';
  if (['pptx', 'ppt', 'odp'].includes(e)) return 'deck';
  return 'doc';
});
const isOffice = computed(() => OFFICE.includes(ext.value));

// ── In-preview editing (Monaco, item #16) ──
// The B2C pattern (Monaco tab inside the preview) done the Vue-native way:
// a third header tab "Edit" mounts a lazy MonacoEditor over the SAME
// fetched text. Texty real files only (virtual artifacts keep their
// Save-to-workspace / Edit-with-AI loop; office/media never editable here).
// Save = multipart POST /api/storage/upload (the same contract useAttachments
// and useFileOps use — UploadAsync overwrites atomically), then re-load().
const EDITABLE_TYPES = new Set(['code', 'text', 'json', 'xml', 'data', 'csv', 'markdown', 'html', 'svg', 'latex', 'mermaid', 'yaml']);
const canEditInPlace = computed(() =>
  !props.readOnly && !!props.file?.path && !isOffice.value && EDITABLE_TYPES.has(type.value));
// Editable directly, OR editable through a fork (official skill -> workspace
// copy). This is what the Edit tab keys on, so the tab is offered wherever the
// user can actually reach an editor.
const isEditableFile = computed(() =>
  canEditInPlace.value || (!!props.forkForEdit && !isOffice.value && EDITABLE_TYPES.has(type.value)));
const editOpen = ref(false);
const forkswitching = ref(false);   // a fork is in flight (double-click guard)
/**
 * Where Save must write when this file was reached through a fork. Null means
 * "write the file we were given". Set by setView('edit') on a read-only file so
 * an edit lands in the user's COPY, never in the platform-owned original.
 */
const forkedTarget = ref(null);
const editValue = ref('');
const editDirty = ref(false);
const editSaving = ref(false);
const monacoLang = computed(() => monacoLanguageOf(ext.value, type.value));
watch(() => props.file, () => {
  // File switch closes edit mode; content resets in load().
  editOpen.value = false;
  editDirty.value = false;
  editSaving.value = false;
  forkedTarget.value = null;
});
watch([content, editOpen], ([c, open]) => {
  // Entering edit (or content re-fetched after a save) reseeds the buffer
  // when the buffer is untouched — an in-progress draft survives a background
  // re-fetch only while the user hasn't typed.
  if (open && !editDirty.value) editValue.value = c;
});
// ONE view owner: `editOpen` alone decides preview-vs-edit (the old
// viewTab/editOpen split-brain left Edit stuck). Leaving Edit: silent when the
// buffer is untouched,
// window.confirm guards a real discard (the file's confirmSvc host lives in
// the sidebar tree — a synchronous confirm here avoids the async hop for a
// browser-native discard guard, matching the old Cancel-bar semantics where
// a clean exit needed no prompt at all).
function exitEditIfClean() {
  if (!editDirty.value) {
    exitEdit();
    return true;
  }
  if (window.confirm('Discard unsaved changes?')) {
    exitEdit();
    return true;
  }
  return false;
}
function exitEdit() {
  editOpen.value = false;
  editDirty.value = false;
  editValue.value = '';
}
const nativePreviewHost = useTemplateRef('nativePreviewHost');
const nativePreviewOpening = ref(false);
const nativePreviewActive = ref(false);
const nativePreviewError = ref('');
let nativePreviewObserver = null;
let nativePreviewRequest = 0;
function nativePreviewRect() {
  const bounds = nativePreviewHost.value?.getBoundingClientRect();
  if (!bounds || bounds.width < 1 || bounds.height < 1) return null;
  return { x: bounds.x, y: bounds.y, width: bounds.width, height: bounds.height };
}
async function hideNativePreview() {
  nativePreviewRequest += 1;
  nativePreviewActive.value = false;
  nativePreviewOpening.value = false;
  if (!props.projectId) return;
  try { await hideWorkspacePreview(props.projectId); } catch { /* already closed */ }
}
async function syncNativePreviewBounds() {
  if (!nativePreviewActive.value) return;
  const rect = nativePreviewRect();
  if (!rect) return;
  try { await setWorkspacePreviewBounds(props.projectId, rect); } catch { /* hidden during resize */ }
}
async function openNativePreview() {
  const rect = nativePreviewRect();
  if (!props.file?.path || type.value !== 'html' || !rect || nativePreviewOpening.value) return;
  const request = ++nativePreviewRequest;
  nativePreviewOpening.value = true;
  nativePreviewError.value = '';
  try {
    await openWorkspacePreview(props.projectId, props.file.path, rect);
    if (request !== nativePreviewRequest) {
      await hideWorkspacePreview(props.projectId);
      return;
    }
    nativePreviewActive.value = true;
  } catch (e) {
    if (request === nativePreviewRequest) {
      nativePreviewActive.value = false;
      nativePreviewError.value = e?.message || 'Could not open the native app preview.';
    }
  } finally {
    if (request === nativePreviewRequest) nativePreviewOpening.value = false;
  }
}
watch(nativePreviewHost, (host) => {
  nativePreviewObserver?.disconnect();
  nativePreviewObserver = null;
  if (!host || typeof ResizeObserver === 'undefined') return;
  nativePreviewObserver = new ResizeObserver(() => { void syncNativePreviewBounds(); });
  nativePreviewObserver.observe(host);
  void syncNativePreviewBounds();
}, { flush: 'post' });
function setView(name) {
  if (name === 'edit') {
    void hideNativePreview();
    // Read-only sources (an official skill) still enter the editor: the SAVE is
    // what forks, not the click. Forking on open meant merely looking at a
    // skill created a copy — and the copy appeared before the user had decided
    // anything. The buffer is writable; saveEdit decides where it lands.
    if (!editOpen.value && !editDirty.value) editValue.value = content.value;
    editOpen.value = true;
    return;
  }
  if (editOpen.value && !exitEditIfClean()) return;   // user kept the draft
  if (name === 'preview' && type.value === 'html' && props.file?.path) void nextTick(() => openNativePreview());
  else void hideNativePreview();
}
function toggleEdit() {
  editOpen.value ? setView('preview') : setView('edit');
}
function onEditInput(v) {
  editValue.value = v;
  editDirty.value = v !== content.value;
}
async function saveEdit() {
  // A caller-supplied save owns persistence for its own file type.
  if (props.saveOverride) {
    editSaving.value = true;
    try {
      await props.saveOverride(editValue.value);
      editDirty.value = false;
      editOpen.value = false;
    } catch (e) {
      if (!(e instanceof ApiUnauthorized)) error.value = e?.message || 'Could not save the file';
    } finally { editSaving.value = false; }
    return;
  }
  // A READ-ONLY source cannot be written in place. Saving forks it into the
  // caller's scope under a NEW name and adopts that copy, so the platform-owned
  // original is never touched and the user ends up editing their own skill.
  // `forkedTarget` set means we ALREADY own a writable copy — a second save
  // writes bytes to it instead of forking again (which would spawn
  // "pdf (edited) 2" on every save).
  if (!canEditInPlace.value && !forkedTarget.value && props.forkForEdit) {
    if (forkswitching.value) return;
    forkswitching.value = true;
    editSaving.value = true;
    try {
      const next = await props.forkForEdit(editValue.value);
      if (!next) { error.value = 'Could not save this copy.'; return; }
      forkedTarget.value = { path: next.path, scope: next.scope };
      if (next.content != null) content.value = next.content;
      editDirty.value = false;
      editOpen.value = false;
    } catch (e) {
      if (!(e instanceof ApiUnauthorized)) error.value = e?.message || 'Could not save this copy';
    } finally {
      forkswitching.value = false;
      editSaving.value = false;
    }
    return;
  }
  // A forked file saves to the COPY's path/scope; everything else to its own.
  const targetPath = forkedTarget.value?.path ?? props.file?.path;
  const targetScope = forkedTarget.value?.scope ?? scopeToken.value;
  if (!targetPath || editSaving.value) return;
  editSaving.value = true;
  try {
    const dfd = new FormData();
    dfd.append('path', targetPath.includes('/')
      ? targetPath.slice(0, targetPath.lastIndexOf('/'))
      : '');
    dfd.append('file', new File([editValue.value], name.value || 'file', { type: 'text/plain' }));
    // Same api() contract as every other call in this component: 401
    // redirects to login and throws ApiUnauthorized (the catch below skips
    // its toast), non-OK carries server detail in ApiError.
    await api(`/api/storage/upload?scope=${encodeURIComponent(targetScope)}`,
      { method: 'POST', body: dfd });
    editDirty.value = false;
    window.dispatchEvent(new CustomEvent('aj:workspace-changed', { detail: { type: 'upload', name: name.value } }));
    // Re-fetch the saved content through the standard loader (keeps the
    // stale-chain abort guard in one place).
    await load();
    editOpen.value = false;
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) error.value = 'Could not save the file';
  } finally { editSaving.value = false; }
}

const editorUrl = ref(null);
const editorLoading = ref(false);

// Collabora editor host — imperative, single-lived iframe (B2B invariant).
// replaceChildren ONLY when the url actually changes; the component unmount
// tears it down (preview close), tab switches DO NOT.
const editorHost = useTemplateRef('editorHost');
let mountedEditorUrl = null;
let mountedHostEl = null;   // the iframe lives in a SPECIFIC host element — a
                           // re-rendered host (fullscreen toggle) starts empty
                           // even at the same URL, so identity must be tracked
                           // alongside the URL or the re-open renders blank.
watchEffect(() => {
  // Re-runs when the host mounts OR when the url changes. The host exists in
  // both docked and fullscreen previews, so the editor opens immediately.
  const host = editorHost.value;
  const url = editorUrl.value;
  if (!host) return;
  if (host !== mountedHostEl) {
    // Fresh host element (or first mount): it starts empty regardless of URL.
    mountedHostEl = host;
    mountedEditorUrl = null;
  }
  if (!url) { host.replaceChildren(); mountedEditorUrl = null; return; }
  if (mountedEditorUrl === url) return;
  host.replaceChildren();
  const frame = document.createElement('iframe');
  frame.src = url;
  frame.title = name.value || 'Document';
  frame.allow = 'fullscreen';
  frame.style.cssText = 'width:100%;height:100%;border:none;display:block';
  // Diagnostics: report load/abort of the editor document from the outside.
  host.appendChild(frame);
  mountedEditorUrl = url;
});
onBeforeUnmount(() => {
  if (editorHost.value) editorHost.value.replaceChildren();
  mountedEditorUrl = null;
});

// Binary types get no text diff — the expanded card explains + offers restore.
const isBinaryPreview = computed(() => ['image', 'svg', 'pdf', 'video', 'audio'].includes(type.value) || isOffice.value);
const previewable = computed(() => ['image', 'svg', 'pdf', 'video', 'audio', 'html', 'markdown', 'data', 'csv', 'code', 'text'].includes(type.value) || isOffice.value);
// B2C only shows Preview|Code for html/markdown (apps do more) — keep parity

const meta = computed(() => {
  const b = props.file?.size;
  // Virtual artifacts have no extension — badge from the RESOLVED type
  // (a chat-titled html artifact says HTML, never the meaningless FILE).
  const label = ext.value.toUpperCase() || type.value.toUpperCase() || 'FILE';
  return b == null ? label : `${formatBytes(b)} · ${label}`;
});


// ── loading lifecycle ──
async function revoke() {
  if (blobUrl.value) { URL.revokeObjectURL(blobUrl.value); blobUrl.value = null; }
}

function downloadUrl() {
  const q = new URLSearchParams({ path: props.file.path, scope: scopeToken.value });
  return '/api/storage/download?' + q.toString();
}

// Workspace HTML runs in an isolated native window. Virtual chat snippets
// retain PreviewBody's sandboxed in-memory preview.

// ── request-version guard: fast file clicking ──
// load() is async and callable from BOTH the file watcher and restoreFileTo (the
// restore rewrote the working tree, so the preview must re-fetch). Without
// cancellation, overlapping chains race: 5MB html = slow fetch + late
// multi-MB text() decode on the main thread, stale chains overwrite fresher
// content, and a stale finally clears the loading state while the real file
// is still loading. The single in-flight abort handle makes a new load()
// cancel the previous chain — every superseded fetch rejects as AbortError
// (a no-op) and the network reads are actually cancelled.
let loadAbort = null;
async function load(openPreview = false) {
  const controller = loadAbort = new AbortController();
  const stale = () => loadAbort !== controller;

  await revoke();
  content.value = ''; error.value = null;
  historyOpen.value = false; viewingSha.value = ''; confirmingSha.value = ''; versionContent.value = ''; historyRows.value = [];
  void prefetchCount();
  loading.value = true;
  try {
    const f = props.file;
    if (!f?.path) {
      content.value = f?.virtualContent || '';
      return;
    }
    if (isOffice.value) { await openOffice(f); return; }

    notFound.value = false;
    if (['image', 'video', 'audio', 'pdf'].includes(type.value)) {
      const r = await fetch(downloadUrl(), { credentials: 'include', signal: controller.signal });
      if (stale()) return;
      if (!r.ok) { notFound.value = r.status === 404; throw 0; }
      const blob = await r.blob();
      if (stale()) return;
      const url = URL.createObjectURL(blob);
      if (stale()) { URL.revokeObjectURL(url); return; }
      blobUrl.value = url;
    } else if (previewable.value) {
      const r = await fetch(downloadUrl(), { credentials: 'include', signal: controller.signal });
      if (stale()) return;
      if (!r.ok) { notFound.value = r.status === 404; throw 0; }
      const text = await r.text();
      if (stale()) return;
      content.value = text;
    }
  } catch (e) {
    if (e?.name === 'AbortError') return;   // superseded — NOT an error
    // Name the two causes, because they need different fixes and the generic
    // message hid both. A 404 here almost always means the model QUOTED a path
    // that does not exist (it retyped a filename instead of copying the one it
    // observed) — the file is fine, the reference is wrong. Reported live
    // 2026-10-26: prose linked ...-1x1.png while the saved file was
    // ...-1x1-png.png, so every click said "Failed to load file content".
    if (!stale()) {
      error.value = notFound.value
        ? `This file is not in the workspace: ${props.file?.path}. `
          + 'The agent may have quoted the name from memory instead of copying it. '
          + 'Ask it to run `ls` and link the exact path.'
        : 'Failed to load file content — the workspace could not be read. Try again.';
    }
  } finally {
    if (!stale()) {
      loading.value = false;
      if (openPreview && type.value === 'html' && !error.value) {
        void nextTick(() => openNativePreview());
      }
    }
  }
}

watch(() => props.file, () => {
  void hideNativePreview();
  nativePreviewError.value = '';
  load(true);
}, { immediate: true });

onBeforeUnmount(() => {
  loadAbort?.abort();
  nativePreviewObserver?.disconnect();
  void hideNativePreview();
  revoke();
});


async function openOffice(f) {
  editorUrl.value = null;
  editorLoading.value = true;
  try {
    const data = await api('/api/wopi/open', { method: 'POST', body: {
      path: f.path, scope: scopeToken.value, mode: 'edit',
    } });
    editorUrl.value = data.url ?? data.Url;
    if (!editorUrl.value) error.value = 'The document editor did not return a URL.';
  } catch {
    error.value = 'Could not open the document editor.';
  } finally {
    editorLoading.value = false;
  }
}

function download() {
  if (!props.file?.path) return;
  window.open('/api/storage/download?' + new URLSearchParams({ path: props.file.path, scope: scopeToken.value }).toString(), '_blank');
}

</script>

<template>
  <!-- B2C _FilePreview aside: docked right of chat, header + body. Native
       slide-in-right animation (B2C class ported verbatim). -->
  <!-- BOTH states = fixed positioning with animated insets/width: fullscreen
       expands the same box (top edge rises to 0, width to 100%) instead of
       teleporting. border-l drops visually in fullscreen via radius/clip. -->
  <!-- Flow wrapper owns layout width (animated) → the chat reflows; the
       aside pins absolute inside = its content never re-wraps mid-animation.
       Fullscreen expands the wrapper to the viewport + aside fills it. -->
  <div :class="['preview-dock-slot', fullscreen ? 'preview-full' : '']" :style="fullscreen ? FULL : DOCKED"
       tabindex="-1" @keydown.esc="onEsc">
    <!-- fullscreen dim: INSIDE the root (single-root component keeps the
         wrapping <Transition> animatable); sits under the sheet via z-order -->
    <div v-if="fullscreen" class="preview-full-backdrop" @click="fullscreen = false"></div>
  <aside class="preview-aside flex flex-col h-full overflow-hidden"
         :class="['h-full', fullscreen ? '' : 'ws-hairline-left']">
         <!-- NOTE: no own mount animation here — the dock Transition in
              Chat.vue owns the entrance; a second animation on the child
              (opacity/translate fight) read as a flash. -->

    <!-- Header: row 1 = identity + window actions; row 2 = view tabs
         (only when the type has tabs; hidden entirely in history mode —
         window actions stay reachable). Two rows keep the filename from
         being squeezed by the segmented control. -->
    <div class="fp-head">
      <div class="fp-head-row">
        <div class="fp-glyph">
          <svg viewBox="0 0 24 24" fill="none" class="fp-glyph-icon" :class="iconColorOf(name)" v-html="iconSvgOf(name)"></svg>
        </div>
        <div class="fp-ident">
          <div class="fp-name">{{ name }}</div>
          <div class="fp-meta">{{ meta }}</div>
        </div>
        <WsIconButton v-if="props.file?.path" @click="toggleHistory"
                      :label="historyOpen ? 'Close history' : (historyRows.length ? `File history (${historyRows.length} versions)` : 'File history')"
                      icon="history">
          <template #icon>
            <span class="fp-hist-wrap">
              <WsIcon name="history" :size="14" />
              <span v-if="historyRows.length" data-testid="version-count" class="fp-hist-badge">{{ historyRows.length }}</span>
            </span>
          </template>
        </WsIconButton>
        <WsIconButton v-if="!isMobile && !historyOpen" @click="fullscreen = !fullscreen"
                      :label="fullscreen ? 'Exit full screen' : 'Full screen'" icon="expand" />
        <WsIconButton v-if="props.file?.path" @click="download" label="Download" icon="download" />
        <template v-if="isVirtual">
          <WsButton v-if="!savedToWorkspace" variant="secondary" size="sm" @click="saveToWorkspace">
            Save to workspace
          </WsButton>
          <span v-else class="save-done">Saved as {{ savedFileName }}</span>
          <WsIconButton v-if="savedToWorkspace" @click="editWithAi" label="Edit with AI" icon="bolt" />
        </template>
        <WsIconButton @click="closePanel" label="Close" icon="times" />
      </div>
      <!-- View switcher: segmented chips (the mockup's selectable-group
           language — .opt borders, surface-50 well, active = white chip
           + hairline + ink). ARIA radiogroup: one stop, arrow keys move. -->
      <div v-if="hasHeaderTabs && !historyOpen" class="fp-tabs" role="tablist" aria-label="Preview view"
           @keydown="onTablistKey">
        <button role="tab" @click="setView('preview')" title="Preview"
                :aria-selected="!editOpen ? 'true' : 'false'"
                :tabindex="activeTabIdx === 0 ? 0 : -1"
                class="fp-tab" :class="{ on: !editOpen }">Preview</button>
        <!-- Edit exists only where the file can actually be edited (directly or
             through a fork). No Code tab: the preview already shows source. -->
        <button v-if="isEditableFile" role="tab" @click="setView('edit')" title="Edit"
                :aria-selected="editOpen ? 'true' : 'false'"
                :tabindex="activeTabIdx === 1 ? 0 : -1"
                class="fp-tab" :class="{ on: editOpen }">Edit</button>
      </div>
    </div>

      <!-- File history (real files only): a polished version timeline.
           Rows = what happened to THIS file (Created/Edited/Deleted), run
           status as a glyph only when abnormal. Expanding shows the real
           diff with colored +/- lines. Restore is per-file, two-step. -->
      <div v-if="historyOpen" class="fp-history ws-scroll-thin">
        <div v-if="historyLoading" class="fp-hist-ghosts" aria-hidden="true">
          <div v-for="n in 4" :key="n" class="fp-hist-ghost-row">
            <span class="fp-hist-ghost-dot" :style="{ animationDelay: (n * 0.15) + 's' }"></span>
            <span class="fp-hist-ghost-bar" :style="{ width: (30 + (n * 13) % 28) + '%', animationDelay: (n * 0.15) + 's' }"></span>
            <span class="fp-hist-ghost-tail" :style="{ animationDelay: (n * 0.15) + 's' }"></span>
          </div>
        </div>

        <WsPanelEmpty v-else-if="!historyRows.length" icon="history"
                      label="No versions yet"
                      hint="Each run that touches this file creates a restore point here." />

        <div v-else class="fp-hist-list">
          <div v-for="group in groupedHistory" :key="group.key" class="fp-hist-group">
            <!-- GitHub-style: date header, then card group -->
            <div class="fp-hist-date">
              <WsIcon name="plus" :size="14" />
              <span>{{ group.label }}</span>
            </div>
            <div class="fp-hist-card">
              <template v-for="(row, ri) in group.rows" :key="row.sha">
                <div :class="ri > 0 ? 'fp-hist-sep' : ''">
                  <button class="fp-hist-row"
                          @click="viewVersion(row)"
                          :aria-expanded="viewingSha === row.sha ? 'true' : 'false'">
                    <span class="fp-hist-author" :class="{ on: viewingSha === row.sha }">{{ row.author || 'Ajelix Platform' }}</span>
                    <span class="fp-hist-subject">{{ subjectTitle(row) }}</span>
                    <span class="fp-hist-sha">{{ row.sha.slice(0, 7) }}</span>
                    <span v-if="row.added != null && (row.added || row.deleted)" class="fp-hist-deltas">
                      <span v-if="row.added" class="fp-hist-add">+{{ row.added }}</span>
                      <span v-if="row.deleted" class="fp-hist-del">−{{ row.deleted }}</span>
                    </span>
                    <span v-if="!runOk(row.outcome)" class="fp-hist-run"
                          :class="{ bad: row.outcome === 'Error' }"
                          :title="'Run ' + row.outcome.toLowerCase()">
                      <WsIcon v-if="row.outcome === 'Error'" name="times" :size="13" />
                      <svg v-else viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" class="fp-hist-run-ico"><path d="M10 9V5a2 2 0 1 1 4 0v1M10 9h4v3M10 9L4 19m6-10l6 10"/></svg>
                    </span>
                    <span class="fp-hist-when">{{ timeAgo(row.when) }}</span>
                    <svg class="ws-chev fp-hist-chev" :data-open="String(viewingSha === row.sha)" viewBox="0 0 16 16" width="14" height="14"
                         fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3.5l4.5 4.5L6 12.5" /></svg>
                  </button>

                  <!-- expanded: diff card (inline, pushes the group taller) -->
                  <div v-if="viewingSha === row.sha" class="fp-diff-wrap">
                    <div class="fp-diff-card">
                      <div v-if="versionLoading" class="fp-diff-loading">
                        <UiSpinner :size="14" />
                        Loading change…
                      </div>
                      <template v-else>
                        <div v-if="diffBundle" class="diff-tailwindcss-wrapper fp-diff-view">
                          <DiffView :data="diffBundle" :diff-view-mode="4" :diff-view-highlight="false" :diff-view-wrap="false" />
                        </div>
                        <div v-else-if="diffError" class="fp-diff-note">
                          <template v-if="isBinaryPreview">{{ props.file?.name }} is a binary file — text diffs don't apply. Use Restore to bring this version back.</template>
                          <template v-else>{{ diffError }}</template>
                        </div>
                        <div class="fp-diff-actions">
                          <template v-if="confirmingSha !== row.sha">
                            <WsButton variant="secondary" size="sm" @click="askRestore(row)">
                              <WsIcon name="replay" :size="13" />
                              Restore this version
                            </WsButton>
                          </template>
                          <template v-else>
                            <span class="fp-diff-confirm">Restore {{ props.file?.name }}?</span>
                            <WsButton variant="primary" size="sm" :disabled="restoringSha === row.sha" @click="restoreFileTo(row)">
                              <UiSpinner v-if="restoringSha === row.sha" :size="12" />
                              {{ restoringSha === row.sha ? 'Restoring…' : 'Restore' }}
                            </WsButton>
                            <WsButton variant="ghost" size="sm" @click="confirmingSha = ''">Cancel</WsButton>
                          </template>
                        </div>
                      </template>
                    </div>
                  </div>
                </div>
              </template>
            </div>
          </div>
        </div>
      </div>

    <!-- Body: single instance; content crossfades when another file loads -->
    <Transition v-show="!historyOpen" name="preview-body">
      <div class="flex-1 overflow-hidden flex flex-col" :key="props.file && props.file.path">
      <!-- Loading (B2C: centered spinner) -->
      <div v-if="loading" class="fp-center">
        <UiSpinner :size="28" />
      </div>

      <WsPanelEmpty v-else-if="error" icon="file"
        :label="notFound ? 'File not found' : 'Couldn’t load file'"
        :hint="notFound ? 'This file isn’t in the workspace.' : 'The workspace couldn’t be read. Try again.'" />
      <!-- EDIT view (item #16): lazy Monaco over the fetched text.
           MonacoEditor hides itself if its chunk fails to load — the
           textarea fallback keeps the save path usable offline. -->
      <template v-else-if="editOpen && isEditableFile">
          <div class="fp-edit-host">
            <MonacoEditor :value="editValue" :language="monacoLang"
                          @update:value="onEditInput" class="absolute inset-0" />
          </div>
          <!-- Save bar: dirty state + Save/Cancel. Sticky bottom, quiet. -->
          <div class="fp-savebar">
            <span v-if="editDirty" class="fp-savebar-state">Unsaved changes</span>
            <span v-else-if="editSaving" class="fp-savebar-quiet">Saving…</span>
            <span v-else class="fp-savebar-spacer"></span>
            <WsButton variant="ghost" size="md" :disabled="editSaving" @click="toggleEdit">Cancel</WsButton>
            <WsButton variant="primary" size="md" :disabled="!editDirty || editSaving" @click="saveEdit">
              {{ editSaving ? 'Saving…' : 'Save' }}
            </WsButton>
          </div>
        </template>
        <div v-else-if="type === 'html' && !isVirtual && !editOpen" ref="nativePreviewHost" class="fp-native-preview">
          <div class="fp-native-preview-icon"><WsIcon name="external-link" :size="24" /></div>
          <h2>Native app preview</h2>
          <p>Runs inside this pane with normal JavaScript, CSS, module, and asset loading.</p>
          <WsButton variant="primary" size="md" :disabled="nativePreviewOpening" @click="openNativePreview">
            {{ nativePreviewOpening ? 'Opening…' : 'Open preview' }}
          </WsButton>
          <p v-if="nativePreviewError" class="fp-native-preview-error" role="alert">{{ nativePreviewError }}</p>
          <code class="fp-native-preview-path">{{ props.file.path }}</code>
        </div>
        <PreviewBody :hide-tabs="true" v-else-if="['html','markdown','svg','code','text','data','csv','latex','mermaid'].includes(type)" :file="props.file" :content="content" :type="type"
                     :loading="loading" :error="error" />
      <div v-else-if="type === 'image'" class="fp-media fp-media--light">
        <img :src="blobUrl" :alt="name" class="fp-media-img"
             role="button" tabindex="0"
             :title="fullscreen ? 'Exit full screen' : 'View full screen'"
             :aria-label="fullscreen ? 'Exit full screen' : 'View full screen'"
             @click="fullscreen = !fullscreen"
             @keydown.enter.prevent="fullscreen = !fullscreen"
             @keydown.space.prevent="fullscreen = !fullscreen" />
      </div>
      <div v-else-if="type === 'video'" class="fp-media fp-media--dark">
        <video :src="blobUrl" controls class="fp-media-video"></video>
      </div>
      <div v-else-if="type === 'audio'" class="fp-audio">
        <div class="fp-audio-disc">
          <!-- registry has no audio glyph; music-note drawn inline -->
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" class="fp-audio-ico"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>
        </div>
        <p class="fp-audio-name">{{ name }}</p>
        <audio :src="blobUrl" controls class="fp-audio-player"></audio>
      </div>
      <div v-else-if="type === 'pdf'" class="fp-pdf">
        <!-- Vector pdf.js viewer (lazy ~2MB chunk, loaded only here): text
             selection/search, page nav, zoom, rotate. The blob URL feeds
             usePDF directly; falls back to nothing visible while loading. -->
        <PdfViewer :blob-url="blobUrl" />
      </div>

<!-- OFFICE: the live Collabora editor mounts in BOTH docked and fullscreen
       states; there is no separate Open interstitial. -->
      <div v-else-if="isOffice" class="fp-office">
        <div v-if="editorLoading" class="fp-center">
          <UiSpinner :size="28" />
        </div>
        <WsPanelEmpty v-else-if="error" icon="file"
          :label="notFound ? 'File not found' : 'Couldn’t load file'"
          :hint="notFound ? 'This file isn’t in the workspace.' : 'The workspace couldn’t be read. Try again.'" />
        <div v-else ref="editorHost" class="fp-office-host"></div>
      </div>

      <!-- OTHER: B2C "Preview not available" -->
      <div v-else class="fp-unavail">
        <div class="fp-unavail-icon">
          <svg viewBox="0 0 24 24" fill="none" class="fp-unavail-glyph" v-html="iconSvgOf(name)"></svg>
        </div>
        <p class="fp-unavail-title">Preview not available</p>
        <p class="fp-unavail-hint">{{ ext.toUpperCase() }} file</p>
      </div>
    </div>
    </Transition>

    <!-- Fullscreen is a REAL toggle: body keeps full height in either state -->
    </aside>
    <SaveAssetDialog ref="saveDialog" @saved="onAssetSaved" />
  </div>
</template>

<style>
  /* B2C slide-in-right (assistant-styles.css:220) — ported verbatim */
  @keyframes previewSlideInRight {
    from { opacity: 0; transform: translateX(20px); }
    to { opacity: 1; transform: translateX(0); }
  }
  .animate-slide-in-right { animation: previewSlideInRight .2s ease-out backwards; }   /* backwards fill only — forwards would pin values and KILL the dock leave transition */
  @media (prefers-reduced-motion: reduce) { .animate-slide-in-right { animation: none; } }

  /* Content swap INSIDE the open panel — same-instance crossfade (no slide).
     The absolute leaving layer MUST anchor to the aside → .preview-aside is
     relative (safe: fullscreen 'fixed' lives on the WRAPPER, not the aside —
     an unpositioned aside made inset:0 resolve to the VIEWPORT = the
     full-page white flash on every file switch). */
  .preview-aside { position: relative; }
  /* Opaque sheet: the aside had no background, so in fullscreen the dim
     backdrop showed through the 6px gap between the header and the frame
     (mt-2) as a gray band across the full width (user-reported 'line').
     The sheet is a surface — it owns one everywhere. */
  .preview-aside { background: var(--ws-surface); }
  /* content swap: the workspace tree's drop curve (single family across the
     app's right-dock surfaces; opacity-only to avoid layout-in-transition) */
  .preview-body-enter-active { transition: opacity .16s cubic-bezier(.25,.8,.25,1); }
  /* Crossfade anchor: the DOCKED panel is relative (bound dynamically in
     markup — a static position here would override the fullscreen 'fixed',
     killing the toggle). Fullscreen shows its own fixed positioning; the
     leaving layer then anchors to the fixed aside (its containing block). */
  /* ── Ws header chrome (token pass) ── */
  .fp-head { padding: 10px 14px 8px; border-bottom: 1px solid var(--ws-border); flex-shrink: 0; background: var(--ws-surface); }
  .fp-head-row { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .fp-glyph {
    width: 28px; height: 28px; flex-shrink: 0; border-radius: var(--ws-radius-md);
    background: var(--ws-primary-light); display: flex; align-items: center; justify-content: center;
  }
  .fp-glyph-icon { width: 16px; height: 16px; }
  .fp-native-preview { flex: 1; min-height: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 12px; padding: 32px; text-align: center; color: var(--ws-muted); }
  .fp-native-preview-icon { width: 48px; height: 48px; display: grid; place-items: center; border-radius: 14px; background: var(--ws-primary-light); color: var(--ws-primary); }
  .fp-native-preview h2 { margin: 0; color: var(--ws-ink); font-size: var(--ws-fs-16); font-weight: 600; }
  .fp-native-preview p { margin: 0; max-width: 340px; font-size: var(--ws-fs-13); line-height: 1.5; }
  .fp-native-preview-error { color: var(--ws-danger, #dc2626); }
  .fp-native-preview-path { max-width: 100%; overflow-wrap: anywhere; color: var(--ws-muted); font-size: var(--ws-fs-12); }
  .fp-ident { flex: 1; min-width: 0; }
  .fp-name { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .fp-meta { font-size: var(--ws-fs-12); color: var(--ws-muted); margin-top: 1px; }
  .fp-hist-wrap { position: relative; display: inline-grid; place-items: center; }
  .fp-hist-badge {
    position: absolute; top: -6px; right: -7px;
    min-width: 16px; height: 16px; padding: 0 3px; border-radius: 999px;
    font-size: var(--ws-fs-12); font-weight: 500; line-height: 16px; text-align: center;
    border: 1px solid var(--ws-surface); background: var(--ws-surface-100); color: var(--ws-muted);
  }
  /* Underline tabs: 13px, active ink + 2px primary underline, hairline bottom */
  .fp-tabs {
    display: inline-flex; align-items: center; gap: 2px;
    margin-top: 6px; padding: 2px;
    background: var(--ws-surface-50);
    border-radius: var(--ws-radius-md);
    width: fit-content;
  }
  .fp-tab {
    border: 1px solid transparent;
    border-radius: var(--ws-radius-sm);
    padding: 3px 12px;
    font-size: var(--ws-fs-13); font-weight: 500;
    color: var(--ws-muted); background: none; cursor: pointer;
    transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease,
                border-color var(--ws-dur-fast) ease, box-shadow var(--ws-dur-fast) ease,
                transform var(--ws-dur-fast) var(--ws-ease-press);
  }
  .fp-tab:hover { color: var(--ws-ink); }
  .fp-tab:active { transform: scale(.97); }
  /* Active chip: lifted white surface with hairline — same geometry the
     mockup gives selected option rows and the active chat item. */
  .fp-tab.on {
    background: var(--ws-surface); color: var(--ws-ink);
    border-color: var(--ws-border);
    box-shadow: var(--ws-shadow-1);
  }
  .fp-tab:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 1px; }
  .preview-body-leave-active { transition: opacity .12s cubic-bezier(.25,.8,.25,1) reverse; position: absolute; inset: 0; pointer-events: none; }
  .preview-body-enter-from, .preview-body-leave-to { opacity: 0; }
  /* Load-cover crossfade INSIDE the frame container (PreviewBody): the
     spinner sits OVER the frame as an absolute overlay and fades on the
     frame's load event — never a flow sibling, so the column height never
     re-flows mid-load. */
  .preview-cover-enter-active, .preview-cover-leave-active { transition: opacity .15s ease; }
  .preview-cover-enter-from, .preview-cover-leave-to { opacity: 0; }
  @media (prefers-reduced-motion: reduce) { .preview-cover-enter-active, .preview-cover-leave-active { transition: none; } }
  @media (prefers-reduced-motion: reduce) { .preview-cover-enter-active, .preview-cover-leave-active, .preview-body-enter-active, .preview-body-leave-active { transition: none; } }
  /* Flow anatomy: the WRAPPER owns 480px flow width (chat reflows);
     fullscreen swaps it to fixed-full (covers viewport). The aside inside
     fills its host at all times — content never re-wraps mid-animation. */
  /* Maximize professional pass:
     ONE element, ONE positioning scheme (fixed) in both states — the four
     insets + width interpolate, so the sheet GROWS from its docked rect into
     the viewport (top edge lifts past the header, left edge sweeps left).
     layout preservation: the flow wrapper keeps a ghost spacer whose width
     animates 480 → 0 while the sheet detaches, so the chat reflows smoothly
     instead of snapping. Overlay dims the app behind the sheet. */
  /* docked desktop entering: width grows from the collapsed position, same
     panel curve — motion matches the workspace panel exactly. width/margin
     both animate; content (aside) holds its width so nothing squishes. */
  .preview-dock-enter-active.preview-dock-slot { animation: dockGrow .28s cubic-bezier(.25,.8,.25,1) both; overflow: hidden; }
  .preview-dock-leave-active.preview-dock-slot { animation: dockShrink .22s cubic-bezier(.25,.8,.25,1) both; overflow: hidden; }
  @keyframes dockShrink {
    from { width: var(--dock-w, 480px); opacity: 1; }
    to   { width: 0px; opacity: .3; }
  }
  @keyframes dockGrow {
    from { width: 0px; opacity: .4; }
    to   { width: var(--dock-w, 480px); opacity: 1; }
  }
  .preview-dock-slot { --dock-w: 480px; }
  .preview-dock-slot {
    flex-shrink: 0; height: 100%;
    transition: width .28s cubic-bezier(.25,.8,.25,1), min-width .28s cubic-bezier(.25,.8,.25,1);
  }
  /* Fullscreen = the SLOT escapes the dock column: fixed inset-0 with the
     inline 100vw width forced via !important (the inline FULL style can't
     override the fixed positioning without this). The token pass dropped
     this rule — maximize expanded the width inside the column but the
     slot stayed clamped to the dock (user-reported). */
  .preview-dock-slot.preview-full {
    /* z ABOVE the topnav (50): the sheet covers the app chrome — at the
       dock z (45) the 48px topnav strip painted over the preview's own
       header (user-reported double header in fullscreen). */
    position: fixed; inset: 0; z-index: 90;
    width: 100vw !important; min-width: 100vw !important;
    max-width: none !important;
    top: 0; right: 0; bottom: 0; left: 0;
  }
  .preview-dock-slot.preview-full .preview-aside {
    border-left-color: transparent;
    box-shadow: var(--ws-shadow-modal);
    animation: previewSheetIn .28s cubic-bezier(.25,.8,.25,1) both;
  }
  @keyframes previewSheetIn {
    from { opacity: .92; }
    to { opacity: 1; }
  }
  /* (header breathing room handled by existing h-11 chrome) */
  .preview-dock-slot:not(.preview-full) .preview-aside { width: 100%; height: 100%; }
  .preview-full-backdrop {
    position: absolute; inset: 0; z-index: 0;
    background: rgba(0, 0, 0, .32);
    animation: previewBackdropIn .28s cubic-bezier(.25,.8,.25,1) both;
  }
  .preview-full .preview-aside { position: relative; z-index: 1; }
  @keyframes previewBackdropIn { from { opacity: 0; } to { opacity: 1; } }
  @media (prefers-reduced-motion: reduce) {
    .preview-dock-slot, .preview-full-backdrop, .preview-dock-slot.preview-full .preview-aside { transition: none; animation: none; }
  }

/* ── git-diff-view tuning → Ajelix palette ─────────────────────────
   The lib ships GitHub-gray chrome; these rules align typography,
   hunk headers and zebra context rows with the chat surfaces (compact
   mono, main-500 hunk tint, no double borders). */
.preview-aside .diff-view-wrapper {
  font-size: var(--ws-fs-13); /* diff = code content, dense mono tier */
}
.preview-aside .diff-view-wrapper .diff-style-root {
  --diff-hunk-content--: var(--ws-primary-light);
  --diff-hunk-lineNumber--: var(--ws-surface-150);
  --diff-hunk-content-color--: var(--ws-primary);
}
.preview-aside .diff-view-wrapper .diff-line { font-family: 'SF Mono', Consolas, monospace; }
.preview-aside .diff-view-wrapper .diff-line:hover { background: var(--ws-surface-50); }
.preview-aside .diff-view-wrapper thead { display: none; }   /* lib emits a header row */
  /* ── body states (token pass) ── */
  .ws-hairline-left { border-left: 1px solid var(--ws-border); }
  .fp-center { flex: 1; display: flex; align-items: center; justify-content: center; }
  .fp-err { display: flex; align-items: center; justify-content: center; height: 160px; padding: 16px; }
  .fp-err-text { font-size: var(--ws-fs-12); color: var(--ws-error); text-align: center; margin: 0; }
  .fp-edit-host { flex: 1; min-height: 0; margin-top: 8px; border-top: 1px solid var(--ws-border); position: relative; }
  .fp-savebar {
    display: flex; align-items: center; gap: 8px; padding: 8px 16px;
    border-top: 1px solid var(--ws-border); flex-shrink: 0; background: var(--ws-surface);
  }
  .fp-savebar-state { font-size: var(--ws-fs-11); color: var(--ws-muted); flex: 1; }
  .fp-savebar-quiet { font-size: var(--ws-fs-11); color: var(--ws-muted); flex: 1; }
  .fp-savebar-spacer { flex: 1; }
  .fp-media { display: flex; align-items: center; justify-content: center; padding: 16px; height: 100%; }
  .fp-media--light { background: var(--ws-surface); }
  .fp-media--dark { background: var(--ws-ink); }
  .fp-media-img { max-width: 100%; max-height: 100%; object-fit: contain; border-radius: var(--ws-radius-md); box-shadow: var(--ws-shadow); cursor: zoom-in; }
  .fp-media-img:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 2px; }
  .preview-full .fp-media-img { cursor: zoom-out; }
  .fp-media-video { max-width: 100%; max-height: 100%; border-radius: var(--ws-radius-sm); }
  .fp-audio { display: flex; flex-direction: column; align-items: center; justify-content: center; padding: 16px; background: var(--ws-surface); height: 100%; }
  .fp-audio-disc {
    width: 64px; height: 64px; border-radius: 999px; margin-bottom: 16px;
    background: var(--ws-primary-light); display: flex; align-items: center; justify-content: center;
  }
  .fp-audio-ico { width: 24px; height: 24px; color: var(--ws-primary); }
  .fp-audio-name { font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); margin: 0 0 12px; }
  .fp-audio-player { width: 100%; max-width: 448px; }
  .fp-pdf { height: 100%; background: var(--ws-surface); }
  .fp-office { flex: 1; display: flex; flex-direction: column; min-height: 0; }
  .fp-office-host { flex: 1; min-height: 0; }
  .fp-unavail { display: flex; flex-direction: column; align-items: center; justify-content: center; padding: 24px; height: 100%; }
  .fp-unavail-icon {
    width: 64px; height: 64px; border-radius: var(--ws-radius-lg);
    background: var(--ws-surface-100); display: flex; align-items: center; justify-content: center; margin-bottom: 12px;
  }
  .fp-unavail-glyph { width: 32px; height: 32px; color: var(--ws-muted); }
  .fp-unavail-title { font-size: var(--ws-fs-13); color: var(--ws-muted); text-align: center; margin: 0 0 4px; }
  .fp-unavail-hint { font-size: var(--ws-fs-12); color: var(--ws-muted); text-align: center; margin: 0; }
  /* ── file history (token pass) ── */
  .fp-history { flex: 1; min-height: 0; overflow-y: auto; overflow-x: hidden; background: var(--ws-surface); }
  .fp-hist-ghosts { padding: 12px; }
  .fp-hist-ghost-row { display: flex; align-items: center; gap: 10px; padding: 8px 4px; }
  .fp-hist-ghost-dot { width: 10px; height: 10px; border-radius: 999px; background: var(--ws-surface-100); flex-shrink: 0; animation: ghostPulse 1.4s ease-in-out infinite; }
  .fp-hist-ghost-bar { height: 12px; border-radius: var(--ws-radius-sm); background: var(--ws-surface-100); animation: ghostPulse 1.4s ease-in-out infinite; }
  .fp-hist-ghost-tail { height: 12px; width: 48px; border-radius: var(--ws-radius-sm); background: var(--ws-surface-100); margin-left: auto; animation: ghostPulse 1.4s ease-in-out infinite; }
  .fp-hist-list { padding-bottom: 12px; }
  .fp-hist-group { position: relative; }
  .fp-hist-date {
    display: flex; align-items: center; gap: 10px; padding: 12px 16px 6px;
    font-size: var(--ws-fs-12); font-weight: 600; color: var(--ws-muted);
  }
  .fp-hist-date svg { color: var(--ws-muted); flex-shrink: 0; }
  .fp-hist-card {
    margin: 0 12px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
    background: var(--ws-surface); overflow: hidden;
  }
  .fp-hist-sep { border-top: 1px solid var(--ws-border); }
  .fp-hist-row {
    width: 100%; display: flex; align-items: center; gap: 10px; text-align: left;
    padding: 10px 14px; border: 0; background: none; cursor: pointer;
    transition: background var(--ws-dur-fast) ease;
  }
  .fp-hist-row:hover { background: var(--ws-surface-50); }
  .fp-hist-row:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; }
  .fp-hist-author { font-size: var(--ws-fs-12); font-weight: 500; flex-shrink: 0; max-width: 180px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--ws-ink); }
  .fp-hist-author.on { color: var(--ws-primary); }
  .fp-hist-subject { font-size: var(--ws-fs-11); color: var(--ws-muted); flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fp-hist-sha { font: 400 var(--ws-fs-11) var(--ws-font-mono); color: var(--ws-muted); flex-shrink: 0; }
  .fp-hist-deltas { display: flex; align-items: center; gap: 4px; font-size: var(--ws-fs-12); font-weight: 500; font-variant-numeric: tabular-nums; flex-shrink: 0; }
  .fp-hist-add { color: var(--ws-primary); }
  .fp-hist-del { color: var(--ws-error); }
  .fp-hist-run { width: 16px; height: 16px; border-radius: 999px; display: flex; align-items: center; justify-content: center; flex-shrink: 0; background: var(--ws-surface-100); color: var(--ws-muted); }
  .fp-hist-run.bad { background: color-mix(in srgb, var(--ws-error) 10%, transparent); color: var(--ws-error); }
  .fp-hist-run-ico { width: 10px; height: 10px; }
  .fp-hist-when { font-size: var(--ws-fs-11); color: var(--ws-muted); flex-shrink: 0; font-variant-numeric: tabular-nums; }
  .fp-hist-chev { color: var(--ws-muted); flex-shrink: 0; }
  .fp-hist-chev[data-open='true'] { color: var(--ws-primary); }
  .fp-diff-wrap { padding: 4px 14px 12px; }
  .fp-diff-card { border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md); background: var(--ws-surface); overflow: hidden; }
  .fp-diff-loading { padding: 20px; display: flex; align-items: center; justify-content: center; gap: 8px; font-size: var(--ws-fs-11); color: var(--ws-muted); }
  .fp-diff-view { margin: 0 10px 10px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md); overflow: auto; max-height: 50vh; }
  .fp-diff-note { margin: 0 10px 10px; border: 1px solid var(--ws-border); background: var(--ws-surface-50); padding: 12px; text-align: center; color: var(--ws-muted); font-size: var(--ws-fs-11); border-radius: var(--ws-radius-md); }
  .fp-diff-actions { padding: 0 12px 12px; display: flex; align-items: center; gap: 8px; }
  .fp-diff-confirm { font-size: var(--ws-fs-11); color: var(--ws-muted); }


</style>
