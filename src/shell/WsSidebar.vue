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
import { ref, computed, inject, watch, onMounted, onBeforeUnmount, useId } from 'vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';
import { pick } from '../utils/format.js';
import { storeToRefs } from 'pinia';
import { useChatStore } from '../stores/chat.js';
import { prettyPathParent } from '../utils/paths.js';
import { topLevelChats, liveSubagentsByParent } from './subagentGroups.js';
import ConfirmDialog from '../ui/WsConfirmDialog.vue';
import { useConfirm } from '../ui/confirm.js';
import { useToast } from '../ui/toast.js';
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
const searchOpen = ref(false);
const searching = ref(false);
const searchInputId = useId();
const isSearching = computed(() => search.value.trim().length > 0);
// Full-content search across ALL projects: queries `/api/chats/all?q=` (topic,
// project name, and message transcripts in Rust) with a 150ms debounce.
// Stale-guard discards out-of-order responses; errors fall back to local title filter.
const serverResults = ref(null);   // null = not searching
let searchTimer = null;
let searchSeq = 0;

function clearSearch() {
  clearTimeout(searchTimer);
  searchSeq++;
  search.value = '';
  serverResults.value = null;
  searching.value = false;
}

function toggleSearch() {
  if (searchOpen.value) {
    searchOpen.value = false;
    clearSearch();
  } else {
    searchOpen.value = true;
  }
}

function onSearchEscape() {
  if (search.value) clearSearch();
  else searchOpen.value = false;
}

watch(search, (q) => {
  clearTimeout(searchTimer);
  const term = q.trim();
  if (!term) {
    searchSeq++;
    serverResults.value = null;
    searching.value = false;
    return;
  }
  const mySeq = ++searchSeq;
  searching.value = true;
  searchTimer = setTimeout(async () => {
    try {
      const rows = await apiFetch(`/api/chats/all?q=${encodeURIComponent(term)}`);
      if (mySeq === searchSeq) serverResults.value = rows;   // stale-guard
    } catch {
      if (mySeq === searchSeq) serverResults.value = null;   // offline → title filter only
    } finally {
      if (mySeq === searchSeq) searching.value = false;
    }
  }, 150);
});
onBeforeUnmount(() => clearTimeout(searchTimer));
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
    // `openChat` is THIS component's helper (it wraps chat.loadHistory with the
    // title normalization). Calling it on the store threw "openChat is not a
    // function" and broke "New session in <project>" for every project.
    await openChat(row);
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

const projectIds = computed(() => projectTree.value.map(g => g.project.id));
const allProjectsCollapsed = computed(() =>
  projectIds.value.length > 0 && projectIds.value.every(id => collapsedProjects.value.has(id)),
);
const allProjectsExpanded = computed(() =>
  projectIds.value.length > 0 && projectIds.value.every(id => !collapsedProjects.value.has(id)),
);

function collapseAllProjects() {
  collapsedProjects.value = new Set(projectIds.value);
}

function expandAllProjects() {
  collapsedProjects.value = new Set();
}

// Auto-expand matching project folders while a search query is active without
// overwriting the user's saved collapsedProjects state.
function isProjectCollapsed(pid) {
  if (isSearching.value) return false;
  return collapsedProjects.value.has(pid);
}

function matchSnippetOf(c) {
  return isSearching.value ? (pick(c, 'matchSnippet') || '') : '';
}

/**
 * TOP-LEVEL sessions only, and running subagents grouped under their parent.
 * Both rules live in ./subagentGroups.js so they are tested as behaviour.
 */
const filteredChats = computed(() =>
  topLevelChats(chat.chats, search.value.trim().toLowerCase(), serverResults.value),
);

// `chat.liveAgents` can be absent (older store, or a test harness): an
// undefined feed must degrade to "no subagents", never crash the sidebar.
const liveSubagents = computed(() => liveSubagentsByParent(chat.liveAgents || []));

/**
 * How many finished subagent sessions hang off each session.
 *
 * Collapsed to a count rather than a row per child: a long session spawns many,
 * and each child is a whole transcript the user rarely opens. The open session
 * is the one place they are listed individually, because that is when you are
 * reading the delegation.
 */
function timestampMs(value) {
  if (!value) return 0;
  if (typeof value === 'number') return Number.isFinite(value) ? value : 0;
  const parsed = Date.parse(String(value));
  return Number.isFinite(parsed) ? parsed : 0;
}

function chatActivityMs(c) {
  return timestampMs(pick(c, 'lastMessageAt') || pick(c, 'updatedAt') || pick(c, 'createdAt'));
}

function projectActivityMs(project, chats) {
  let latest = 0;
  for (const c of chats) {
    const t = chatActivityMs(c);
    if (t > latest) latest = t;
  }
  if (latest > 0) return latest;
  return timestampMs(pick(project, 'updatedAt') || pick(project, 'createdAt'));
}

const projectTree = computed(() => {
  const byProject = new Map();
  for (const c of filteredChats.value) {
    const pid = pick(c, 'projectId') || '';
    if (!byProject.has(pid)) byProject.set(pid, []);
    byProject.get(pid).push(c);
  }
  if (!isSearching.value) {
    for (const list of byProject.values()) {
      list.sort((a, b) => chatActivityMs(b) - chatActivityMs(a));
    }
  }
  const activeId = projectId.value;
  const rows = [];
  // Sort project folders by their latest message date (falling back to the
  // project's own updated/created timestamp when empty), NOT by activeId —
  // pinning the active project made a folder jump from bottom to top the
  // moment you clicked a chat inside it.
  const ordered = projects.value
    .map((p, index) => ({
      project: p,
      index,
      activity: projectActivityMs(p, byProject.get(p.id) || []),
    }))
    .sort((a, b) => (b.activity - a.activity) || (a.index - b.index))
    .map((entry) => entry.project);
  // "Active" only carries information when a choice exists.
  const multi = ordered.length > 1;
  for (const p of ordered) {
    const chats = byProject.get(p.id) || [];
    // While searching, hide empty project folders so only matching projects show.
    if (isSearching.value && chats.length === 0) {
      byProject.delete(p.id);
      continue;
    }
    // A project IS a folder: it exists before it has sessions.
    rows.push({ project: p, chats, isActive: multi && p.id === activeId });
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

// Collapsed rail: mirrors the FULL list (the expanded sidebar's ordering,
// project-first), scrollable — truncating to N was arbitrary: a heavy
// user's 40th chat was invisible in collapsed mode.
const railChats = computed(() => filteredChats.value);
function railInitial(c) { return chatTitle(c).charAt(0).toUpperCase(); }

/**
 * The project's PARENT directory, as a human reads it. The leaf is omitted on
 * purpose: the folder's own name is already the line above, so repeating it
 * ("ajelix-code" over "…/ajelix-code") wasted the width and truncated the
 * only part that adds information — where the folder lives.
 */
function displayPath(path) {
  // Shared helper: strips the Windows verbatim prefix, abbreviates home to ~,
  // normalises separators, and drops the last segment (the row's own title
  // already names it).
  return prettyPathParent(path, chat.homeDir);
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
  const now = Date.now();
  const QUESTION_WINDOW_MS = 5 * 60 * 1000;
  const ids = new Set(
    chat.pendingQuestions
      .filter(q => q.chatId && (!q.windowStart || (now - q.windowStart) < QUESTION_WINDOW_MS))
      .map(q => q.chatId)
  );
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
 * while the sidebar still said 1. Reading live state for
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

/**
 * Open a running subagent's transcript.
 *
 * Same path as a session row: a subagent chat IS a session, so it loads, streams
 * and answers proxy requests through the identical plumbing. Special-casing it
 * would produce a read-only view that drifts from the real one.
 */
function openSubagent(agent) {
  chat.loadHistory(agent.chatId, agent.name);
}

// ── chat-item menu ──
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
const ctxProject = ref(null);
const ctxX = ref(0);
const ctxY = ref(0);
const ctxLabel = computed(() => (ctxProject.value ? 'Project actions' : 'Session actions'));
const ctxItems = computed(() => {
  if (ctxProject.value) {
    return [
      { key: 'revealProject', label: 'Open in Explorer', icon: 'external-link' },
      { key: 'newSession', label: 'New session', icon: 'plus' },
      { key: 'sep1', separator: true },
      { key: 'projectSettings', label: 'Project settings…', icon: 'cog' },
    ];
  }
  return [
    { key: 'rename', label: 'Rename', icon: 'pen-to-square' },
    { key: 'star', label: ctxChat.value && isStarred(ctxChat.value) ? 'Unstar' : 'Star', icon: 'star' },
    { key: 'sep1', separator: true },
    { key: 'export', label: 'Export as Markdown', icon: 'file-export' },
    { key: 'sep2', separator: true },
    { key: 'delete', label: 'Delete', icon: 'trash', danger: true },
  ];
});

function onChatContextMenu(c, e) {
  if (editingId.value === chatIdOf(c)) return;   // mid-rename: leave the input alone
  e.preventDefault();
  e.stopPropagation();
  ctxProject.value = null;
  ctxChat.value = c;
  ctxX.value = e.clientX;
  ctxY.value = e.clientY;
  ctxOpen.value = true;
}

function onProjectContextMenu(p, e) {
  if (!p || p.missing) return;
  e.preventDefault();
  e.stopPropagation();
  ctxChat.value = null;
  ctxProject.value = p;
  ctxX.value = e.clientX;
  ctxY.value = e.clientY;
  ctxOpen.value = true;
}

async function revealProjectFolder(p) {
  if (!p?.id || p.missing) return;
  try {
    await apiFetch(`/api/projects/${p.id}/reveal`, { method: 'POST', body: { path: null } });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({ severity: 'error', summary: 'Could not open folder', detail: e?.message || 'Please try again.', life: 5000 });
    }
  }
}
/**
 * Remove a "Missing project" group.
 *
 * The row is synthetic: its project folder is gone from disk, but the sessions
 * still exist server-side and belong to a project id nothing can resolve. The
 * header carried NO actions at all, so the only way out was to right-click each
 * session and delete it one at a time, then wait for the group to empty.
 * This deletes them together, which is the only sensible meaning of removing
 * a group whose folder is already gone.
 */
function removeMissingProject(node) {
  const ids = node.chats.map(chatIdOf);
  if (!ids.length) return;
  // These chats belong to a project that no longer exists locally. Deleting
  // them is a LOCAL operation: `chat_delete` resolves the chat by project
  // registry or by the chat directory on disk, so it works for orphans too.
  confirmSvc.require({
    header: 'Remove missing project?',
    message: `These ${ids.length} session${ids.length === 1 ? '' : 's'} belong to a project that no longer exists. Delete them? This cannot be undone.`,
    acceptLabel: 'Delete sessions',
    rejectLabel: 'Cancel',
    accept: async () => {
      for (const id of ids) await chat.deleteChat(id);
      await chat.loadChats();
    },
  });
}

function onCtxSelect(item) {
  const p = ctxProject.value;
  const c = ctxChat.value;
  ctxOpen.value = false;
  if (p) {
    if (item.key === 'revealProject') void revealProjectFolder(p);
    else if (item.key === 'newSession') void newSessionIn(p);
    else if (item.key === 'projectSettings') openEditDialog(p);
    return;
  }
  if (!c) return;
  if (item.key === 'rename') rename(c);
  else if (item.key === 'star') star(c);
  else if (item.key === 'export') exportMarkdown(c);
  else if (item.key === 'delete') remove(c);
}
function isStarred(c) { return !!pick(c, 'starred'); }
function star(c) { chat.toggleStar(chatIdOf(c)); }
// Inline rename: the row swaps its title for an input; Enter saves,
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
      const reasoning = typeof t.reasoning === 'string' ? t.reasoning.trim() : '';
      lines.push('**' + who + '**:', '');
      if (t.role === 'assistant' && reasoning) {
        lines.push('<details>', '<summary>Reasoning</summary>', '', reasoning, '', '</details>', '');
      }
      lines.push(body.trim() || (reasoning ? '' : '_(empty)_'), '');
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
    if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Export failed', detail: 'Could not export the chat. Please try again.', life: 3500 });
  }
}

// ── Project switcher (WsMenu) + full create/edit settings dialog ──

function projectInitial(p) {
  const name = p ? p.name : '';
  const c = (name || 'W')[0];
  return /[a-z]/.test(c) ? c.toUpperCase() : c;
}
// ── Project settings dialog (instructions + color, web parity) ──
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

async function uploadIcon(id, bytes) {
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
    if (!(e instanceof ApiUnauthorized)) editError.value = e?.message || 'Could not save the project. Please try again.';
  } finally {
    // FIX over the old file: the old code only reset editSaving on success
    // (finally was missing) — a failed save left the button dead.
    editSaving.value = false;
  }
}

// Delete project: confirms like chat deletion, calls the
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
        // BOTH lists. `loadProjects` does not touch `chats`, so the deleted
        // project's sessions stayed in memory with a projectId nothing resolves
        // — the sidebar groups orphans under a synthetic "Missing project" row,
        // and the user has to delete it a second time. The server already
        // removed those chats; the view just never asked again.
        await chat.loadChats();
      } catch (e) {
        if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Delete failed', detail: 'Could not delete the project. Please try again.', life: 5000 });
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
  const projLoad = chat.loadProjects();
  chat.loadChats();
  await projLoad;
  // Returning to the app must resume a run that died while it was idle (an
  // expired token mid-stream, a dropped socket, a sleeping machine) instead of
  // showing a dead chat until the user reloads the whole app.
  // Guarded: a partial store (tests, or a build where the feature is absent)
  // must not break the sidebar's mount.
  chat.installResumeWatchers?.();
});
</script>

<template>
  <!-- ConfirmDialog host: every panel's useConfirm() resolves against this
       mounted instance — it MUST stay inside the sidebar component. -->
  <ConfirmDialog />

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
                 text, which vanishes on the dark sidebar. A
                 second <img> is cheaper and more reliable than a JS theme
                 watcher, and it cannot flash the wrong logo on first paint. -->
            <img src="../assets/ajelixcode-logo-light-bg.png" alt="AjelixCode" class="sb-lockup-img sb-lockup-light" />
            <img src="../assets/ajelixcode-logo-dark-bg.png" alt="AjelixCode" class="sb-lockup-img sb-lockup-dark" aria-hidden="true" />
          </a>
          <button type="button" class="sb-collapse ws-press" title="Collapse (Ctrl+B)" aria-label="Collapse sidebar"
                  @click="open = false">
            <WsIcon name="sidebar" :size="14" />
          </button>
        </div>

        <div class="sb-hairline" aria-hidden="true"></div>

        <div class="sb-body">
          <!-- Section header for the tree it manages (VS Code Explorer pattern):
               the label on the left, its two actions on the right. The brand
               row above is identity only — an add-folder control beside the app
               mark belonged to nothing. -->
          <div class="sb-section-head">
            <span class="ws-microlabel">Explorer</span>
            <span class="sb-section-tools">
              <button v-if="projectTree.length" type="button" class="sb-section-add ws-press"
                      title="Expand all projects" aria-label="Expand all projects"
                      :disabled="isSearching || allProjectsExpanded"
                      @click="expandAllProjects">
                <WsIcon name="chevrons-up-down" :size="13" />
              </button>
              <button v-if="projectTree.length" type="button" class="sb-section-add ws-press"
                      title="Collapse all projects" aria-label="Collapse all projects"
                      :disabled="isSearching || allProjectsCollapsed"
                      @click="collapseAllProjects">
                <WsIcon name="chevrons-down-up" :size="13" />
              </button>
              <button type="button" class="sb-section-add ws-press" :class="{ 'is-active': searchOpen }"
                      title="Search sessions" aria-label="Search sessions" :aria-expanded="searchOpen"
                      @click="toggleSearch">
                <WsIcon name="search" :size="13" />
              </button>
              <WsMenu align="right">
                <template #trigger="{ toggle: tgl, open: mo }">
                  <button type="button" class="sb-section-add ws-press" title="Add project folder"
                          aria-label="Add project folder" :aria-expanded="mo" @click="tgl">
                    <WsIcon name="plus" :size="14" />
                  </button>
                </template>
                <template #default="{ close }">
                  <WsMenuItem icon="folder" @click="close(); openExistingFolder()">Open folder…</WsMenuItem>
                  <WsMenuItem icon="plus" @click="close(); openCreateDialog()">New project…</WsMenuItem>
                </template>
              </WsMenu>
            </span>
          </div>
          <!-- Search is a TOGGLE: a permanent row for a rarely-used control
               pushed the tree ~100px down in a 260px column. -->
          <div v-if="searchOpen" class="sb-search">
            <UiSpinner v-if="searching" :size="13" class="sb-search-ico" />
            <WsIcon v-else name="search" :size="14" class="sb-search-ico" />
            <input v-model="search" :id="searchInputId" type="text" aria-label="Search sessions"
                   placeholder="Search titles and messages…" class="ws-search" v-focus
                   @keydown.escape.stop="onSearchEscape" />
            <button v-if="search" type="button" class="sb-search-clear ws-press"
                    aria-label="Clear search" title="Clear search (Esc)" @click="clearSearch">
              <WsIcon name="times" :size="12" />
            </button>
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
            <WsPanelEmpty v-else-if="!projectTree.length && isSearching" icon="search"
                          label="No matching sessions" hint="Try a different keyword or press Esc to clear." />
            <!-- Empty means NO PROJECTS: gating on sessions replaced the whole
                 tree, folders included, the moment a project had no chats. -->
            <WsPanelEmpty v-else-if="!projectTree.length" icon="folder"
                          label="No project folders" hint="Add a folder to start working in it." />

            <!-- The project tree reuses the WORKSPACE panel's tree anatomy
                 (shared .aj-tree-* classes in base.css): 34px rows, 8px-prefixed
                 depth indent, rotating chevron, same hover/active fills. Two
                 trees in one app must not look like two different apps. -->
            <template v-else v-for="node in projectTree" :key="node.project.id">
              <div role="treeitem" :aria-expanded="!isProjectCollapsed(node.project.id)"
                   :aria-selected="node.isActive" :aria-level="1" tabindex="0"
                   class="aj-tree-row" :class="{ 'aj-tree-row--active': node.isActive }"
                   :style="{ paddingLeft: '8px' }"
                   @click="toggleProject(node.project.id)"
                   @keydown.enter.prevent="toggleProject(node.project.id)"
                   @keydown.space.prevent="toggleProject(node.project.id)"
                   @contextmenu="onProjectContextMenu(node.project, $event)">
                <svg class="aj-tree-chev" :data-open="String(!isProjectCollapsed(node.project.id))"
                     viewBox="0 0 16 16" width="10" height="10" aria-hidden="true"
                     fill="none" stroke="currentColor" stroke-width="1.6"
                     stroke-linecap="round" stroke-linejoin="round"><path d="M6 3.5l4.5 4.5L6 12.5" /></svg>
                <WsIcon :name="isProjectCollapsed(node.project.id) ? 'folder' : 'folder-open'"
                        :size="14" class="folder-icon" />
                <span class="aj-tree-name" :class="{ 'is-missing': node.project.missing }"
                      :title="node.project.path ? displayPath(node.project.path) : node.project.name">{{ node.project.name }}</span>
                <span v-if="node.chats.filter(isRunning).length" class="sb-tree-live">
                  <UiSpinner :size="11" />
                </span>
                <button v-if="!node.project.missing" type="button" class="aj-tree-kebab sb-tree-kebab"
                        :aria-label="'New session in ' + node.project.name"
                        :title="'New session in ' + node.project.name"
                        @click.stop="newSessionIn(node.project)">
                  <WsIcon name="plus" :size="14" />
                </button>
                <button v-if="!node.project.missing" type="button" class="aj-tree-kebab"
                        :aria-label="'Project options: ' + node.project.name"
                        :title="node.project.path || node.project.name"
                        @click.stop="openEditDialog(node.project)">
                  <svg viewBox="0 0 24 24" width="14" height="14" fill="currentColor" aria-hidden="true"><circle cx="12" cy="5" r="1.6"/><circle cx="12" cy="12" r="1.6"/><circle cx="12" cy="19" r="1.6"/></svg>
                </button>
                <!-- A missing project has no folder to act on, but its orphaned
                     sessions still need a way out; deleting them is the only
                     way to make this group disappear. -->
                <button v-if="node.project.missing" type="button" class="aj-tree-kebab sb-tree-kebab"
                        :aria-label="'Remove missing project ' + node.project.name"
                        title="Remove this group and its sessions"
                        @click.stop="removeMissingProject(node)">
                  <WsIcon name="trash" :size="14" />
                </button>
              </div>

              <template v-if="!isProjectCollapsed(node.project.id)">
                <template v-for="c in node.chats" :key="chatIdOf(c)">
                <div
                     role="treeitem" :aria-selected="isActive(c)" :aria-level="2" tabindex="0"
                     class="aj-tree-row" :class="{ 'aj-tree-row--active': isActive(c), 'sb-tree-row--match': !!matchSnippetOf(c) }"
                     :style="{ paddingLeft: (8 + 16) + 'px' }"
                     @click="editingId !== chatIdOf(c) && openChat(c)"
                     @keydown.enter.prevent="openChat(c)"
                     @keydown.space.prevent="openChat(c)"
                     @contextmenu="onChatContextMenu(c, $event)">
                  <span class="aj-tree-slot"></span>
                  <WsIcon v-if="isStarred(c)" name="star" :size="13" class="sb-row-star" />
                  <WsIcon v-else name="comment" :size="14" class="folder-icon" />
                  <template v-if="editingId === chatIdOf(c)">
                    <input v-model="editTopic" v-focus class="sb-rename" aria-label="Rename session"
                           @keydown.enter="saveRename(c)" @keydown.escape="cancelRename"
                           @keydown.space.stop @blur="saveRename(c)" />
                  </template>
                  <span v-else class="sb-tree-label">
                    <span class="aj-tree-name">{{ chatTitle(c) }}</span>
                    <span v-if="matchSnippetOf(c)" class="sb-match-snippet" :title="matchSnippetOf(c)">{{ matchSnippetOf(c) }}</span>
                  </span>
                  <span v-if="needsAttention(c)" class="sb-state" role="status"
                        :aria-label="'Agent needs your answer in ' + chatTitle(c)">
                    <span class="sb-ping"><WsIcon name="comment" :size="14" class="sb-attention" /></span>
                  </span>
                  <span v-else-if="isRunning(c)" class="sb-state" role="status">
                    <UiSpinner :size="12" />
                  </span>
                  <span v-else-if="pendingTodosOf(c) > 0" class="sb-todos" role="status"
                        :aria-label="pendingTodosOf(c) + ' pending tasks'">{{ pendingTodosOf(c) }}</span>
                  <span class="chat-menu-wrap">
                    <WsMenu :open="rowMenuChat === c && rowMenuOpen" align="right"
                            @update:open="v => { if (v) { rowMenuChat = c; rowMenuOpen = true; } else if (rowMenuChat === c) { rowMenuOpen = false; } }">
                      <template #trigger="{ toggle: tgl, open: mo }">
                        <button type="button" class="aj-tree-kebab" aria-haspopup="menu"
                                aria-label="Session options" :aria-expanded="mo" @click.stop="tgl">
                          <svg viewBox="0 0 24 24" width="14" height="14" fill="currentColor"><circle cx="12" cy="5" r="1.6"/><circle cx="12" cy="12" r="1.6"/><circle cx="12" cy="19" r="1.6"/></svg>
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

                <!-- THIRD LEVEL: subagents RUNNING for this session.
                     Only live ones — a long session spawns many, and finished
                     children are reachable from the parent's transcript while
                     their rows would just accumulate. Nested here (not in the
                     flat list) because a subagent is work INSIDE a session, not
                     a sibling of the user's own sessions. -->
                <div v-if="(liveSubagents.get(chatIdOf(c)) || []).length"
                     class="sb-subagents" role="group" :aria-label="'Running subagents for ' + chatTitle(c)">
                  <div v-for="agent in liveSubagents.get(chatIdOf(c))" :key="agent.name"
                       class="aj-tree-row aj-tree-row--subagent" :aria-level="3" tabindex="0"
                       role="treeitem" :aria-selected="agent.chatId === (chat.chatId || chat.activeChatId)"
                       :class="{ 'aj-tree-row--active': agent.chatId === (chat.chatId || chat.activeChatId) }"
                       :title="'Open ' + agent.name + ' (running ' + Math.round(agent.elapsedSecs) + 's)'"
                       @click="openSubagent(agent)"
                       @keydown.enter.prevent="openSubagent(agent)"
                       @keydown.space.prevent="openSubagent(agent)">
                    <span class="aj-tree-slot"></span>
                    <WsIcon name="sitemap" :size="12" class="sb-subagent-icon" />
                    <span class="aj-tree-name sb-subagent-name">{{ agent.name }}</span>
                    <span class="sb-subagent-meta">{{ Math.round(agent.elapsedSecs) }}s</span>
                    <UiSpinner :size="11" />
                  </div>
                </div>
                </template>
              </template>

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
          <img src="../assets/ajelixcode-logo-light-bg.png" alt="AjelixCode" class="sb-lockup-img sb-lockup-light" />
          <img src="../assets/ajelixcode-logo-dark-bg.png" alt="AjelixCode" class="sb-lockup-img sb-lockup-dark" aria-hidden="true" />
        </a>
        <button type="button" class="sb-collapse ws-press" title="Close" aria-label="Close sidebar"
                @click="open = false">
          <WsIcon name="times" :size="14" />
        </button>
      </div>

      <div class="sb-hairline" aria-hidden="true"></div>

      <div class="sb-body">
        <div class="sb-section-head">
          <span class="ws-microlabel">Explorer</span>
          <span class="sb-section-tools">
            <button v-if="projectTree.length" type="button" class="sb-section-add ws-press"
                    title="Expand all projects" aria-label="Expand all projects"
                    :disabled="isSearching || allProjectsExpanded"
                    @click="expandAllProjects">
              <WsIcon name="chevrons-up-down" :size="13" />
            </button>
            <button v-if="projectTree.length" type="button" class="sb-section-add ws-press"
                    title="Collapse all projects" aria-label="Collapse all projects"
                    :disabled="isSearching || allProjectsCollapsed"
                    @click="collapseAllProjects">
              <WsIcon name="chevrons-down-up" :size="13" />
            </button>
            <button type="button" class="sb-section-add ws-press" :class="{ 'is-active': searchOpen }"
                    title="Search sessions" aria-label="Search sessions" :aria-expanded="searchOpen"
                    @click="toggleSearch">
              <WsIcon name="search" :size="13" />
            </button>
            <WsMenu align="right">
              <template #trigger="{ toggle: tgl, open: mo }">
                <button type="button" class="sb-section-add ws-press" title="Add project folder"
                        aria-label="Add project folder" :aria-expanded="mo" @click="tgl">
                  <WsIcon name="plus" :size="14" />
                </button>
              </template>
              <template #default="{ close }">
                <WsMenuItem icon="folder" @click="close(); openExistingFolder()">Open folder…</WsMenuItem>
                <WsMenuItem icon="plus" @click="close(); openCreateDialog()">New project…</WsMenuItem>
              </template>
            </WsMenu>
          </span>
        </div>
        <div v-if="searchOpen" class="sb-search">
          <UiSpinner v-if="searching" :size="13" class="sb-search-ico" />
          <WsIcon v-else name="search" :size="14" class="sb-search-ico" />
          <input v-model="search" type="text" aria-label="Search sessions" placeholder="Search titles and messages…"
                 class="ws-search" @keydown.escape.stop="onSearchEscape" />
          <button v-if="search" type="button" class="sb-search-clear ws-press"
                  aria-label="Clear search" @click="clearSearch">
            <WsIcon name="times" :size="12" />
          </button>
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
          <WsPanelEmpty v-else-if="!projectTree.length && isSearching" icon="search"
                        label="No matching sessions" hint="Try a different keyword or clear search." />
          <WsPanelEmpty v-else-if="!projectTree.length" icon="folder"
                        label="No project folders" hint="Add a folder to start working in it." />

          <!-- Same shared tree anatomy as the desktop tree and the Workspace
               panel: one row per item, 8px-prefixed depth indent. -->
          <template v-else v-for="node in projectTree" :key="node.project.id">
            <div role="treeitem" :aria-expanded="!isProjectCollapsed(node.project.id)"
                 :aria-selected="node.isActive" :aria-level="1" tabindex="0"
                 class="aj-tree-row" :class="{ 'aj-tree-row--active': node.isActive }"
                 :style="{ paddingLeft: '8px' }"
                 @click="toggleProject(node.project.id)">
              <svg class="aj-tree-chev" :data-open="String(!isProjectCollapsed(node.project.id))"
                   viewBox="0 0 16 16" width="10" height="10" aria-hidden="true"
                   fill="none" stroke="currentColor" stroke-width="1.6"
                   stroke-linecap="round" stroke-linejoin="round"><path d="M6 3.5l4.5 4.5L6 12.5" /></svg>
              <WsIcon :name="isProjectCollapsed(node.project.id) ? 'folder' : 'folder-open'" :size="14" class="folder-icon" />
              <span class="aj-tree-name" :class="{ 'is-missing': node.project.missing }">{{ node.project.name }}</span>
              <span v-if="node.chats.filter(isRunning).length" class="sb-tree-live"><UiSpinner :size="11" /></span>
              <button v-if="!node.project.missing" type="button" class="aj-tree-kebab"
                      :aria-label="'New session in ' + node.project.name" @click.stop="newSessionIn(node.project)">
                <WsIcon name="plus" :size="14" />
              </button>
            </div>

            <template v-if="!isProjectCollapsed(node.project.id)">
              <div v-for="c in node.chats" :key="chatIdOf(c)"
                   class="aj-tree-row" :class="{ 'aj-tree-row--active': isActive(c), 'sb-tree-row--match': !!matchSnippetOf(c) }"
                   role="treeitem" :aria-selected="isActive(c)" :aria-level="2" tabindex="0"
                   :style="{ paddingLeft: (8 + 16) + 'px' }"
                   @click="editingId !== chatIdOf(c) && openChat(c)">
                <span class="aj-tree-slot"></span>
                <WsIcon :name="isStarred(c) ? 'star' : 'comment'" :size="14" class="folder-icon" />
                <template v-if="editingId === chatIdOf(c)">
                  <input v-model="editTopic" v-focus class="sb-rename" aria-label="Rename session"
                         @keydown.enter="saveRename(c)" @keydown.escape="cancelRename"
                         @keydown.space.stop @blur="saveRename(c)" />
                </template>
                <span v-else class="sb-tree-label">
                  <span class="aj-tree-name">{{ chatTitle(c) }}</span>
                  <span v-if="matchSnippetOf(c)" class="sb-match-snippet" :title="matchSnippetOf(c)">{{ matchSnippetOf(c) }}</span>
                </span>
                <span v-if="needsAttention(c)" class="sb-state"><WsIcon name="comment" :size="14" class="sb-attention" /></span>
                <span v-else-if="isRunning(c)" class="sb-state"><UiSpinner :size="12" /></span>
                <span v-else-if="pendingTodosOf(c) > 0" class="sb-todos">{{ pendingTodosOf(c) }}</span>
              </div>
            </template>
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

  <!-- Right-click menu on a chat or project row. Cursor-anchored, and the
       primitive teleports to body so the sidebar's transform cannot clip it. -->
  <WsContextMenu :open="ctxOpen" :x="ctxX" :y="ctxY" :items="ctxItems"
                 :label="ctxLabel" @select="onCtxSelect" @close="ctxOpen = false" />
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
   The row anatomy lives in base.css as shared `.aj-tree-*` classes, used by
   BOTH this tree and the Workspace file tree. Nothing tree-specific belongs
   here beyond the live-run spinner. */
.sb-tree-live { flex: none; display: inline-flex; color: var(--ws-primary); }
.sb-tree-name.is-missing { color: var(--ws-muted); font-style: italic; }
.aj-tree-name.is-missing { color: var(--ws-muted); font-style: italic; }

/* The WsMenu anchor must FILL the row so the project button's flex:1
   reaches the settings gear — a shrink-to-fit anchor left ~31px dead
   space after the gear (the trigger button's flex only applied inside
   the anchor's own inline-flex box). */
.sb-subagents { display: flex; flex-direction: column; }
.aj-tree-row--subagent {
  padding-left: 40px; gap: 6px; cursor: pointer;
  font-size: var(--ws-fs-12);
}
.aj-tree-row--subagent:hover .sb-subagent-name,
.aj-tree-row--subagent:hover .sb-subagent-meta { color: var(--ws-ink); }
.sb-subagent-icon { color: var(--ws-muted); flex-shrink: 0; }
.sb-subagent-name {
  flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  color: var(--ws-muted);
}
.sb-subagent-meta {
  font-size: var(--ws-fs-11); color: var(--ws-muted); font-variant-numeric: tabular-nums;
}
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
/* Section header: quiet uppercase label + its actions, the pattern every IDE
   file tree uses. */
.sb-section-head {
  display: flex; align-items: center; justify-content: space-between;
  padding: 4px 12px 2px; flex: none;
}
.sb-section-head .ws-microlabel { color: var(--ws-muted); }
.sb-section-tools { display: inline-flex; align-items: center; gap: 2px; }
.sb-section-add {
  width: 22px; height: 22px; min-height: 0;
  border: 0; border-radius: var(--ws-radius-md);
  background: none; color: var(--ws-muted);
  display: inline-grid; place-items: center; cursor: pointer;
}
.sb-section-add:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.sb-section-add.is-active { background: var(--ws-surface-100); color: var(--ws-primary); }
.sb-section-add:disabled { opacity: 0.35; cursor: default; pointer-events: none; }
/* Mockup .sidebar-search: borderless input row between hairlines */
.sb-search {
  flex: none; display: flex; align-items: center; gap: 8px;
  padding: 10px 12px 10px 16px;
  border-bottom: 1px solid var(--ws-border);
}
.sb-search-ico { color: var(--ws-muted); flex: none; }
.sb-search-clear {
  width: 20px; height: 20px; flex: none;
  display: inline-grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-sm);
  background: none; color: var(--ws-muted); cursor: pointer;
}
.sb-search-clear:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.sb-tree-row--match { height: auto; min-height: 34px; padding-top: 5px; padding-bottom: 5px; align-items: flex-start; }
.sb-tree-row--match .folder-icon, .sb-tree-row--match .sb-row-star { margin-top: 2px; }
.sb-tree-label { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 1px; }
.sb-match-snippet {
  font-size: var(--ws-fs-11); line-height: 1.3; color: var(--ws-muted);
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
/* Mockup .sidebar-search input: bare, inherits, no box */
.ws-search { border: 0; background: none; outline: none; font: inherit; font-size: var(--ws-fs-13); width: 100%; color: var(--ws-ink); padding: 0; }
.ws-search::placeholder { color: var(--ws-muted); }
@media (max-width: 640px) { .ws-search { font-size: var(--ws-fs-16); } } /* iOS zoom invariant */

.sb-list { flex: 1; overflow-y: auto; overflow-x: hidden; padding: 6px 4px 12px; }
.sb-swr { margin: 0 8px; }
.sb-group-label { padding: 8px 8px 2px; }
.sb-group { padding-bottom: 2px; }

/* Chat rows: 120ms bg fade + menu-button reveal.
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
   touch stays 15px. */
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
