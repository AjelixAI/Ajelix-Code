<!--
  WsSidebar — the sessions sidebar (replaces ChatSidebar.vue).

  Desktop: 260px expanded ↔ 52px collapsed rail, one width transition
  (280ms expo-out); the body is FIXED-width inside a clipping container so
  the collapse animates as a clip (never squishes content). The collapsed
  layer cross-fades DURING the width animation instead of hard-swapping.

  Mobile ≤900px: off-canvas drawer (transform 300ms expo-out) + backdrop
  handled by WsAppShell; drawer Esc closes it (useShell's Ctrl/Cmd+B is the
  only sidebar keybind — no double binding here).

  Store-bound leaf: reads/writes the chat + session stores directly (it
  replaced ChatSidebar.vue which did the same). Emits `newChat` so the host
  can drop overlays and focus the composer.
-->
<script setup>
import { ref, computed, inject, watch, onMounted, onBeforeUnmount, useTemplateRef, useId } from 'vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';
import { pick } from '../utils/format.js';
import { storeToRefs } from 'pinia';
import { useChatStore } from '../stores/chat.js';
import { useSessionStore } from '../stores/session.js';
import ConfirmDialog from 'primevue/confirmdialog';
import { useConfirm } from 'primevue/useconfirm';
import { useToast } from 'primevue/usetoast';
import UiSpinner from '../components/UiSpinner.vue';
import { api as apiFetch, ApiUnauthorized, chooseProjectFolder } from '../utils/api.js';
import * as history from '../utils/history.js';
import { WsMenu, WsMenuItem, WsMenuDivider, WsDialog, WsInput, WsButton, WsIcon, WsContextMenu } from '../ui/index.js';

const open = defineModel('open', { type: Boolean, default: false });
const emit = defineEmits(['newChat']);
// Toast service resolved at SETUP time — useToast() inside an async catch
// resolves with {} (injection misses outside setup) and .add() throws,
// crashing the error handler itself (export-failure toast).
const toast = useToast();
const shell = inject('ws-shell', null);
// FilePreview injects 'isMobile' (legacy channel, still provided by the
// page during migration); WsSidebar reads BOTH channels — the shell
// breakpoint is authoritative for the drawer gesture.
const legacyMobile = inject('isMobile', ref(false));
const isMobile = computed(() => (shell ? shell.isMobile.value : legacyMobile.value));

const chat = useChatStore();
const session = useSessionStore();
const confirmSvc = useConfirm();

// New chat: reset conversation AND close the chats drawer (panel focus goes
// to the fresh conversation; parent reacts via newChat to also drop docks).
async function onNewChat() {
  chat.newChat();
  // Drawer close = phone-only (overlay must yield to the fresh chat). On
  // desktop the rail is persistent: it stays open.
  if (isMobile.value) open.value = false;
  emit('newChat');
}

// Confirm-dialog theming: desktop = PrimeVue dialog as a centered card; phone
// = native bottom-sheet anatomy (slides from bottom, full-width minus 16px
// gutters, thumb-zone actions). The mask dim stays PrimeVue's. KEPT: every
// panel's useConfirm() resolves against this host — it must stay mounted here.
const dialogPt = computed(() => {
  if (!isMobile.value) {
    return {
      // Tokens, not literals: these are INLINE styles, so they cannot be
      // overridden by .app-dark rules — a hardcoded #fff left the confirm
      // dialog a white card in dark mode with muted-on-white body text
      // (user-reported "modal text is not readable"). var() resolves in an
      // inline style, so the card now follows the theme.
      root: { style: 'border-radius: var(--ws-radius-2xl);border:1px solid var(--ws-border);box-shadow: var(--ws-shadow);background:var(--ws-surface);max-width:26rem;overflow:hidden' },
      header: { style: 'padding:1.05rem 1.15rem .25rem;background:var(--ws-surface);border:0' },
      title: { style: 'font-size: var(--ws-fs-15);font-weight:600;color:var(--ws-ink)' },
      closeButton: { style: 'width:28px;height:28px;border-radius: var(--ws-radius-lg);background:transparent;border:0;color:var(--ws-muted);cursor:pointer' },
      closeButtonIcon: { style: 'width:14px;height:14px' },
      content: { style: 'padding:.35rem 1.15rem 1rem;font-size: var(--ws-fs-15);line-height:1.55;color:var(--ws-muted);background:var(--ws-surface)' },
      footer: { style: 'display:flex;justify-content:flex-end;gap:.5rem;padding:.7rem 1.15rem 1rem;border-top:1px solid var(--ws-border);background:var(--ws-surface)' },
    };
  }
  return {
    // same tokenization as the desktop card above (inline styles ignore
    // .app-dark rules, so literals here would stay white in dark mode)
    root: { style: 'position:fixed;left:0;right:0;bottom:0;top:auto;transform:none;margin:0 16px calc(env(safe-area-inset-bottom, 0px) + 16px);border-radius:20px 20px 24px 24px;border:1px solid var(--ws-border);box-shadow: var(--ws-shadow);background:var(--ws-surface);overflow:hidden;max-width:none;width:auto' },
    header: { style: 'padding:1.1rem 1.15rem .25rem;background:var(--ws-surface);border:0' },
    title: { style: 'font-size: var(--ws-fs-16);font-weight:600;color:var(--ws-ink)' },
    closeButton: { style: 'width:32px;height:32px;border-radius:10px;background:var(--ws-surface-50);border:0;color:var(--ws-muted);cursor:pointer' },
    closeButtonIcon: { style: 'width:14px;height:14px' },
    content: { style: 'padding:.4rem 1.15rem .9rem;font-size: var(--ws-fs-15);line-height:1.5;color:var(--ws-muted);background:var(--ws-surface)' },
    footer: { style: 'display:flex;flex-direction:row-reverse;justify-content:flex-start;gap:.65rem;padding:.4rem 1.15rem calc(.9rem + env(safe-area-inset-bottom, 0px));border-top:1px solid var(--ws-border);background:var(--ws-surface)' },
  };
});
// State refs MUST be destructured via storeToRefs: accessing them off the store
// instance (chat.projects) yields the raw ref, never unwrapped, and template
// bindings that expect plain values resolve to undefined — the crash source.
const { projects, activeProject, projectId, chatId, chatsLoading, chatsError } = storeToRefs(chat);
// First-paint ghosts only when loading actually takes time (>300ms): a fast
// local fetch must not pulse anything; a slow network gets calm stand-in rows
// shaped like the real thing. A refresh with rows present shows a pinned
// hairline instead (stale-while-revalidate) — the list never blinks.
const showGhostRows = ref(false);
let ghostTimer = null;
watch(chatsLoading, (busy) => {
  clearTimeout(ghostTimer);
  if (busy) ghostTimer = setTimeout(() => { showGhostRows.value = true; }, 300);
  else showGhostRows.value = false;
});
onBeforeUnmount(() => clearTimeout(ghostTimer));

const search = ref('');
const searchInputId = useId();
// Content search (JetBrains 'search everywhere' seed): the query goes to
// the SERVER (?q= — titles AND message content, one bounded LIKE) with a
// 250ms debounce; results REPLACE the list while searching (a pure client
// title filter would silently miss content matches). Empty query = full
// list. Server-down/fail → fall back to the local title filter.
// Stale-guard: a monotonically increasing seq discards out-of-order
// responses — a slow first query must never overwrite a fresher one.
const serverResults = ref(null);   // null = not searching
let searchTimer = null;
let searchSeq = 0;
watch(search, (q) => {
  clearTimeout(searchTimer);
  const term = q.trim();
  if (!term) { searchSeq++; serverResults.value = null; return; }
  const mySeq = ++searchSeq;
  searchTimer = setTimeout(async () => {
    try {
      const pid = chat.projectId;
      const rows = await apiFetch(`/api/projects/${pid}/chats?q=${encodeURIComponent(term)}`);
      if (mySeq === searchSeq) serverResults.value = rows;   // stale-guard
    } catch { if (mySeq === searchSeq) serverResults.value = null; }   // offline → title filter only
  }, 250);
});
const filteredChats = computed(() => {
  const q = search.value.trim().toLowerCase();
  const base = serverResults.value ?? chat.chats;
  if (!q) return base;
  // serverResults already matched content server-side; still OR the local
  // title filter so a slow search response never hides a title match.
  return base.filter(c => chatTitle(c).toLowerCase().includes(q) || serverResults.value !== null);
});

// PROJECT TREE: a project is a folder on disk, so the sidebar groups by
// FOLDER, not by date. Developers watch runs across repositories at once, so
// every project with sessions is shown — the active one first, the rest in
// the order the server returns them. Date buckets were the old model's
// answer to "what did I do recently"; a folder-first tree answers "where does
// this work live", which is the question a coding tool should answer.
const collapsedProjects = ref(new Set());

/** New session in THIS folder — the target is the row you clicked. */
async function newSessionIn(project) {
  if (project.missing) return;
  try {
    const id = await chat.createChatIn(project.id);
    const row = chat.chats.find(c => (c.id || c.Id) === id) || { id, topic: 'New session', projectId: project.id };
    await chat.openChat(row);
    if (isMobile.value) open.value = false;
  } catch (e) {
    toast.add({ severity: 'error', summary: 'Could not start a session', detail: e?.message || 'Please try again.', life: 5000 });
  }
}

function toggleProject(pid) {
  const next = new Set(collapsedProjects.value);
  if (next.has(pid)) next.delete(pid); else next.add(pid);
  collapsedProjects.value = next;
}

const projectTree = computed(() => {
  const byProject = new Map();
  for (const c of filteredChats.value) {
    const pid = pick(c, 'projectId') || '';
    if (!byProject.has(pid)) byProject.set(pid, []);
    byProject.get(pid).push(c);
  }
  const activeId = projectId.value;
  const rows = [];
  // The active project first, then the rest in project order — a stable list
  // that does not reshuffle as sessions come and go.
  const ordered = [...projects.value].sort((a, b) => {
    if (a.id === activeId) return -1;
    if (b.id === activeId) return 1;
    return 0;
  });
  // "Active" only carries information when a choice exists.
  const multi = ordered.length > 1;
  for (const p of ordered) {
    const chats = byProject.get(p.id) || [];
    if (chats.length) rows.push({ project: p, chats, isActive: multi && p.id === activeId });
    byProject.delete(p.id);
  }
  // Sessions whose project is gone (folder deleted from disk): still listed,
  // because the conversation is the user's work, not the folder's.
  for (const [pid, chats] of byProject) {
    if (!chats.length) continue;
    rows.push({
      project: { id: pid, name: 'Missing project', path: '', missing: true },
      chats,
      isActive: false,
    });
  }
  return rows;
});

/** Sessions with a live run, anywhere — the cross-project signal. */
const runningCount = computed(() => {
  let n = 0;
  for (const c of filteredChats.value) if (isRunning(c)) n += 1;
  return n;
});

// Collapsed rail: mirrors the FULL list (the expanded sidebar's ordering,
// project-first), scrollable — truncating to N was arbitrary: a heavy
// user's 40th chat was invisible in collapsed mode.
const railChats = computed(() => filteredChats.value);
// Rail word-mark: the most distinctive word of the topic (the chat list
// is full of 'New conversation' stubs — a raw truncate reads as noise).
function railInitial(c) { return chatTitle(c).charAt(0).toUpperCase(); }

function railWord(c) {
  const t = chatTitle(c);
  const stop = new Set(['a', 'the', 'for', 'with', 'and', 'in', 'of', 'to', 'new', 'session', 'conversation', 'on']);
  const words = t.split(/\s+/).filter(w => w && !stop.has(w.toLowerCase()));
  const w = (words[0] || t).replace(/[^\w\u00C0-\u024F-]/g, '');
  return (w || t).slice(0, 7);
}

/**
 * The project's PARENT directory, as a human reads it. The leaf is omitted on
 * purpose: the folder's own name is already the line above, so repeating it
 * ("Ajelix_Desktop" over "…/Ajelix_Desktop") wasted the width and truncated the
 * only part that adds information — where the folder lives.
 */
function displayPath(path) {
  if (!path) return '';
  let clean = String(path).replace(/^\\\\\?\\/, '').replace(/[\\/]+$/, '');
  const home = String(chat.homeDir || '').replace(/[\\/]+$/, '');
  if (home && clean.toLowerCase().startsWith(home.toLowerCase())) {
    clean = '~' + clean.slice(home.length);
  }
  clean = clean.replace(/\\/g, '/').replace(/\/+$/, '');
  const cut = clean.lastIndexOf('/');
  return cut > 0 ? clean.slice(0, cut) : clean;
}

function chatTitle(c) {
  if (!c) return 'New session';
  return pick(c, 'topic') || 'New session';
}
function chatIdOf(c) { return pick(c, 'id'); }
function isActive(c) { return chatIdOf(c) === chatId.value; }
// Server-truth live-run marker (AgentRuns.State == 'Running'): the row
// shows the app's loader spinner while the agent works. NOT a blinking dot
// (product decision) — the same anim-spin-ease loader the composer and
// tool cards use, quiet and self-explanatory. clicking a running row still
// opens it (the conversation shows the live row).
const runningChatIds = computed(() => chat.runningChatIds);
function isRunning(c) { return runningChatIds.value.has(chatIdOf(c)); }
// ATTENTION marker: the agent blocked on a `question` tool card. A blocked
// run is STILL State=Running server-side (the spinner would tick forever —
// the exact "I can't tell it needs me" complaint), so the question cards'
// chat scope wins over the running indicator: needs-attention rows show the
// question badge, never the spinner. Cards are chat-stamped at SSE arrival
// (stream.js tool_request) — background chats' questions land here too.
// ATTENTION set = live cards ∪ persisted sentinels (bounded by the answer
// window): after a reload, sentinels rehydrate only when THEIR chat opens —
// without the union, a still-waiting question in chat A shows no badge
// while the user views B. Server truth (no active run) prunes via loadHistory.
const ATTENTION_WINDOW_MS = 5 * 60 * 1000;
const attentionChatIds = computed(() => {
  const ids = new Set(chat.pendingQuestions.filter(q => q.chatId).map(q => q.chatId));
  const sentinels = chat.pendingQuestionSentinels || {};
  for (const snap of Object.values(sentinels)) {
    if (snap.chatId && Date.now() - (snap.windowStart || 0) < ATTENTION_WINDOW_MS) ids.add(snap.chatId);
  }
  return ids;
});
function needsAttention(c) { return attentionChatIds.value.has(chatIdOf(c)); }

/**
 * Open tasks for a chat row.
 *
 * The OPEN chat reads LIVE store state; other rows read the `/chats` snapshot.
 * The snapshot is only fetched on project switch, so a badge driven purely by
 * it froze at whatever it was when the list last loaded — the panel showed 7/7
 * while the sidebar still said 1 (reported 2026-11-09). Reading live state for
 * the viewed chat makes the two agree by construction; other rows stay on the
 * snapshot because their todos are not loaded in this tab.
 */
function pendingTodosOf(c) {
  const id = chatIdOf(c);
  if (id && id === chat.chatId) {
    const open = (chat.todos || []).filter(t => t.status === 'pending' || t.status === 'in_progress').length;
    return open;
  }
  return pick(c, 'pendingTodos') || 0;
}
function openChat(c) { chat.loadHistory(chatIdOf(c), chatTitle(c)); }

// ── chat-item menu (B2C: ⋮ → Rename / Star / Delete) ──
// WsMenu per row would mount one teleport per row; the old code retargeted
// a single popup — WsMenu is declarative, so the menu renders ONCE and its
// items are computed against the pending chat set at open time.
const rowMenuOpen = ref(false);
const rowMenuChat = ref(null);

// ── Right-click context menu ──
//
// WsMenu anchors to its TRIGGER element, so it cannot open at the pointer. The
// row's actions are identical either way, so right-click drives the shared
// WsContextMenu primitive (cursor-anchored) with the same item list. The
// ellipsis menu stays for discoverability; right-click is the fast path.
const ctxOpen = ref(false);
const ctxChat = ref(null);
const ctxX = ref(0);
const ctxY = ref(0);
const ctxItems = computed(() => [
  { key: 'rename', label: 'Rename', icon: 'pen-to-square' },
  { key: 'star', label: ctxChat.value && isStarred(ctxChat.value) ? 'Unstar' : 'Star', icon: 'star' },
  { key: 'sep1', separator: true },
  { key: 'export', label: 'Export as Markdown', icon: 'file-export' },
  { key: 'sep2', separator: true },
  { key: 'delete', label: 'Delete', icon: 'trash', danger: true },
]);

function onChatContextMenu(c, e) {
  if (editingId.value === chatIdOf(c)) return;   // mid-rename: leave the input alone
  e.preventDefault();
  e.stopPropagation();
  ctxChat.value = c;
  ctxX.value = e.clientX;
  ctxY.value = e.clientY;
  ctxOpen.value = true;
}
function onCtxSelect(item) {
  const c = ctxChat.value;
  ctxOpen.value = false;
  if (!c) return;
  if (item.key === 'rename') rename(c);
  else if (item.key === 'star') star(c);
  else if (item.key === 'export') exportMarkdown(c);
  else if (item.key === 'delete') remove(c);
}
function isStarred(c) { return !!pick(c, 'starred'); }
function star(c) { chat.toggleStar(chatIdOf(c)); }
// Inline rename (B2C): the row swaps its title for an input; Enter saves,
// Escape cancels. One row edits at a time (editingId).
const editingId = ref(null);
// v-focus: grab focus + select on mount of the inline rename input
const vFocus = { mounted: (el) => { el.focus(); el.select(); } };
const editTopic = ref('');
function rename(c) {
  rowMenuOpen.value = false;
  editingId.value = chatIdOf(c);
  editTopic.value = chatTitle(c);
}
async function saveRename(c) {
  const id = chatIdOf(c);
  if (editingId.value !== id) return;   // blur may fire after Escape/Enter already closed the editor
  const topic = editTopic.value.trim();
  editingId.value = null;
  if (topic && topic !== chatTitle(c)) await chat.renameChat(id, topic);
}
function cancelRename() { editingId.value = null; }
async function remove(c) {
  rowMenuOpen.value = false;
  confirmSvc.require({
    header: 'Delete chat?',
    message: 'Delete "' + chatTitle(c) + '"? This cannot be undone.',
    acceptLabel: 'Delete',
    rejectLabel: 'Cancel',
    accept: () => chat.deleteChat(chatIdOf(c)),
  });
}

// Export: pull full history and synthesize a .md transcript client-side.
// Same fail-soft contract as other sidebar ops — toast on failure, no state.
async function exportMarkdown(c) {
  rowMenuOpen.value = false;
  const id = chatIdOf(c);
  try {
    const data = await apiFetch('/api/chats/' + id);
    const turns = history.loadHistoryRows(data.messages || [])
      .filter(t => t.role === 'user' || t.role === 'assistant' || t.role === 'system');
    const title = chatTitle(c);
    const lines = ['# ' + title, ''];
    for (const t of turns) {
      const who = t.role === 'user' ? 'You' : 'AjelixCode';
      const body = typeof t.content === 'string' ? t.content
        : Array.isArray(t.content) ? t.content.filter(p => p.type === 'text').map(p => p.text).join('\n')
        : '';
      lines.push('**' + who + '**:', '', body.trim() || '_(empty)_', '');
    }
    const blob = new Blob([lines.join('\n')], { type: 'text/markdown;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = title.replace(/[^\w\- ]+/g, '').trim().replace(/\s+/g, '-').toLowerCase() + '.md';
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Export failed', detail: 'Could not export the chat — please contact your administrator.', life: 3500 });
  }
}

// ── Project switcher (WsMenu) + full create/edit settings dialog ──

function projectInitial(p) {
  const name = p ? p.name : '';
  const c = (name || 'W')[0];
  return /[a-z]/.test(c) ? c.toUpperCase() : c;
}
// ── Project settings dialog (instructions + color, B2C parity) ──
const editProjOpen = ref(false);
const editProj = ref({ id: null, name: '', context: '', colorHex: null });
// Pending icon: data-URL preview in the dialog; raw bytes upload on save.
// null = no change; false = explicit removal request.
const pendingIcon = ref(null);   // { dataUrl, bytes } | false | null
const ICON_VERSIONS = new Map(); // projectId -> content hash (cache-bust key)
const editSaving = ref(false);
const editError = ref('');
const PROJECT_COLORS = [
  '#FDA4AF', '#FDBA74', '#FCD34D', '#86EFAC', '#6EE7B7', '#5EEAD4', '#67E8F9', '#38BDF8',
  '#93C5FD', '#A5B4FC', '#C4B5FD', '#D8B4FE', '#F0ABFC', '#F9A8D4', '#FCA5A5', '#FBCFE8',
];
// Human-friendly swatch names (aria-labels read raw hex otherwise).
const PROJECT_COLOR_NAMES = {
  '#FDA4AF': 'Rose', '#FDBA74': 'Orange', '#FCD34D': 'Amber', '#86EFAC': 'Green',
  '#6EE7B7': 'Emerald', '#5EEAD4': 'Teal', '#67E8F9': 'Cyan', '#38BDF8': 'Sky',
  '#93C5FD': 'Blue', '#A5B4FC': 'Indigo', '#C4B5FD': 'Violet', '#D8B4FE': 'Purple',
  '#F0ABFC': 'Fuchsia', '#F9A8D4': 'Pink', '#FCA5A5': 'Red', '#FBCFE8': 'Blush',
};

const PROJECT_COLOR_DARK = {
  '#FDA4AF': '#E11D48', '#FDBA74': '#EA580C', '#FCD34D': '#D97706', '#86EFAC': '#16A34A',
  '#6EE7B7': '#059669', '#5EEAD4': '#0D9488', '#67E8F9': '#0891B2', '#93C5FD': '#2563EB',
  '#A5B4FC': '#4F46E5', '#C4B5FD': '#7C3AED', '#D8B4FE': '#9333EA', '#F0ABFC': '#C026D3',
  '#F9A8D4': '#DB2777', '#FCA5A5': '#DC2626',
  '#38BDF8': '#0284C7', '#FBCFE8': '#EC4899',
};
// Icon availability is a DATA decision: the cloud API carries project
// icon/color; the sidebar's preview tile falls back to color+letter.
// (The old file kept an icon UPLOAD path here; the tile rendering below is
// color-based, so the pending-icon bytes still upload on save.)
function projectColors(p) {
  return (p?.colorHex || '#EDE9FE');
}
function projectColorDark(p) {
  return PROJECT_COLOR_DARK[p?.colorHex] || '#4A36B3';
}
function tileStyle(p) {
  const hex = projectColors(p);
  return { backgroundColor: hex + '20', color: projectColorDark(p) };
}
const creatingProject = computed(() => !editProj.value.id);
// A new project needs a folder before it can exist; an edit keeps its folder.
const editProjPath = ref('');
function openCreateDialog() {
  editProj.value = { id: null, name: '', context: '', colorHex: PROJECT_COLORS[8] };
  editProjPath.value = '';
  pendingIcon.value = null;
  editError.value = '';
  editProjOpen.value = true;
}
async function pickProjectFolder() {
  try {
    const folder = await chooseProjectFolder();
    if (!folder) return;
    editProjPath.value = folder;
    // The folder name is the best default project name; the user can rename it.
    if (!editProj.value.name.trim()) {
      editProj.value.name = folder.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || '';
    }
    editError.value = '';
  } catch (e) {
    editError.value = e?.message || 'Could not open the folder picker.';
  }
}

// Resume work in a folder that is already on disk. This is the "I have an
// existing project" path: pick it, and it becomes (or re-opens as) a project
// with its own sessions.
async function openExistingFolder() {
  try {
    const folder = await chooseProjectFolder();
    if (!folder) return;
    const project = await apiFetch('/api/projects/open', { method: 'POST', body: { path: folder } });
    await chat.loadProjects();
    const fresh = chat.projects.find(x => (x.id || x.Id) === (project.id || project.Id)) || project;
    if (chat.isStreaming) {
      toast.add({ severity: 'info', summary: 'Folder opened', detail: 'Switching mid-run is blocked; it is now in the project tree.', life: 5000 });
      return;
    }
    chat.switchProject(fresh);
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({ severity: 'error', summary: 'Could not open the folder', detail: e?.message || 'Please try again.', life: 5000 });
    }
  }
}
function openEditDialog(p) {
  // `path` is carried so the dialog can SHOW the project's folder. It is not
  // editable here: the root is what every tool call is resolved against, so
  // changing it silently would repoint an existing project's sessions.
  editProj.value = {
    id: p.id, name: p.name || '', context: p.context || '', colorHex: p.colorHex || null,
    path: p.path || '',
  };
  pendingIcon.value = null;   // fresh dialog = no pending icon change
  editError.value = '';
  editProjOpen.value = true;
}

// Resize the picked image to a CENTER-CROP square (<=256x256) PNG. All
// constraint enforcement happens HERE — the server only sanity-checks.
// Center-crop so photos stay composed (no distortion, no letterbox).
function pickIconFile(event) {
  const file = event.target.files?.[0];
  event.target.value = '';   // allow re-picking the same file
  if (!file || !file.type.startsWith('image/')) return;
  const img = new Image();
  img.onload = () => {
    URL.revokeObjectURL(img.src);
    const side = Math.min(img.naturalWidth, img.naturalHeight);
    const sx = (img.naturalWidth - side) / 2;
    const sy = (img.naturalHeight - side) / 2;
    const canvas = document.createElement('canvas');
    canvas.width = 256; canvas.height = 256;
    const ctx = canvas.getContext('2d');
    ctx.imageSmoothingQuality = 'high';
    ctx.drawImage(img, sx, sy, side, side, 0, 0, 256, 256);
    // 256 PNG too big for detailed photos → step down until under 64KB
    let quality = 0.9;
    canvas.toBlob(async (blob) => {
      let bytes = new Uint8Array(await blob.arrayBuffer());
      // PNG has no quality dial — if oversized, re-render smaller.
      let size = 256;
      while (bytes.length > 64 * 1024 && size >= 64) {
        size = Math.round(size / 2);
        const c2 = document.createElement('canvas');
        c2.width = size; c2.height = size;
        c2.getContext('2d').imageSmoothingQuality = 'high';
        c2.getContext('2d').drawImage(canvas, 0, 0, size, size);
        bytes = new Uint8Array(await (await new Promise(r => c2.toBlob(r, 'image/png'))).arrayBuffer());
      }
      if (bytes.length > 64 * 1024) { editError.value = 'Image too detailed to fit 64 KB — try a simpler image.'; return; }
      const dataUrl = URL.createObjectURL(new Blob([bytes], { type: 'image/png' }));
      pendingIcon.value = { dataUrl, bytes };
    }, 'image/png');
  };
  img.onerror = () => editError.value = 'Could not read that image.';
  img.src = URL.createObjectURL(file);
}

async function uploadIcon(id, bytes, version) {
  const r = await apiFetch(`/api/projects/${id}/icon`, { method: 'PUT', body: new Blob([bytes], { type: 'image/png' }) });
  if (r?.version) ICON_VERSIONS.set(id, r.version);
  return r;
}
async function saveProject() {
  if (editSaving.value) return;
  if (!editProj.value.name.trim()) {
    editError.value = 'Project name is required.';
    return;
  }
  // A project is a folder. Creating one without a folder is exactly the bug
  // this replaced: it used to invent a directory under Documents.
  if (creatingProject.value && !editProjPath.value) {
    editError.value = 'Choose a project folder first.';
    return;
  }
  editSaving.value = true;
  editError.value = '';
  try {
    const body = {
      name: editProj.value.name.trim(),
      context: editProj.value.context,
      colorHex: editProj.value.colorHex || '',
      ...(creatingProject.value ? { path: editProjPath.value } : {}),
    };
    let created = null;
    if (creatingProject.value) {
      created = await apiFetch('/api/projects', { method: 'POST', body });
      if (pendingIcon.value?.bytes) await uploadIcon(created.id, pendingIcon.value.bytes);
    } else {
      if (pendingIcon.value === false) await apiFetch(`/api/projects/${editProj.value.id}/icon`, { method: 'DELETE' });
      else if (pendingIcon.value?.bytes) await uploadIcon(editProj.value.id, pendingIcon.value.bytes);
      await apiFetch(`/api/projects/${editProj.value.id}`, { method: 'PUT', body });
    }
    await chat.loadProjects();
    if (created) {
      const fresh = chat.projects.find(x => (x.id || x.Id) === (created.id || created.Id));
      if (fresh && !chat.isStreaming) chat.switchProject(fresh);
      else if (chat.isStreaming) toast.add({ severity: 'info', summary: 'Project created', detail: 'It will appear in the project menu — switching mid-run is blocked.', life: 5000 });
    }
    editProjOpen.value = false;
  } catch (e) {
    // FIX over the old file: a silent failure left the dialog stuck with the
    // spinner and no signal — surface the error strip instead.
    if (!(e instanceof ApiUnauthorized)) editError.value = e?.message || 'Could not save the project — please contact your administrator.';
  } finally {
    // FIX over the old file: the old code only reset editSaving on success
    // (finally was missing) — a failed save left the button dead.
    editSaving.value = false;
  }
}

// Delete project (B2C footer parity): confirms like chat deletion, calls the
// API DELETE (cascades chats + messages server-side), then re-lands the UI on
// the default project if the deleted one was active. Blocked mid-run —
// project switching carries the same guard.
async function deleteProject() {
  const id = editProj.value.id;
  const name = editProj.value.name;
  if (chat.isStreaming) {
    toast.add({ severity: 'warn', summary: 'Agent is running', detail: 'Stop the current run before deleting a project.', life: 5000 });
    return;
  }
  editProjOpen.value = false;
  confirmSvc.require({
    header: 'Delete project?',
    message: 'Delete "' + (name || 'this project') + '" and all of its chats? This cannot be undone.',
    acceptLabel: 'Delete project',
    rejectLabel: 'Cancel',
    accept: async () => {
      try {
        await apiFetch('/api/projects/' + id, { method: 'DELETE' });
        const wasActive = chat.activeProject?.id === id;
        if (wasActive) {
          // No default project any more: fall back to the first remaining one.
          const fallback = chat.projects.find(p => p.id !== id) || null;
          if (fallback) chat.switchProject(fallback);
        }
        await chat.loadProjects();
      } catch (e) {
        if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Delete failed', detail: 'Could not delete the project — please contact your administrator.', life: 5000 });
      }
    },
  });
}

// Boot order (PRESERVED from ChatSidebar.vue L479-496): independent surfaces
// load in parallel; only loadChats needs the project context (its URL carries
// the id) — no waterfall for agents/catalog. Speculative chats prefetch: the
// persisted project id is known BEFORE loadProjects resolves. For a returning
// user (the common case), fire the chats fetch NOW in parallel with projects
// — saves one serial RTT on the boot path. If loadProjects picks a different
// project (saved id stale), the reload below corrects it; a wrong-project
// fetch is discarded by the chats watcher (loadChats swaps only matching
// rows — same contract as a superseded chat switch).
onMounted(async () => {
  chat.loadAgents();
  chat.loadModelCatalog();
  const savedProjectId = chat.meta?.projectId;
  const projLoad = chat.loadProjects();
  chat.loadChats();
  await projLoad;
});
</script>

<template>
  <!-- ConfirmDialog host: every panel's useConfirm() resolves against this
       mounted instance — it MUST stay inside the sidebar component. -->
  <ConfirmDialog class="aj-confirm" :pt="dialogPt" />

  <!-- Desktop: clipping column, width animates; the fixed-width layers
       cross-fade inside it so content never squishes. -->
  <aside v-if="!isMobile" class="ws-sidebar" :class="open ? 'is-open' : 'is-collapsed'">
    <!-- collapsed rail layer (cross-fades during the width animation) -->
    <div class="sb-rail" :class="open ? 'is-hidden' : 'is-shown'" aria-hidden="false">
      <!-- Brand block -->
      <a href="/" class="sb-brand" aria-label="Ajelix home">
        <img src="../assets/ajelix-logo-icon.png" alt="Ajelix" class="sb-brand-img" />
      </a>
      <!-- PROJECT group: the only primary tile — identity, not content -->
      <button type="button" class="sb-tile sb-tile--project ws-press"
              :aria-label="'Project — ' + (activeProject?.name || 'workspace')"
              :title="activeProject?.name || 'Project'"
              @click="open = true">
        {{ (activeProject?.name || 'P').charAt(0).toUpperCase() }}
      </button>
      <button type="button" class="sb-tile sb-tile--action ws-press" aria-label="New session" title="New session"
              @click="onNewChat(); open = true">
        <WsIcon name="plus" :size="14" />
      </button>
      <!-- CHATS group: neutral tiles — hierarchy vs the project tile via
           color, not size; badges mirror the expanded rows -->
      <div class="sb-rail-chats" role="list" aria-label="Chats">
        <button v-for="c in railChats" :key="chatIdOf(c)" type="button"
                class="sb-tile sb-tile--chat ws-press"
                :class="{ 'is-active': isActive(c) }"
                :aria-label="chatTitle(c)"
                :title="chatTitle(c)"
                @click="openChat(c)">
          {{ railInitial(c) }}
          <!-- starred: badge TOP-LEFT (the running spinner owns top-right —
               two states never collide) -->
          <span v-if="isStarred(c)" class="sb-badge sb-badge--tl"><WsIcon name="star" :size="12" class="sb-star" /></span>
          <!-- Attention wins over the running spinner (a question-blocked
               run is still Running) -->
          <span v-if="needsAttention(c)" class="sb-badge sb-badge--tr sb-badge--wide"><WsIcon name="comment" :size="12" class="sb-attention" /></span>
          <span v-else-if="isRunning(c)" class="sb-badge sb-badge--tr"><UiSpinner :size="12" /></span>
        </button>
      </div>
    </div>

    <!-- expanded layer -->
    <div class="sb-expanded" :class="open ? 'is-shown' : 'is-hidden'">
      <div class="sb-expanded-inner">
        <div class="sb-head">
          <a href="/" class="sb-lockup" aria-label="Ajelix home">
            <!-- Two variants, chosen by CSS: the lockup PNG carries dark navy
                 text, which vanishes on the dark sidebar (user-reported). A
                 second <img> is cheaper and more reliable than a JS theme
                 watcher, and it cannot flash the wrong logo on first paint. -->
            <img src="../assets/ajelix-lockup.png" alt="Ajelix" class="sb-lockup-img sb-lockup-light" />
            <img src="../assets/ajelix-lockup-dark.png" alt="Ajelix" class="sb-lockup-img sb-lockup-dark" aria-hidden="true" />
          </a>
          <!-- Adding a FOLDER is a panel-level action with two intents:
               open an existing repository (the common case for a coding tool)
               or create a new one. A single dialog-only button hid the first,
               and asked for name/colour before you could just open a repo. -->
          <WsMenu align="right">
            <template #trigger="{ toggle: tgl, open: mo }">
              <button type="button" class="sb-collapse ws-press" title="Add project"
                      aria-label="Add project" :aria-expanded="mo" @click="tgl">
                <WsIcon name="folder-open" :size="14" />
              </button>
            </template>
            <template #default="{ close }">
              <WsMenuItem icon="folder" @click="close(); openExistingFolder()">Open folder…</WsMenuItem>
              <WsMenuItem icon="plus" @click="close(); openCreateDialog()">New project…</WsMenuItem>
            </template>
          </WsMenu>
          <button type="button" class="sb-collapse ws-press" title="Collapse (Ctrl+B)" aria-label="Collapse sidebar"
                  @click="open = false">
            <WsIcon name="sidebar" :size="14" />
          </button>
        </div>

        <div class="sb-hairline" aria-hidden="true"></div>

        <div class="sb-body">
          <!-- Mockup .sidebar-search: borderless input row between hairlines -->
          <div class="sb-search">
            <WsIcon name="search" :size="14" class="sb-search-ico" />
            <input v-model="search" type="text" :id="searchInputId" aria-label="Search chats" placeholder="Search chats"
                   class="ws-search" />
          </div>

          <div class="sb-list ws-scroll-thin">
            <!-- Slow-refresh (stale-while-revalidate): a pinned 2px hairline
                 rides the list top — the list NEVER blinks or shifts; fast
                 local loads never reach the 300ms gate. -->
            <div class="aj-hairline-slot sb-swr" aria-hidden="true">
              <div v-if="chatsLoading" class="aj-hairline indeterminate"></div>
            </div>

            <!-- First paint with nothing to show AND loading takes >300ms:
                 ghost rows shaped like the real anatomy, staggered pulse. -->
            <div v-if="showGhostRows && filteredChats.length === 0" class="sb-ghosts" aria-hidden="true">
              <div v-for="n in 6" :key="'ghost' + n" class="chat-ghost" :style="{ '--i': n }">
                <span class="chat-ghost-dot"></span>
                <span class="chat-ghost-title"></span>
                <span class="chat-ghost-time"></span>
              </div>
            </div>
            <!-- Load failure is distinguishable from 'no chats': error strip + retry -->
            <div v-else-if="chatsError" class="sb-error">
              <p class="sb-error-text">{{ chatsError }}</p>
              <button type="button" @click="chat.loadChats()" class="sb-retry ws-press">Retry</button>
            </div>
            <WsPanelEmpty v-else-if="filteredChats.length === 0" icon="comments"
                          label="No sessions yet" hint="Start a new session to begin" />

            <template v-else v-for="node in projectTree" :key="node.project.id">
              <!-- Project header: the FOLDER. Collapsible, with the live-run
                   count so a run in a collapsed repo is still visible. -->
              <div class="sb-tree-head" :class="{ 'is-active-project': node.isActive }">
                <button type="button" class="sb-tree-toggle ws-press"
                        :aria-expanded="!collapsedProjects.has(node.project.id)"
                        :aria-label="node.project.name + ' sessions'"
                        @click="toggleProject(node.project.id)">
                  <WsIcon :name="collapsedProjects.has(node.project.id) ? 'chevron-right' : 'chevron-down'"
                          :size="11" class="sb-tree-chev" />
                  <WsIcon :name="collapsedProjects.has(node.project.id) ? 'folder' : 'folder-open'"
                          :size="13" class="sb-tree-folder" />
                  <span class="sb-tree-labels">
                    <span class="sb-tree-name ws-truncate" :class="{ 'is-missing': node.project.missing }">{{ node.project.name }}</span>
                    <span v-if="node.project.path" class="sb-tree-path ws-truncate"
                          :title="node.project.path">{{ displayPath(node.project.path) }}</span>
                  </span>
                  <span v-if="node.chats.filter(isRunning).length" class="sb-tree-live"
                        :title="node.chats.filter(isRunning).length + ' running'">
                    <UiSpinner :size="11" />
                  </span>
                </button>
                <button v-if="!node.project.missing" type="button" class="sb-row-menu ws-press sb-tree-add"
                        :aria-label="'New session in ' + node.project.name"
                        :title="'New session in ' + (node.project.path || node.project.name)"
                        @click.stop="newSessionIn(node.project)">
                  <WsIcon name="plus" :size="13" />
                </button>
                <button v-if="!node.project.missing" type="button" class="sb-row-menu ws-press"
                        :aria-label="'Project options: ' + node.project.name"
                        :title="node.project.path || node.project.name"
                        @click="openEditDialog(node.project)">
                  <WsIcon name="ellipsis-v" :size="13" />
                </button>
              </div>
              <div v-show="!collapsedProjects.has(node.project.id)" class="sb-group sb-group--tree">
                <div v-for="c in node.chats" :key="chatIdOf(c)"
                     class="chat-row"
                     :class="{ 'is-active': isActive(c) }"
                     role="button" tabindex="0"
                     :aria-pressed="isActive(c)"
                     @click="editingId !== chatIdOf(c) && openChat(c)"
                     @keydown.enter="openChat(c)"
                     @keydown.space.prevent="openChat(c)"
                     @contextmenu="onChatContextMenu(c, $event)">
                  <WsIcon v-if="isStarred(c)" name="star" :size="12" class="sb-row-star" />
                  <template v-if="editingId === chatIdOf(c)">
                    <input v-model="editTopic" v-focus class="sb-rename" aria-label="Rename chat"
                           @keydown.enter="saveRename(c)"
                           @keydown.escape="cancelRename"
                           @keydown.space.stop
                           @blur="saveRename(c)" />
                  </template>
                  <span v-else class="sb-row-title ws-truncate">{{ chatTitle(c) }}</span>
                  <!-- Attention > running > todos: a question-blocked run is
                       still Running server-side, so the question badge must
                       WIN over the spinner or it would never show. -->
                  <span v-if="needsAttention(c)" class="sb-state" role="status"
                        :aria-label="'Agent needs your answer in ' + chatTitle(c)"
                        :title="'Agent is waiting for your answer — ' + chatTitle(c)">
                    <span class="sb-ping">
                      <WsIcon name="comment" :size="14" class="sb-attention" />
                    </span>
                  </span>
                  <span v-else-if="isRunning(c)" class="sb-state" role="status"
                        :aria-label="'Agent working in ' + chatTitle(c)"
                        :title="'Agent working — ' + chatTitle(c)">
                    <UiSpinner :size="12" />
                  </span>
                  <!-- Pending todos (durable): the agent left open work in this
                       chat — a badge that CALLS from the list. Count on hover. -->
                  <span v-else-if="pendingTodosOf(c) > 0" class="sb-todos" role="status"
                        :aria-label="pendingTodosOf(c) + ' pending tasks in ' + chatTitle(c)"
                        :title="pendingTodosOf(c) + ' pending task(s) — open to continue'">
                    {{ pendingTodosOf(c) }}
                  </span>
                  <span class="chat-menu-wrap">
                    <WsMenu :open="rowMenuChat === c && rowMenuOpen" align="right"
                            @update:open="v => { if (v) { rowMenuChat = c; rowMenuOpen = true; } else if (rowMenuChat === c) { rowMenuOpen = false; } }">
                      <template #trigger="{ toggle: tgl, open: mo }">
                        <button type="button" class="sb-row-menu ws-press" aria-haspopup="menu"
                                aria-label="Chat options" :aria-expanded="mo"
                                @click.stop="tgl">
                          <WsIcon name="ellipsis-v" :size="14" />
                        </button>
                      </template>
                      <template #default="{ close }">
                        <WsMenuItem icon="pen-to-square" @click="rename(rowMenuChat); close()">Rename</WsMenuItem>
                        <WsMenuItem icon="star" @click="star(rowMenuChat); close()">{{ rowMenuChat && isStarred(rowMenuChat) ? 'Unstar' : 'Star' }}</WsMenuItem>
                        <WsMenuDivider />
                        <WsMenuItem icon="file-export" @click="exportMarkdown(rowMenuChat)">Export as Markdown</WsMenuItem>
                        <WsMenuDivider />
                        <WsMenuItem icon="trash" class="sb-menu-danger" @click="remove(rowMenuChat)">Delete</WsMenuItem>
                      </template>
                    </WsMenu>
                  </span>
                </div>
              </div>
            </template>
          </div>
        </div>
      </div>
    </div>
  </aside>

  <!-- MOBILE: fixed overlay drawer; collapsed = fully hidden (the TopNav
       burger summons it). transform-based (300ms expo-out), not width. -->
  <aside v-else class="ws-drawer" :class="{ 'is-open': open }" :aria-hidden="!open ? 'true' : undefined">
    <div class="sb-drawer-inner">
      <div class="sb-head">
        <a href="/" class="sb-lockup" aria-label="Ajelix home">
          <!-- same theme-swapped pair as the expanded rail above -->
          <img src="../assets/ajelix-lockup.png" alt="Ajelix" class="sb-lockup-img sb-lockup-light" />
          <img src="../assets/ajelix-lockup-dark.png" alt="Ajelix" class="sb-lockup-img sb-lockup-dark" aria-hidden="true" />
        </a>
        <WsMenu align="right">
          <template #trigger="{ toggle: tgl, open: mo }">
            <button type="button" class="sb-collapse ws-press" title="Add project"
                    aria-label="Add project" :aria-expanded="mo" @click="tgl">
              <WsIcon name="folder-open" :size="14" />
            </button>
          </template>
          <template #default="{ close }">
            <WsMenuItem icon="folder" @click="close(); openExistingFolder()">Open folder…</WsMenuItem>
            <WsMenuItem icon="plus" @click="close(); openCreateDialog()">New project…</WsMenuItem>
          </template>
        </WsMenu>
        <button type="button" class="sb-collapse ws-press" title="Close" aria-label="Close sidebar"
                @click="open = false">
          <WsIcon name="times" :size="14" />
        </button>
      </div>

      <div class="sb-hairline" aria-hidden="true"></div>

      <div class="sb-body">
        <div class="sb-search">
          <WsIcon name="search" :size="14" class="sb-search-ico" />
          <input v-model="search" type="text" aria-label="Search chats" placeholder="Search chats" class="ws-search" />
        </div>

        <div class="sb-list ws-scroll-thin">
          <div class="aj-hairline-slot sb-swr" aria-hidden="true">
            <div v-if="chatsLoading" class="aj-hairline indeterminate"></div>
          </div>

          <div v-if="showGhostRows && filteredChats.length === 0" class="sb-ghosts" aria-hidden="true">
            <div v-for="n in 6" :key="'ghost' + n" class="chat-ghost" :style="{ '--i': n }">
              <span class="chat-ghost-dot"></span>
              <span class="chat-ghost-title"></span>
              <span class="chat-ghost-time"></span>
            </div>
          </div>
          <div v-else-if="chatsError" class="sb-error">
            <p class="sb-error-text">{{ chatsError }}</p>
            <button type="button" @click="chat.loadChats()" class="sb-retry ws-press">Retry</button>
          </div>
          <WsPanelEmpty v-else-if="filteredChats.length === 0" icon="comments"
                        label="No sessions yet" hint="Start a new session to begin" />

          <template v-else v-for="node in projectTree" :key="node.project.id">
            <div class="sb-tree-head">
              <button type="button" class="sb-tree-toggle ws-press"
                      :aria-expanded="!collapsedProjects.has(node.project.id)"
                      @click="toggleProject(node.project.id)">
                <WsIcon :name="collapsedProjects.has(node.project.id) ? 'chevron-right' : 'chevron-down'"
                        :size="11" class="sb-tree-chev" />
                <WsIcon :name="collapsedProjects.has(node.project.id) ? 'folder' : 'folder-open'"
                        :size="13" class="sb-tree-folder" />
                <span class="sb-tree-labels">
                  <span class="sb-tree-name ws-truncate" :class="{ 'is-missing': node.project.missing }">{{ node.project.name }}</span>
                  <span v-if="node.project.path" class="sb-tree-path ws-truncate">{{ displayPath(node.project.path) }}</span>
                </span>
                <span v-if="node.chats.filter(isRunning).length" class="sb-tree-live">
                  <UiSpinner :size="11" />
                </span>
              </button>
              <button v-if="!node.project.missing" type="button" class="sb-row-menu sb-tree-add ws-press"
                      :aria-label="'New session in ' + node.project.name"
                      @click.stop="newSessionIn(node.project)">
                <WsIcon name="plus" :size="13" />
              </button>
            </div>
            <div v-show="!collapsedProjects.has(node.project.id)" class="sb-group sb-group--tree">
              <div v-for="c in node.chats" :key="chatIdOf(c)"
                   class="chat-row chat-row--touch"
                   :class="{ 'is-active': isActive(c) }"
                   role="button" tabindex="0"
                   :aria-pressed="isActive(c)"
                   @click="editingId !== chatIdOf(c) && openChat(c)"
                   @keydown.enter="openChat(c)"
                   @keydown.space.prevent="openChat(c)">
                <WsIcon v-if="isStarred(c)" name="star" :size="12" class="sb-row-star" />
                <template v-if="editingId === chatIdOf(c)">
                  <input v-model="editTopic" v-focus class="sb-rename" aria-label="Rename chat"
                         @keydown.enter="saveRename(c)"
                         @keydown.escape="cancelRename"
                         @keydown.space.stop
                         @blur="saveRename(c)" />
                </template>
                <span v-else class="sb-row-title ws-truncate">{{ chatTitle(c) }}</span>
                <span v-if="needsAttention(c)" class="sb-state" role="status"
                      :aria-label="'Agent needs your answer in ' + chatTitle(c)"
                      :title="'Agent is waiting for your answer — ' + chatTitle(c)">
                  <span class="sb-ping"><WsIcon name="comment" :size="14" class="sb-attention" /></span>
                </span>
                <span v-else-if="isRunning(c)" class="sb-state" role="status"
                      :aria-label="'Agent working in ' + chatTitle(c)"
                      :title="'Agent working — ' + chatTitle(c)">
                  <UiSpinner :size="12" />
                </span>
                <span v-else-if="pick(c, 'pendingTodos') > 0" class="sb-todos" role="status"
                      :aria-label="pick(c, 'pendingTodos') + ' pending tasks in ' + chatTitle(c)"
                      :title="pick(c, 'pendingTodos') + ' pending task(s) — open to continue'">
                  {{ pick(c, 'pendingTodos') }}
                </span>
                <span class="chat-menu-wrap">
                  <WsMenu :open="rowMenuChat === c && rowMenuOpen" align="right"
                          @update:open="v => { if (v) { rowMenuChat = c; rowMenuOpen = true; } else if (rowMenuChat === c) { rowMenuOpen = false; } }">
                    <template #trigger="{ toggle: tgl, open: mo }">
                      <button type="button" class="sb-row-menu ws-press" aria-haspopup="menu"
                              aria-label="Chat options" :aria-expanded="mo"
                              @click.stop="tgl">
                        <WsIcon name="ellipsis-v" :size="14" />
                      </button>
                    </template>
                    <template #default="{ close }">
                      <WsMenuItem icon="pen-to-square" @click="rename(rowMenuChat); close()">Rename</WsMenuItem>
                      <WsMenuItem icon="star" @click="star(rowMenuChat); close()">{{ rowMenuChat && isStarred(rowMenuChat) ? 'Unstar' : 'Star' }}</WsMenuItem>
                      <WsMenuDivider />
                      <WsMenuItem icon="file-export" @click="exportMarkdown(rowMenuChat)">Export as Markdown</WsMenuItem>
                      <WsMenuDivider />
                      <WsMenuItem icon="trash" class="sb-menu-danger" @click="remove(rowMenuChat)">Delete</WsMenuItem>
                    </template>
                  </WsMenu>
                </span>
              </div>
            </div>
          </template>
        </div>
      </div>
    </div>
  </aside>

  <!-- Full project dialog for BOTH create and edit: tile, name, color and
       instructions. Delete only applies to an existing project. -->
  <WsDialog :open="editProjOpen" :title="creatingProject ? 'New project' : 'Project settings'" width="384px"
            :dismissible="!editSaving" @close="editProjOpen = false; editError = ''">
    <div class="dlg-field">
      <label class="ws-microlabel" for="edit-proj-name">Project name</label>
      <div class="dlg-name-row">
        <div class="dlg-tile" :style="{ backgroundColor: projectColors(editProj), color: projectColorDark(editProj) }">
          <span>{{ projectInitial(editProj) }}</span>
        </div>
        <WsInput id="edit-proj-name" v-model="editProj.name" class="dlg-name-input" 
                 placeholder="e.g. Q4 Marketing Campaign" aria-label="Project name" />
      </div>
    </div>
    <!-- A project IS a folder. Creating one asks for it up front; an existing
         project shows its folder read-only (the root is what tools operate in). -->
    <div v-if="creatingProject" class="dlg-field">
      <span class="ws-microlabel">Project folder</span>
      <button type="button" class="dlg-folder ws-press" aria-label="Choose project folder"
              @click="pickProjectFolder">
        <WsIcon name="folder" :size="14" />
        <span class="dlg-folder-path" :class="{ 'is-empty': !editProjPath }">
          {{ editProjPath || 'Choose folder…' }}
        </span>
        <span class="dlg-folder-action">{{ editProjPath ? 'Change' : 'Browse' }}</span>
      </button>
      <p class="dlg-hint">AjelixCode reads and edits files in this folder. Pick an existing project or make a new folder in the picker.</p>
    </div>
    <div v-else class="dlg-field">
      <span class="ws-microlabel">Project folder</span>
      <p class="dlg-folder-static">{{ editProj.path || '—' }}</p>
    </div>
    <div class="dlg-field">
      <span class="ws-microlabel">Color</span>
      <div class="dlg-swatches">
        <button v-for="c in PROJECT_COLORS" :key="c" type="button" @click="editProj.colorHex = c" :title="c"
                class="dlg-swatch ws-press" :class="{ 'is-picked': editProj.colorHex === c }"
                :style="{ backgroundColor: c }" :aria-label="PROJECT_COLOR_NAMES[c] || c" />
      </div>
      <button type="button" @click="editProj.colorHex = null"
              class="dlg-reset ws-press" :class="{ 'is-active': !editProj.colorHex }" aria-label="Reset to default color">
        <WsIcon name="refresh" :size="14" />
        Default color
      </button>
    </div>
    <div class="dlg-field">
      <label class="ws-microlabel" for="edit-proj-context">Instructions <span class="dlg-optional">(optional)</span></label>
      <WsInput id="edit-proj-context" v-model="editProj.context" multiline :rows="5"
               placeholder="Tell the AI about this project — what it's about, preferred tone or language, tech stack or tools you use…"
               aria-label="Project instructions" />
      <p class="dlg-hint">Applied to every chat in this project.</p>
    </div>
    <p v-if="editError" class="dlg-error">{{ editError }}</p>
    <template #footer>
      <button v-if="!creatingProject" type="button" class="dlg-delete ws-press" @click="deleteProject">
        <WsIcon name="trash" :size="14" />
        Delete project
      </button>
      <span class="dlg-footer-spacer"></span>
      <WsButton variant="ghost" size="lg" @click="editProjOpen = false">Cancel</WsButton>
      <WsButton variant="primary" size="lg"
                :disabled="editSaving || !editProj.name.trim() || (creatingProject && !editProjPath)" @click="saveProject">
        <UiSpinner v-if="editSaving" :size="12" inverse />
        {{ editSaving ? (creatingProject ? 'Creating…' : 'Saving…') : (creatingProject ? 'Create project' : 'Save changes') }}
      </WsButton>
    </template>
  </WsDialog>

  <!-- Right-click menu on a chat row. Cursor-anchored, and the primitive
       teleports to body so the sidebar's transform cannot clip it. -->
  <WsContextMenu :open="ctxOpen" :x="ctxX" :y="ctxY" :items="ctxItems"
                 label="Session actions" @select="onCtxSelect" @close="ctxOpen = false" />
</template>

<style scoped>
/* ── Desktop sidebar: clipping column with a width transition ── */
.ws-sidebar {
  /* ── Tree metrics ──────────────────────────────────────────────────────
     Declared on the PANEL ROOT so every descendant inherits them. They used to
     live on .sb-tree-head, where the child group — a SIBLING — could not
     resolve them, so var() fell back to nothing and the indent computed to 0:
     every session sat 54px to the LEFT of its folder name. */
  --tree-pad: 6px;
  --tree-child-x: 54px;    /* measured: where the folder NAME starts, from the list edge */
  position: relative;
  width: var(--ws-sidebar-w); min-width: var(--ws-sidebar-w);
  flex: none;
  overflow: hidden;
  border-right: 1px solid var(--ws-border);
  background: var(--ws-surface);
  transition: width var(--ws-dur-slow) var(--ws-ease-out), min-width var(--ws-dur-slow) var(--ws-ease-out);
  will-change: width, min-width;
}
.ws-sidebar.is-collapsed { width: 52px; min-width: 52px; }

/* collapsed rail layer: fixed width under the expanded layer, cross-fades
   DURING the width animation (display toggles kill the transition) */
.sb-rail, .sb-expanded { position: absolute; inset: 0; width: var(--ws-sidebar-w); }
.sb-rail {
  display: flex; flex-direction: column; align-items: center;
  /* the clip container is 52px when collapsed — the rail layer keeps the
     full 260px width for the cross-fade, so its content must anchor to the
     LEFT edge to stay inside the visible window (centering put every tile
     at x≈130, outside the clip — the rail painted nothing). */
  width: var(--ws-sidebar-w);
  align-items: flex-start;
  padding: 12px 0 12px 6px;
  transition: opacity var(--ws-dur-base) ease;
  z-index: 0;
}
.sb-expanded {
  display: flex; flex-direction: column;
  transition: opacity var(--ws-dur-base) ease;
  z-index: 1;
}
.sb-rail.is-hidden, .sb-expanded.is-hidden { opacity: 0; pointer-events: none; }

/* rail tiles */
/* Brand shares the tiles' 40px box so logo/tiles sit on ONE centerline
   (28px logo left-hugging at x=6 sat 6px off the 40px tile axis). */
.sb-brand { display: grid; place-items: center; width: 40px; height: 40px; flex: none; margin-bottom: 12px; }
.sb-brand-img { width: 28px; height: 28px; object-fit: contain; display: block; }
.sb-tile {
  position: relative;
  width: 40px; height: 40px; border-radius: var(--ws-radius-lg);
  display: grid; place-items: center;
  font-weight: 600; font-size: var(--ws-fs-13);
  border: 0; cursor: pointer; flex-shrink: 0;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.sb-tile--project { background: color-mix(in srgb, var(--ws-primary) 12%, transparent); color: var(--ws-primary-hover); box-shadow: var(--ws-shadow); }
.sb-tile--action { background: none; color: var(--ws-muted); margin-top: 12px; }
.sb-tile--action:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.sb-tile--chat { background: var(--ws-surface-100); color: var(--ws-muted); }
.sb-tile--chat:hover { background: var(--ws-surface-150); color: var(--ws-ink); }
.sb-tile--chat.is-active { background: color-mix(in srgb, var(--ws-primary) 14%, transparent); color: var(--ws-primary-hover); }
.sb-rail-chats {
  margin-top: 12px;
  display: flex; flex-direction: column; align-items: center; gap: 4px;
  flex: 1; min-height: 0;
  overflow-y: auto; overflow-x: hidden;
  padding: 4px 0;
}
.sb-badge {
  position: absolute; top: -4px; width: 12px; height: 12px;
  display: inline-grid; place-items: center;
  border-radius: 999px; background: var(--ws-surface);
  box-shadow: var(--ws-shadow);
}
.sb-badge--tl { left: -4px; }
.sb-badge--tr { right: -4px; }
.sb-badge--wide { width: 14px; height: 14px; }
.sb-star { color: var(--ws-primary); }
.sb-attention { color: var(--ws-primary); }

/* expanded: two-row header (brand + collapse) */
.sb-expanded-inner { display: flex; flex-direction: column; width: 100%; height: 100%; }
.sb-head {
  height: var(--ws-row-h-head);
  display: flex; align-items: center; gap: 6px;
  padding: 0 12px;
  border-bottom: 1px solid var(--ws-border);
  flex: none;
}
.sb-lockup { display: flex; align-items: center; transition: opacity var(--ws-dur-fast) ease; }
.sb-lockup:hover { opacity: .8; }
.sb-lockup-img { height: 28px; width: auto; object-fit: contain; display: block; }
/* Theme swap for the wordmark. The PNG's text is dark navy, so it disappears
   on the dark sidebar; the dark variant carries white text with the same
   violet mark. Both are always in the DOM (no JS theme watcher, no first-paint
   flash) and CSS shows exactly one. */
.sb-lockup-dark { display: none; }
.app-dark .sb-lockup-light { display: none; }
.app-dark .sb-lockup-dark { display: block; }
.sb-collapse {
  margin-left: auto;
  width: 28px; height: 28px;
  display: grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-md);
  background: none; color: var(--ws-muted); cursor: pointer; flex-shrink: 0;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.sb-collapse:hover { background: var(--ws-surface-50); color: var(--ws-ink); }

/* project row: colored tile + name + chevron, menu + settings gear */
/* ── Project tree ────────────────────────────────────────────────────────
   A project is a folder: one collapsible header per folder, its sessions
   nested beneath. Reads as a filesystem, which is what it is. */
/* ONE indent unit governs header, rail and children, so the hover surface and
   the text can never disagree (the old 12px/30px pair left the row background
   starting at a third, unrelated edge). */
.sb-tree-head {
  display: flex; align-items: center; gap: 0;
  margin-top: 4px; padding-right: 4px;
  border-radius: var(--ws-radius-md);
}
/* Active folder = where a composer-started session lands. */
/* The active FOLDER is marked by weight + a left accent, never by a grey fill:
   a fill is the selected-SESSION language, and using it for both made every row
   look selected at once (reported from a screenshot with one project). */
.sb-tree-head.is-active-project .sb-tree-name { color: var(--ws-ink); }
.sb-tree-folder { flex: none; color: var(--ws-muted); align-self: flex-start; margin-top: 2px; }
/* Name over path: the folder NAME identifies, the path locates. One line forced
   them to fight for width and both truncated. */
.sb-tree-labels { display: flex; flex-direction: column; min-width: 0; flex: 1; line-height: 1.25; }
.sb-tree-head.is-active-project .sb-tree-folder { color: var(--ws-primary); }
/* The path leaf disambiguates two checkouts with the same folder name; it is
   secondary, so it truncates before the name ever does. */
.sb-tree-path {
  min-width: 0;
  font-size: var(--ws-fs-10); color: var(--ws-muted);
  font-family: var(--ws-font-mono);
}
.sb-tree-toggle {
  display: flex; align-items: flex-start; gap: 5px; flex: 1; min-width: 0;
  padding: 5px var(--tree-pad); border: 0; background: none; cursor: pointer;
  font-size: var(--ws-fs-12); font-weight: 600; color: var(--ws-ink);
  text-align: left; border-radius: var(--ws-radius-md);
}
.sb-tree-toggle:hover { background: var(--ws-surface-50); }
.sb-tree-chev { flex: none; color: var(--ws-muted); margin-top: 2px; }
.sb-project-tile--sm { width: 16px; height: 16px; font-size: 9px; }
.sb-tree-name { flex: 1; min-width: 0; }
.sb-tree-name.is-missing { color: var(--ws-muted); font-style: italic; }
.sb-tree-live { flex: none; display: inline-flex; color: var(--ws-primary); }
.sb-tree-add { opacity: 0; }
.sb-tree-head:hover .sb-tree-add, .sb-tree-add:focus-visible { opacity: 1; }
/* Sessions hang under their folder. A hairline rail states the parentage —
   whitespace alone read as an unrelated list under a heading.

   The indent is DERIVED, not guessed: a child's text must start at the same x
   as the folder's NAME, which sits after pad + chevron + gap + tile + gap
   (6+11+5+16+5 = 43px). The row itself adds 4px of its own padding, and the
   group is offset by the header's pad, so the indent is 43 - 6 - 4 = 33px.
   Getting this wrong shifted every child LEFT of its folder, which read as a
   sibling list rather than children. */
/* Child rows align with the folder NAME. The offset is stated once, as a
   variable, and both the rail and the text derive from it — hardcoding the two
   separately is what left every child 42px to the LEFT of its folder. */
.sb-group--tree {
  margin-left: var(--tree-pad);
  padding-left: calc(var(--tree-child-x) - var(--tree-pad));
  border-left: 1px solid var(--ws-border);
}
/* The row's own 8px left padding is part of the base .chat-row rule; zero it
   here and let the GROUP own the offset, so the two can never disagree. */
.sb-group--tree > .chat-row { padding-left: 0; }
/* The WsMenu anchor must FILL the row so the project button's flex:1
   reaches the settings gear — a shrink-to-fit anchor left ~31px dead
   space after the gear (the trigger button's flex only applied inside
   the anchor's own inline-flex box). */
.sb-project-row { display: flex; align-items: center; gap: 4px; }
/* :deep — the anchor is WsMenu's own root element and carries only WsMenu's
   scope hash, so the sidebar-scoped selector never matched (rule emitted
   with the wrong data-v attribute; the 31px gap survived). */
.sb-project-row :deep(.ws-menu-anchor) { flex: 1; min-width: 0; display: flex; }
.sb-project-row :deep(.ws-menu-anchor .sb-project) { width: 100%; }
.sb-project {
  flex: 1; min-width: 0;
  display: flex; align-items: center; gap: 10px;
  padding: 4px 8px; height: 40px;
  border: 0; border-radius: var(--ws-radius-lg);
  background: none; cursor: pointer; text-align: left;
  transition: background var(--ws-dur-fast) ease;
}
.sb-project:hover { background: var(--ws-surface-50); }
.sb-project-tile {
  width: 28px; height: 28px; border-radius: var(--ws-radius-md);
  display: grid; place-items: center; flex-shrink: 0;
  font-size: var(--ws-fs-12); font-weight: 700;
}
.sb-project-name { flex: 1; min-width: 0; display: flex; flex-direction: column; line-height: 1.2; }
.sb-project-title { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.sb-project-sub { font-size: var(--ws-fs-12); color: var(--ws-muted); }
.sb-project-chev { color: var(--ws-muted); flex-shrink: 0; }
.sb-project-settings {
  width: 32px; height: 40px;
  display: grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-lg);
  background: none; color: var(--ws-muted); cursor: pointer; flex-shrink: 0;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.sb-project-settings:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.sb-menu-project-tile {
  width: 22px; height: 22px; border-radius: var(--ws-radius-sm);
  display: grid; place-items: center; flex-shrink: 0;
  font-size: var(--ws-fs-11); font-weight: 700;
}
.sb-check { color: var(--ws-primary); }

/* New chat: surface-50 fill, hairline border, darker border on hover
   (accent lives in the composer, not here) */
/* WsButton secondary/lg supplies all chrome; only band-fit lives here.
   Scoped data-v attr won't reach the child button root — use :deep. */
.sb-newchat-ico { color: var(--ws-muted); flex-shrink: 0; }
.sb-hairline { flex: none; height: 1px; margin: 0 12px; background: var(--ws-border); }

.sb-body { display: flex; flex-direction: column; flex: 1; min-height: 0; overflow: hidden; }
/* Mockup .sidebar-search: borderless input row between hairlines */
.sb-search {
  flex: none; display: flex; align-items: center; gap: 8px;
  padding: 10px 16px;
  border-bottom: 1px solid var(--ws-border);
}
.sb-search-ico { color: var(--ws-muted); flex: none; }
/* Mockup .sidebar-search input: bare, inherits, no box */
.ws-search { border: 0; background: none; outline: none; font: inherit; font-size: var(--ws-fs-13); width: 100%; color: var(--ws-ink); padding: 0; }
.ws-search::placeholder { color: var(--ws-muted); }
@media (max-width: 640px) { .ws-search { font-size: var(--ws-fs-16); } } /* iOS zoom invariant */

.sb-list { flex: 1; overflow-y: auto; overflow-x: hidden; padding: 6px 4px 12px; }
.sb-swr { margin: 0 8px; }
.sb-group-label { padding: 8px 8px 2px; }
.sb-group { padding-bottom: 2px; }

/* Chat rows: 120ms bg fade + menu-button reveal (B2C .chat-row semantics).
   Desktop compact (36px, 13px); touch rows grow to 44px via hover:none. */
.chat-row {
  display: flex; align-items: center; gap: 6px;
  padding: 0 8px;
  border-radius: var(--ws-radius-lg);
  cursor: pointer;
  color: var(--ws-muted);
  min-height: var(--ws-row-h);
  position: relative;
  transition: background-color .12s ease, color .12s ease;
}
@media (hover: none) { .chat-row { min-height: 44px; } }
.chat-row:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.chat-row:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; }
/* Selected SESSION: the only filled row in the tree. */
.chat-row.is-active { background: var(--ws-surface-100); color: var(--ws-ink); font-weight: 500; }
.sb-row-star { flex-shrink: 0; color: var(--ws-primary); }
/* Chat titles are the sidebar's PRIMARY scanning content — 14px
   (ChatGPT/Claude parity); touch stays 15px. */
.sb-row-title { padding: 2px 0; flex: 1; min-width: 0; line-height: 1.25; font-size: var(--ws-fs-14); }
.chat-row--touch .sb-row-title { font-size: var(--ws-fs-15); }
/* inline rename: borderless inline field, Space must TYPE (stop propagation
   so the row's space-activator never fires mid-edit) */
.sb-rename {
  flex: 1; min-width: 0; height: 32px;
  padding: 0 8px;
  border: 1px solid var(--ws-primary);
  border-radius: var(--ws-radius-md);
  background: var(--ws-surface);
  color: var(--ws-ink); font-size: var(--ws-fs-13);
  outline: none;
}
.sb-state { display: inline-grid; place-items: center; flex-shrink: 0; width: 14px; height: 14px; }
.sb-ping { position: relative; display: inline-flex; align-items: center; justify-content: center; }
.sb-ping::before {
  content: ''; position: absolute; inset: -2px;
  border-radius: 999px; background: color-mix(in srgb, var(--ws-primary) 20%, transparent);
  animation: sbPing 1.6s cubic-bezier(0, 0, .2, 1) infinite;
}
@keyframes sbPing { 0% { transform: scale(.6); opacity: .8; } 80%, 100% { transform: scale(1.6); opacity: 0; } }
.sb-todos {
  height: 16px; min-width: 16px; padding: 0 4px;
  display: inline-flex; align-items: center; justify-content: center; flex-shrink: 0;
  border-radius: 999px;
  background: color-mix(in srgb, var(--ws-primary) 14%, transparent);
  color: var(--ws-primary-hover);
  font-size: var(--ws-fs-12); font-weight: 600; font-variant-numeric: tabular-nums;
}
.chat-menu-wrap { position: relative; flex-shrink: 0; display: inline-flex; }
.sb-row-menu {
  width: 24px; height: 24px;  /* standard target size; 20px visually swallowed the glyph */
  display: grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-sm);
  background: none; color: var(--ws-muted); cursor: pointer;
  opacity: 0; transition: opacity .12s ease, background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.chat-row:hover .sb-row-menu, .chat-row:focus-within .sb-row-menu, .chat-row.is-active .sb-row-menu { opacity: 1; }
.sb-row-menu:hover { background: var(--ws-surface-150); color: var(--ws-ink); }
.sb-menu-danger { color: var(--ws-error); }

/* ghost rows: dot + title + right-aligned time, staggered ×index pulse */
.sb-ghosts { padding-top: 8px; }
.chat-ghost {
  display: flex; align-items: center; gap: .625rem;
  height: 2.25rem; margin-bottom: .375rem; padding: 0 .5rem; border-radius: .75rem;
  animation: ghostPulse 2.4s ease-in-out calc(var(--i) * .18s) infinite;
}
.chat-ghost-dot { width: .5rem; height: .5rem; border-radius: 999px; background: var(--ws-border); flex-shrink: 0; }
.chat-ghost-title { flex: 1 1 auto; }
.chat-ghost-title::before { content: ''; display: block; height: .5rem; border-radius: 999px; background: var(--ws-surface-100); width: calc(100% - 3.5rem); }
.chat-ghost-time { width: 2.25rem; height: .375rem; border-radius: 999px; background: var(--ws-surface-50); flex-shrink: 0; }

/* error strip + retry */
.sb-error {
  margin: 8px 12px;
  padding: 10px 12px; text-align: center;
  border: 1px solid color-mix(in srgb, var(--ws-error) 18%, transparent);
  border-radius: var(--ws-radius-md);
  background: color-mix(in srgb, var(--ws-error) 5%, transparent);
}
.sb-error-text { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-error); }
.sb-retry {
  margin-top: 6px; height: 28px; padding: 0 12px;
  border-radius: var(--ws-radius-md);
  border: 1px solid var(--ws-border);
  background: var(--ws-surface);
  font-size: var(--ws-fs-12); font-weight: 500; color: var(--ws-muted);
  cursor: pointer; transition: background var(--ws-dur-fast) ease;
}
.sb-retry:hover { background: var(--ws-surface-50); color: var(--ws-ink); }

/* empty state */


/* ── Mobile drawer ── */
.ws-drawer {
  --tree-pad: 6px;
  --tree-child-x: 54px;
  position: fixed; inset-block: 0; left: 0;
  width: min(85vw, var(--ws-sidebar-w));
  z-index: var(--ws-z-sidebar);
  background: var(--ws-surface);
  border-right: 1px solid var(--ws-border);
  box-shadow: var(--ws-shadow-menu);
  transform: translateX(-100%);
  transition: transform var(--ws-dur-slow) var(--ws-ease-out);
  visibility: hidden;
}
.ws-drawer.is-open { transform: none; visibility: visible; }
.sb-drawer-inner { display: flex; flex-direction: column; width: 100%; height: 100%; }
@media (prefers-reduced-motion: reduce) {
  .ws-sidebar, .ws-drawer, .sb-rail, .sb-expanded, .sb-ping::before { transition: none; animation: none; }
  .chat-ghost { animation: none; opacity: .55; }
}
@media (prefers-reduced-motion: reduce) {
  .chat-ghost { animation: none; opacity: .55; }
}

/* ── Dialog body helpers (shared by both WsDialogs in this file) ── */
.dlg-field { display: flex; flex-direction: column; gap: 6px; }
.dlg-field .ws-microlabel { color: var(--ws-muted); }
.dlg-name-row { display: flex; align-items: center; gap: 10px; }
.dlg-folder {
  display: flex; align-items: center; gap: 8px; width: 100%;
  padding: 8px 10px; text-align: left; cursor: pointer;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface-50); color: var(--ws-ink);
  font-size: var(--ws-fs-13);
}
.dlg-folder:hover { background: var(--ws-surface-100); }
.dlg-folder-path {
  flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  font-family: var(--ws-font-mono, ui-monospace, monospace); font-size: var(--ws-fs-12);
}
.dlg-folder-path.is-empty { color: var(--ws-muted); font-family: inherit; }
.dlg-folder-action { flex-shrink: 0; font-size: var(--ws-fs-12); color: var(--ws-primary); font-weight: 500; }
.dlg-folder-static {
  margin: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  font-family: var(--ws-font-mono, ui-monospace, monospace); font-size: var(--ws-fs-12);
  color: var(--ws-muted);
}
.dlg-tile {
  width: 36px; height: 36px; border-radius: var(--ws-radius-md); flex-shrink: 0;
  display: grid; place-items: center; font-size: var(--ws-fs-13); font-weight: 600;
}
.dlg-name-input { flex: 1; }
.dlg-swatches {
  display: grid; grid-template-columns: repeat(8, 24px);
  gap: 6px 8px; width: 100%; max-width: 240px;
}
.dlg-swatch {
  width: 24px; height: 24px; border-radius: var(--ws-radius-md);
  border: 1px solid rgba(0, 0, 0, .05); cursor: pointer; padding: 0;
  transition: transform var(--ws-dur-fast) var(--ws-ease-press), box-shadow var(--ws-dur-fast) ease;
}
.dlg-swatch:hover { transform: scale(1.1); }
.dlg-swatch.is-picked { box-shadow: 0 0 0 2px var(--ws-surface), 0 0 0 4px color-mix(in srgb, var(--ws-ink) 70%, transparent); }
.dlg-reset {
  display: inline-flex; align-items: center; gap: 4px;
  width: max-content; margin-left: -2px;
  border: 0; background: none; padding: 2px 0;
  font-size: var(--ws-fs-12); color: var(--ws-muted); cursor: pointer;
  transition: color var(--ws-dur-fast) ease;
}
.dlg-reset:hover { color: var(--ws-muted); }
.dlg-reset.is-active { color: var(--ws-primary); }
.dlg-optional { font-weight: 500; text-transform: none; letter-spacing: 0; color: var(--ws-muted); }
.dlg-hint { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-muted); }
.dlg-error { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-error); }
.dlg-delete {
  display: inline-flex; align-items: center; gap: 4px;
  border: 0; background: none; padding: 4px 0;
  font-size: var(--ws-fs-12); color: var(--ws-error); cursor: pointer;
  transition: color var(--ws-dur-fast) ease;
}
.dlg-delete:hover { color: color-mix(in srgb, var(--ws-error) 85%, var(--ws-ink)); }
.dlg-footer-spacer { flex: 1; }

@media (hover: none) {
  .sb-newchat.ws-press:active { transform: scale(.985); }
}
</style>
