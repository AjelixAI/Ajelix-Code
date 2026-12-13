<!--
  ChangesPanel — the project's git working tree, read-only.

  Scope: this RENDERS what git already knows about the folder the user
  picked. It does not stage, commit, or branch — those change the user's
  repository, and a wrong click there is unrecoverable. Diff viewing is
  delegated to FilePreview's existing history/diff drawer.

  A folder with no repository is a perfectly good project, so "not a
  repository" is a quiet empty state, never an error.
-->
<script setup>
import { ref, computed, watch, onMounted, onBeforeUnmount } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { api, apiText, ApiUnauthorized } from '../utils/api.js';
import WsPanel from '../panels/WsPanel.vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';
import { WsIcon, WsMenu, WsMenuItem } from '../ui/index.js';
import { diffLines } from '../utils/diff.js';

const open = defineModel('open', { type: Boolean, default: true });
// Panel contract: the shell forwards @preview/@editai to every dock panel
// (a dynamic <component> drops unbound events).
defineEmits(['preview', 'editai']);

const chat = useChatStore();

const status = ref(null);          // GitStatus | null
const loading = ref(false);
const error = ref('');
const switching = ref(false);
// Branch awaiting a second click because the working tree is dirty.
const confirmSwitch = ref('');
// Checkpoint turn awaiting a second click before restoring files.
const confirmRewind = ref('');
const rewinding = ref(false);
// Per-path expanded diff text. A Map keeps the panel cheap: a repo with 200
// changed files must not fetch 200 diffs on open.
const diffs = ref(new Map());
const expanded = ref(new Set());
// Paths whose diff is still in flight. Without this the row renders before
// the text exists, and the "no textual changes" empty state flashes — which
// reads as "this file has no diff" (reported).
const diffLoading = ref(new Set());

const projectId = computed(() => chat.activeProject?.id || '');

const changes = computed(() => status.value?.changes || []);

/** Git UIs group by what the user can DO next, not by file order. Conflicts
 *  first (blocking), then staged (ready to commit), then working-tree edits,
 *  then untracked. A file can appear in both staged and changes — that is
 *  git's own semantics (partially staged), not a duplicate bug. */
const groups = computed(() => {
  const list = changes.value;
  const pick = (pred) => list.filter(pred);
  return [
    { key: 'conflict', label: 'Conflicts', rows: pick(c => c.conflicted) },
    { key: 'staged', label: 'Staged', rows: pick(c => c.staged && !c.conflicted) },
    { key: 'changed', label: 'Changes', rows: pick(c => c.unstaged && !c.conflicted && !c.untracked) },
    { key: 'untracked', label: 'Untracked', rows: pick(c => c.untracked) },
  ].filter(g => g.rows.length);
});
const stagedCount = computed(() => changes.value.filter(c => c.staged).length);
const unstagedCount = computed(() => changes.value.filter(c => c.unstaged || c.untracked || c.conflicted).length);

/** One character per row, matching git's own column semantics. */
function badge(c) {
  if (c.conflicted) return '!';
  if (c.untracked) return 'U';
  if (c.staged && c.unstaged) return 'M';
  if (c.staged) return 'S';
  return 'M';
}
function badgeTitle(c) {
  if (c.conflicted) return 'Conflict';
  if (c.untracked) return 'Untracked';
  if (c.staged && c.unstaged) return 'Staged and modified';
  if (c.staged) return 'Staged';
  return 'Modified';
}

async function load() {
  confirmSwitch.value = '';
  confirmRewind.value = '';
  const pid = projectId.value;
  if (!pid) { status.value = null; return; }
  loading.value = true;
  error.value = '';
  try {
    status.value = await api(`/api/projects/${pid}/git/status`);
    if (chat.chatId) void chat.loadCheckpoints(chat.chatId);
    // Drop cached diffs for paths that are no longer changed, so a reverted
    // file does not keep showing a stale diff.
    const live = new Set(changes.value.map(c => c.path));
    for (const key of [...diffs.value.keys()]) if (!live.has(key)) diffs.value.delete(key);
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) error.value = e?.message || 'Could not read git status.';
    status.value = null;
  } finally {
    loading.value = false;
  }
}

function formatCheckpointTime(unixSec) {
  if (!unixSec) return '';
  const d = new Date(Number(unixSec) * 1000);
  if (Number.isNaN(d.getTime())) return '';
  return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

async function rewindCheckpoint(turnId) {
  if (!turnId || rewinding.value) return;
  if (confirmRewind.value !== turnId) {
    confirmRewind.value = turnId;
    return;
  }
  confirmRewind.value = '';
  rewinding.value = true;
  try {
    await chat.rewindToCheckpoint(turnId);
    expanded.value = new Set();
    diffs.value = new Map();
    await load();
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      error.value = e?.message || 'Could not rewind to checkpoint.';
    }
  } finally {
    rewinding.value = false;
  }
}

/**
 * Switch branches.
 *
 * Uncommitted work is the risk, so the panel does not silently switch under a
 * dirty tree: it asks once, inline. git itself still judges the hard cases
 * (it refuses when the switch would clobber local edits) and its message is
 * surfaced verbatim rather than second-guessed.
 */
async function switchBranch(branch) {
  if (branch === status.value?.branch || switching.value) return;
  if (changes.value.length && !confirmSwitch.value) {
    // First click on a dirty tree arms the confirmation; the same row must be
    // clicked again. No modal: a reversible action does not deserve one.
    confirmSwitch.value = branch;
    return;
  }
  confirmSwitch.value = '';
  switching.value = true;
  try {
    await api(`/api/projects/${projectId.value}/git/switch`, { method: 'POST', body: { branch } });
    expanded.value = new Set();
    diffs.value = new Map();
    await load();
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      error.value = e?.message || `Could not switch to ${branch}.`;
    }
  } finally {
    switching.value = false;
  }
}

async function toggleDiff(change) {
  const path = change.path;
  if (expanded.value.has(path)) {
    expanded.value.delete(path);
    expanded.value = new Set(expanded.value);   // trigger reactivity
    return;
  }
  expanded.value = new Set(expanded.value).add(path);
  if (diffs.value.has(path) || diffLoading.value.has(path)) return;
  diffLoading.value = new Set(diffLoading.value).add(path);
  try {
    const pid = projectId.value;
    // apiText, not api: a diff is never JSON, and api() would parse it away.
    const text = await apiText(`/api/projects/${pid}/git/diff?path=${encodeURIComponent(path)}`);
    diffs.value.set(path, text || '');
    diffs.value = new Map(diffs.value);
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      diffs.value.set(path, `Could not load the diff: ${e?.message || 'unknown error'}`);
      diffs.value = new Map(diffs.value);
    }
  } finally {
    const next = new Set(diffLoading.value);
    next.delete(path);
    diffLoading.value = next;
  }
}


watch(projectId, load);
watch(() => chat.chatId, (id) => {
  confirmRewind.value = '';
  if (open.value && id) void chat.loadCheckpoints(id);
});
// The panel may be docked before a project resolves (boot, or a switch), and
// a docked panel is re-mounted on demand — both paths must fetch.
watch(open, (isOpen) => { if (isOpen) load(); });
// The agent edits files while the panel is open, and `git status` changes as a
// result. This listened for `product-changed`, which NOTHING dispatches — so the
// panel only refreshed when it was re-opened, and a run that created a repo
// (or `.git`) showed an empty Changes tab until the user reloaded the app.
// `aj:workspace-changed` is the bus the store actually fires: on every tool
// write (debounced) and at run end.
onMounted(() => {
  load();
  window.addEventListener('aj:workspace-changed', onProductChanged);
});
function onProductChanged() {
  load();
}
onBeforeUnmount(() => window.removeEventListener('aj:workspace-changed', onProductChanged));
</script>

<template>
  <WsPanel v-model:open="open" panel-id="changes" title="Changes"
           :count="status?.isRepository && changes.length ? String(changes.length) : ''"
           :busy="loading" :error="error" :no-search="true"
           tab-label="Changes panel" @retry="load">
    <template #actions>
      <button type="button" class="changes-refresh" title="Refresh" aria-label="Refresh git status"
              @click="load">
        <WsIcon name="refresh" :size="13" />
      </button>
    </template>

    <!-- No project: the panel has nothing to inspect. Say so instead of
         rendering an empty body (which read as "broken"). -->
    <div v-if="!projectId" class="changes-note">
      <WsPanelEmpty icon="folder" label="No project folder"
                    hint="Open a project folder first — git changes belong to the folder the agent works in." />
    </div>

    <!-- Not a repository: quiet, factual, no error styling. -->
    <div v-else-if="status && !status.isRepository" class="changes-note">
      <WsPanelEmpty icon="folder" label="Not a git repository"
                    hint="This project folder has no .git — nothing to track. The agent still reads and edits files here." />
    </div>

    <div v-else-if="status" class="changes-body">
      <div class="changes-head">
        <!-- Branch: a menu, because switching is the obvious next action and
             hiding it behind a settings page is worse. Detached HEAD is called
             out rather than shown as a fake branch name. -->
        <WsMenu v-if="status.branches.length" align="left">
          <template #trigger="{ toggle: tgl, open: mo }">
            <button type="button" class="changes-branch ws-press" :aria-expanded="mo"
                    :title="status.detached ? 'Detached HEAD — not on a branch' : `Branch ${status.branch}`"
                    @click="tgl">
              <WsIcon name="history" :size="12" />
              <span class="changes-branch-name">{{ status.detached ? 'detached' : (status.branch || 'no commits yet') }}</span>
              <WsIcon name="chevron-down" :size="10" class="changes-branch-chev" />
            </button>
          </template>
          <template #default="{ close }">
            <WsMenuItem v-for="b in status.branches" :key="b"
                        :disabled="b === status.branch"
                        @click="confirmSwitch === b ? (close(), switchBranch(b)) : switchBranch(b)">
              <span v-if="confirmSwitch === b" class="changes-confirm">Switch with uncommitted changes?</span>
              <span v-else>{{ b }}</span>
              <template #trailing>
                <WsIcon v-if="b === status.branch" name="check" :size="12" />
                <WsIcon v-else-if="confirmSwitch === b" name="exclamation-triangle" :size="12" />
              </template>
            </WsMenuItem>
          </template>
        </WsMenu>
        <span v-else class="changes-branch" :title="status.branch ? `Branch ${status.branch}` : 'No commits yet'">
          <WsIcon name="history" :size="12" />
          {{ status.branch || 'no commits yet' }}
        </span>
        <span class="changes-split">
          <WsMenu v-if="chat.checkpoints.length" align="right">
            <template #trigger="{ toggle: tgl, open: mo }">
              <button type="button" class="changes-rewind ws-press" :aria-expanded="mo"
                      :disabled="rewinding"
                      title="Rewind workspace files to a pre-turn checkpoint"
                      @click="tgl">
                <WsIcon name="undo" :size="11" />
                <span>Rewind ({{ chat.checkpoints.length }})</span>
              </button>
            </template>
            <template #default="{ close }">
              <WsMenuItem v-for="(cp, idx) in chat.checkpoints" :key="cp.turnId"
                          @click="confirmRewind === cp.turnId ? (close(), rewindCheckpoint(cp.turnId)) : rewindCheckpoint(cp.turnId)">
                <span v-if="confirmRewind === cp.turnId" class="changes-confirm">Click again to restore files</span>
                <span v-else>Turn {{ chat.checkpoints.length - idx }} · {{ formatCheckpointTime(cp.createdAt) || cp.turnId.slice(0, 8) }}</span>
                <template #trailing>
                  <WsIcon v-if="confirmRewind === cp.turnId" name="exclamation-triangle" :size="12" />
                </template>
              </WsMenuItem>
            </template>
          </WsMenu>
          <span v-if="stagedCount" class="changes-tag">{{ stagedCount }} staged</span>
          <span v-if="unstagedCount" class="changes-tag">{{ unstagedCount }} changed</span>
          <span v-if="!changes.length" class="changes-clean">Working tree clean</span>
        </span>
      </div>

      <div v-if="changes.length" class="changes-list">
        <section v-for="group in groups" :key="group.key" class="change-group">
          <h2 class="change-group-label">{{ group.label }} <span class="change-group-count">{{ group.rows.length }}</span></h2>
          <ul class="change-group-list">
            <li v-for="c in group.rows" :key="group.key + c.path" class="change-row">
              <button type="button" class="change-main" :aria-expanded="expanded.has(c.path)"
                      @click="toggleDiff(c)">
                <span class="change-badge" :data-kind="badge(c)" :title="badgeTitle(c)">{{ badge(c) }}</span>
                <span class="change-path" :title="c.from ? `${c.from} → ${c.path}` : c.path">
                  <span v-if="c.from" class="change-from">{{ c.from }} → </span>{{ c.path }}
                </span>
                <span v-if="c.added || c.removed" class="change-counts" aria-label="lines changed">
                  <span v-if="c.added" class="change-plus">+{{ c.added }}</span>
                  <span v-if="c.removed" class="change-minus">−{{ c.removed }}</span>
                </span>
                <WsIcon :name="expanded.has(c.path) ? 'chevron-down' : 'chevron-right'" :size="11"
                        class="change-chev" />
              </button>
              <div v-if="expanded.has(c.path)" class="change-diff" aria-label="Diff">
                <p v-if="diffLoading.has(c.path)" class="diff-empty">Loading diff…</p>
                <template v-else>
                  <div v-for="(line, i) in diffLines(diffs.get(c.path))" :key="i"
                       class="diff-line" :data-kind="line.kind">
                    <span class="diff-no">{{ line.oldNo ?? '' }}</span>
                    <span class="diff-no">{{ line.newNo ?? '' }}</span>
                    <span class="diff-sign" aria-hidden="true">{{ line.kind === 'add' ? '+' : line.kind === 'del' ? '−' : '' }}</span>
                    <span class="diff-text">{{ line.text }}</span>
                  </div>
                  <p v-if="!diffLines(diffs.get(c.path)).length" class="diff-empty">
                    No textual changes (binary file, or a mode-only change).
                  </p>
                </template>
              </div>
            </li>
          </ul>
        </section>
      </div>
      <WsPanelEmpty v-else icon="check-circle" label="Nothing changed"
                    hint="The working tree matches the last commit." />
    </div>

    <!-- First load: the panel is open but git has not answered yet. -->
    <div v-else-if="loading" class="changes-note">
      <WsPanelEmpty icon="history" label="Reading git status…" hint="Checking the working tree." />
    </div>

    <!-- Status could not be read (git missing, unreadable folder). -->
    <div v-else class="changes-note">
      <WsPanelEmpty icon="exclamation-triangle" label="Could not read git status"
                    hint="The folder could not be inspected. Retry, or check that git is installed." />
    </div>
  </WsPanel>
</template>

<style scoped>
.changes-refresh {
  width: 24px; height: 24px; border: 0; border-radius: var(--ws-radius-md);
  background: none; color: var(--ws-muted); cursor: pointer;
  display: inline-grid; place-items: center;
}
.changes-refresh:hover { background: var(--ws-surface-50); color: var(--ws-ink); }

.changes-body { display: flex; flex-direction: column; height: 100%; min-height: 0; }

/* Branch + counts band: one hairline row, like the panel's own header. */
.changes-head {
  display: flex; align-items: center; justify-content: space-between; gap: 8px;
  padding: 7px 12px; border-bottom: 1px solid var(--ws-border);
  font-size: var(--ws-fs-11); color: var(--ws-muted);
}
.changes-branch {
  display: inline-flex; align-items: center; gap: 5px;
  min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  font-family: var(--ws-font-mono); color: var(--ws-ink);
}
.changes-split { display: inline-flex; align-items: center; gap: 8px; flex-shrink: 0; }
.changes-rewind {
  display: inline-flex; align-items: center; gap: 4px;
  padding: 2px 6px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-sm, 4px);
  background: var(--ws-surface); color: var(--ws-ink); cursor: pointer;
  font-size: var(--ws-fs-11); font-weight: 500;
}
.changes-rewind:hover { background: var(--ws-surface-50); border-color: var(--ws-primary); color: var(--ws-primary); }
.changes-rewind:disabled { opacity: .6; cursor: default; }
.changes-tag { color: var(--ws-muted); }
.changes-clean { color: var(--ws-muted); }

.changes-list { overflow-y: auto; min-height: 0; padding-bottom: 6px; }
.change-group { padding-top: 2px; }
.change-group-label {
  display: flex; align-items: center; gap: 6px;
  margin: 0; padding: 7px 12px 3px;
  font-size: var(--ws-fs-10); font-weight: 600;
  letter-spacing: .06em; text-transform: uppercase; color: var(--ws-muted);
}
.change-group-count {
  font-weight: 500; letter-spacing: 0;
  padding: 0 5px; border-radius: 6px;
  background: var(--ws-surface-100); color: var(--ws-muted);
}
.change-group-list { list-style: none; margin: 0; padding: 0; }
.change-row { border-bottom: 1px solid color-mix(in srgb, var(--ws-border) 60%, transparent); }
.change-row:last-child { border-bottom: 0; }

.change-main {
  display: flex; align-items: center; gap: 7px; width: 100%;
  padding: 5px 12px; border: 0; background: none; cursor: pointer;
  font-family: var(--ws-font-mono); font-size: var(--ws-fs-12);
  color: var(--ws-ink); text-align: left;
}
.change-main:hover { background: var(--ws-surface-50); }

/* One character per row, tinted by state — the fastest scan. */
.change-badge {
  flex: none; width: 15px; text-align: center;
  font-size: var(--ws-fs-10); font-weight: 700;
  border-radius: 3px; line-height: 15px;
}
.change-badge[data-kind="S"] { color: #15803d; background: #dcfce7; }
.change-badge[data-kind="M"] { color: #b45309; background: #fef3c7; }
.change-badge[data-kind="U"] { color: var(--ws-muted); background: var(--ws-surface-100); }
.change-badge[data-kind="!"] { color: #b91c1c; background: #fee2e2; }

.change-path {
  flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  direction: ltr;
}
.change-from { color: var(--ws-muted); }
.change-chev { flex: none; color: var(--ws-muted); opacity: .7; }
/* +N / -N, the way a git client summarises a file without opening it. */
.changes-confirm { color: var(--ws-error, #b91c1c); }
.changes-branch-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.changes-branch-chev { opacity: .55; margin-left: 1px; }
.changes-branch:disabled { opacity: .6; }
.change-counts {
  flex: none; display: inline-flex; gap: 5px;
  font-size: var(--ws-fs-10); font-variant-numeric: tabular-nums;
}
.change-plus { color: #15803d; }
.change-minus { color: #b91c1c; }

/* Inline diff, git-client anatomy: two gutter columns (old | new), a sign
   column, then the text. Rows tint full-width so added/removed blocks read
   as blocks, not as coloured text. */
.change-diff {
  margin: 0; padding: 2px 0 6px;
  overflow-x: auto; background: var(--ws-surface-50);
  border-top: 1px solid color-mix(in srgb, var(--ws-border) 60%, transparent);
  font-family: var(--ws-font-mono); font-size: var(--ws-fs-11); line-height: 1.6;
}
.diff-line { display: flex; align-items: baseline; min-width: max-content; }
/* Gutters must be READABLE, not decorative: the number is the point. */
.diff-no {
  flex: none; width: 38px; padding-right: 8px; text-align: right;
  color: var(--ws-muted); user-select: none;
  font-variant-numeric: tabular-nums;
  border-right: 1px solid color-mix(in srgb, var(--ws-border) 55%, transparent);
}
.diff-line[data-kind="add"] .diff-no,
.diff-line[data-kind="del"] .diff-no { color: color-mix(in srgb, var(--ws-ink) 55%, transparent); }
.diff-sign { flex: none; width: 12px; text-align: center; user-select: none; }
.diff-text { flex: 1; white-space: pre; padding-right: 12px; }

.diff-line[data-kind="add"] { background: color-mix(in srgb, #dcfce7 75%, transparent); }
.diff-line[data-kind="add"] .diff-sign,
.diff-line[data-kind="add"] .diff-text { color: #15803d; }
.diff-line[data-kind="del"] { background: color-mix(in srgb, #fee2e2 75%, transparent); }
.diff-line[data-kind="del"] .diff-sign,
.diff-line[data-kind="del"] .diff-text { color: #b91c1c; }

.diff-line[data-kind="hunk"] {
  background: color-mix(in srgb, var(--ws-primary) 7%, transparent);
  color: var(--ws-muted); padding: 1px 0;
}
.diff-line[data-kind="hunk"] .diff-text { padding-left: 6px; }
.diff-line[data-kind="file"] .diff-text,
.diff-line[data-kind="meta"] .diff-text { color: var(--ws-muted); font-weight: 600; }
.diff-empty { margin: 0; padding: 6px 12px; color: var(--ws-muted); font-size: var(--ws-fs-11); }

.changes-note { padding: 8px 0; }
</style>
