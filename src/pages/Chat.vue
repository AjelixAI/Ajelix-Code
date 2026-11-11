<!--
  Chat page — now a THIN HOST: it binds the chat/session stores and wires
  the WsAppShell frame (sidebar · topnav · stage · exclusive dock · rail).
  All presentation lives in src/shell/*; this file keeps the page-level
  behaviors that must survive:
    · landing hero (logo-tile easter egg, privacy copy) vs conversation
    · store error → toast watcher (clears after toasting so two IDENTICAL
      errors both toast)
    · persisted docks 'aj.docks' + per-project shard 'aj.docks.project.<id>'
      (desktop-only writes) — EXCLUSIVE dock semantics: at most one panel
      open; per-name keys stay for storage continuity with the old layout
    · isMobile <900px (contract breakpoint) + legacy provide('isMobile')
      for FilePreview during migration (the shell itself is NOT re-provided)
    · tasks auto-reopen watcher (ref replacement only, !isMobile gate)
    · Esc closes preview (drawer Esc + Ctrl/Cmd+B live in the shell)
    · edit-with-AI closes docks + newChatForPath
    · preview before-leave iframe kill (exact selector kept)
    · debounced aj:agents-changed → chat.loadAgents; aj:open-agents-panel
      listener opens the agents dock
    · landing composer autofocus 2×rAF, desktop only
    · newChat via sidebar: clear preview, close drawer (the shell does it
      when the sidebar is mobile), nextTick composer focus
-->
<script setup>
import { ref, computed, watch, nextTick, provide, onMounted, onBeforeUnmount, useTemplateRef } from 'vue';
import { storeToRefs } from 'pinia';
import { useToast } from 'primevue/usetoast';
import { persisted, keyedPersisted } from '../utils/persist.js';
import { useChatStore } from '../stores/chat.js';
import {
  showPanel as dockShow, togglePanel as dockToggle, closePanel as dockClose,
  shouldRedockTasks, openTaskCount, PANEL_KEYS,
} from './dockModel.js';
import ChatComposer from '../components/ChatComposer.vue';
import ChatConversation from '../components/ChatConversation.vue';
import FilePreview from '../components/FilePreview.vue';
import WsAppShell from '../shell/WsAppShell.vue';

const chat = useChatStore();
const { isStreaming } = storeToRefs(chat);

const toast = useToast();

// ── Contract breakpoint (<900px). The shell owns the same query for its
//    own layout; this page keeps an equivalent probe for the legacy
//    provide('isMobile') channel and the dock-closing watchers — same
//    media query, same answers, no cross-dependency. ──
const legacyMobile = ref(false);
{
  const probe = () => (typeof window !== 'undefined' ? window.matchMedia('(max-width: 900px)').matches : false);
  legacyMobile.value = probe();
  if (typeof window !== 'undefined') {
    window.addEventListener('resize', () => { legacyMobile.value = probe(); }, { passive: true });
  }
}
const isMobile = legacyMobile;
// Panels read isMobile to switch to overlay/sheet presentation — provided
// AFTER the ref exists (FilePreview injects it during migration).
provide('isMobile', isMobile);

// ── Store-level errors surface through the app Toast host (the old inline
//    banner is gone); each send clears the slot, next failure toasts again. ──
watch(() => chat.error, (msg) => {
  if (!msg) return;
  toast.add({ severity: 'error', summary: 'Something went wrong', detail: msg, life: 6000 });
  // Clear the slot after toasting: two consecutive IDENTICAL errors must
  // both toast (the old change-only watcher swallowed the second one).
  chat.error = null;
});

// ── Docks: persisted 'aj.docks' — EXCLUSIVE semantics, ALL default closed.
//    Per-name refs keep the persisted shape (storage continuity with the
//    old multi-open layout); the shell gets ONE activePanel derived from
//    them. The shell forwards rail/topnav/panel requests up here via
//    panel-toggle; the host owns the exclusive outcome. ──
// Panel keys derive from the registry (dockModel.PANEL_KEYS). The persisted
// shape keeps its legacy `<key>Open` names so existing installs keep their
// layout; `knowledge` persists as `knowledgebasesOpen` (historical name).
const prefKey = (key) => (key === 'knowledge' ? 'knowledgebasesOpen' : key + 'Open');
const uiPrefs = persisted('aj.docks', { filesOpen: false, tasksOpen: false, skillsOpen: false, playbooksOpen: false, knowledgebasesOpen: false, mcpOpen: false, agentsOpen: false, changesOpen: false, leftOpen: true });
const docks = ref(Object.fromEntries(PANEL_KEYS.map(key => [key, uiPrefs.value[prefKey(key)] === true])));
watch(docks, (d) => {
  uiPrefs.value = {
    ...uiPrefs.value,
    ...Object.fromEntries(PANEL_KEYS.map(key => [prefKey(key), d[key] === true])),
  };
}, { deep: true });

// ── Per-PROJECT dock memory (JetBrains restore): the dock layout is part
//    of 'what this workspace is for'. One shard per project under
//    aj.docks.project.<id>; the GLOBAL aj.docks stays the fallback for
//    no-project sessions. Project switches hydrate that shard. ──
const projectDocks = keyedPersisted('aj.docks.project.', Object.fromEntries(PANEL_KEYS.map(key => [key, null])));
function restoreProjectDocks(pid) {
  projectDocks.use(pid);
  const d = projectDocks.state.value;
  // null = this project never set its own layout → keep the global prefs;
  // a stored true/false is the project's OVERRIDE.
  const next = { ...docks.value };
  for (const k of Object.keys(next)) if (d[k] !== null && d[k] !== undefined) next[k] = !!d[k];
  docks.value = next;
}
watch(() => chat.activeProject?.id, (pid) => { if (pid && !isMobile.value) restoreProjectDocks(pid); });
// AND write: while a project is active, every dock toggle lands in its
// shard (desktop-only writes).
watch(docks, (d) => {
  const pid = chat.activeProject?.id;
  if (!pid || isMobile.value) return;
  projectDocks.state.value = { ...projectDocks.state.value, ...d };
}, { deep: true });

// ── Responsive mode switches (semantics preserved): mobile closes
//    everything; desktop restores the persisted prefs. ──
const CLOSED_DOCKS = Object.fromEntries(PANEL_KEYS.map(key => [key, false]));
watch(isMobile, (mobile) => {
  if (mobile) {
    docks.value = { ...CLOSED_DOCKS };
  } else {
    docks.value = Object.fromEntries(PANEL_KEYS.map(key => [key, uiPrefs.value[prefKey(key)] === true]));
  }
});
// First-paint mobile: same closure without waiting for a transition.
if (isMobile.value) docks.value = { ...CLOSED_DOCKS };

// ── Exclusive dock derivation: the shell needs ONE name. Registry order
//    decides ties (only reachable when storage carries legacy multi-open
//    state — the exclusive writes below then normalize it). ──
const activePanel = computed(() => PANEL_KEYS.find(k => docks.value[k]) || null);
// ── Exclusive dock writes: THREE intents, kept apart ──
//
// These used to be one function, and that conflation was a bug: `openPanel`
// read as "open" but behaved as a TOGGLE (`if (activePanel !== name)`), so
// calling it to REVEAL the panel that was already open closed it instead.
// The Tasks re-dock watcher below does exactly that on every todo change, so
// deleting a task closed the Tasks panel (reported 2026-10-28).
//
//   showPanel(name)  — idempotent OPEN. No-op when already active.
//   togglePanel(name)— the RAIL's behaviour: same panel closes, other opens.
//   closePanel()     — close whatever is docked.
//
// All three normalize to the exclusive one-panel model (and clean up legacy
// multi-open storage) by rebuilding the map from CLOSED_DOCKS.
// The reducer lives in dockModel.js — pure, so the three intents are testable
// without mounting this page (and cannot silently re-merge into a toggle).
function showPanel(name) { docks.value = dockShow(docks.value, name); }
function togglePanel(name) { docks.value = dockToggle(docks.value, name); }
// Panel-internal hide buttons + WsDock's own close button land here.
function closePanel() { docks.value = dockClose(); }

// ── Edit-with-AI: a file/folder row in the workspace panel anchors a fresh
//    chat on that path. Docks close (the conversation takes over the
//    screen); the agent reads the target itself via its file tools; the
//    versioning layer records every change it makes. ──
async function startEditAi({ path, name, kind, instruction }) {
  closePanel();
  // Forward `kind`: the row already knows folder-vs-file, and re-deriving it
  // from the path (any dot = file) misclassified extensionless files.
  await chat.newChatForPath(path, name, instruction, kind);
}

// ── Tasks panel re-docks when NEW work arrives ──
//
// The intent is "don't leave the user unaware that the agent queued tasks".
// The old form fired on EVERY todos change and called a TOGGLE, so:
//   • deleting a task while the panel was open CLOSED it (the reported bug);
//   • removing the last task could also re-open a panel the user had dismissed,
//     because the check ran against the new list, not against "something NEW".
//
// Gated on a rising edge now: it opens only when the OPEN-task count increases,
// which is the only case that carries new information. Deletions, edits and
// check-offs never summon the panel, and an open panel is never closed by data
// arriving. Desktop only — the mobile sheet must not self-summon over the chat.
let lastOpenTaskCount = 0;
watch(() => chat.todos, (list) => {
  const gained = shouldRedockTasks(lastOpenTaskCount, list);
  lastOpenTaskCount = openTaskCount(list);
  if (gained && !isMobile.value) showPanel('tasks');
});

// B2C easter egg: tapping the logo tile re-triggers its animation
const emptyStateKey = ref(0);
// Fresh-conversation focus: clear preview so the empty chat area owns the
// screen (the workspace dock stays — furniture the user opened deliberately;
// closing it behind their back reads as the panel "losing" state).
const conversationRef = useTemplateRef('conversationRef');
const landingComposer = useTemplateRef('landingComposer');

function onShellNewChat() {
  chat.previewFile = null;
  // Composer focus: conversation composer when visible, else landing
  // composer. nextTick defers past the v-else flip triggered by the reset.
  nextTick(() => {
    if (conversationRef.value && conversationRef.value.focusComposer) {
      conversationRef.value.focusComposer();
    } else if (landingComposer.value && landingComposer.value.focusComposer) {
      landingComposer.value.focusComposer();
    }
  });
}

// Kill the preview document BEFORE the leave animation frame runs — heavy
// embedded apps (Plotly/WebGL charts) keep painting at 60fps inside the
// shrinking dock and otherwise burn the layout/CPU for the duration of the
// slide. Clearing the iframe source one tick earlier lets the browser
// unload the chart's rAF loops first, so the exit animation runs on an
// empty shell. (Selector kept EXACTLY as today.)
function killPreviewDoc() {
  const host = document.querySelector('[data-streaming-host], .preview-dock-slot');
  if (host) host.querySelectorAll('iframe[src]:not([src^="about:"]), iframe').forEach((f) => { try { f.src = 'about:blank'; f.srcdoc = ''; } catch { /* teardown is best-effort */ } });
}

// ESC closes the file preview from ANYWHERE (the shell's own Esc handler
// only touches the mobile drawer and defers to defaultPrevented first).
function onKeydown(e) {
  if (e.key === 'Escape' && chat.previewFile && !e.defaultPrevented) {
    e.preventDefault();
    chat.previewFile = null;
  }
}
onMounted(() => window.addEventListener('keydown', onKeydown));

// Landing autofocus: DESKTOP ONLY (phone autofocus = the OS keyboard slams
// open and covers the hero; native chat apps focus on explicit tap there).
// Deferred two frames: mount → v-else resolution between conversation and
// landing state (history load may swap the tree on the first tick).
onMounted(() => {
  if (!isMobile.value) {
    requestAnimationFrame(() => requestAnimationFrame(() => {
      if (landingComposer.value && !chat.messages.length) landingComposer.value.focusComposer();
    }));
  }
});
onBeforeUnmount(() => window.removeEventListener('keydown', onKeydown));

// ── Agents dock: open-summoner from the header agent picker ("⚙ Manage
//    agents") + cross-component refresh. Every agent mutation broadcasts
//    'aj:agents-changed'; the DEBOUNCED listener reloads the store's picker
//    list (chat.loadAgents) so the header stays in sync without a reload. ──
function onOpenAgentsPanel() { showPanel('agents'); }
let agentsRefreshTimer = null;
function onAgentsChanged() {
  if (agentsRefreshTimer) return;
  agentsRefreshTimer = setTimeout(() => { agentsRefreshTimer = null; chat.loadAgents(); }, 800);
}
onMounted(() => {
  window.addEventListener('aj:open-agents-panel', onOpenAgentsPanel);
  window.addEventListener('aj:agents-changed', onAgentsChanged);
});
onBeforeUnmount(() => {
  if (agentsRefreshTimer) { clearTimeout(agentsRefreshTimer); agentsRefreshTimer = null; }
  window.removeEventListener('aj:open-agents-panel', onOpenAgentsPanel);
  window.removeEventListener('aj:agents-changed', onAgentsChanged);
});

// Rail badge inputs (WsRail is store-free): tasks spinner while streaming,
// dot when the conversation carries open todos.
const pendingTodos = computed(() => chat.todos.some(x => x.status === 'pending' || x.status === 'in_progress'));
</script>

<template>
  <!-- WsAppShell owns the frame: sidebar · topnav · stage · dock · rail.
       The hero/conversation switch, composer band and preview live in the
       slots below — the shell stays store-free (props in, events out). -->
  <WsAppShell
    :active-panel="activePanel"
    :streaming="isStreaming"
    :pending-todos="pendingTodos"
    @panel-toggle="togglePanel"
    @panel-close="closePanel"
    @new-chat="onShellNewChat"
    @preview-before-leave="killPreviewDoc"
    @preview="chat.previewFile = $event"
    @editai="startEditAi"
  >
    <template #stage>
      <ChatConversation v-if="chat.messages.length || isStreaming || chat.loadingHistory" ref="conversationRef" />
      <div v-else class="hero-center">
        <div class="hero-inner">
          <!-- Reference anatomy: logo tile ABOVE the title, both centered.
               :key=emptyStateKey re-mounts the tile so the ring-pop entrance
               replays — the B2C easter egg. -->
          <div :key="emptyStateKey" class="hero-logo empty-logo" @click="emptyStateKey++">
            <div class="hero-ring hero-ring--outer"></div>
            <div class="hero-ring hero-ring--inner"></div>
            <img src="../assets/ajelix-logo-icon.png" alt="logo-icon" class="hero-logo-img" />
          </div>
          <!-- Wordmark leads at display size; the question follows. No name:
               the identity provider's claims are not worth a round trip for
               a salutation. -->
          <div class="hero-lockup">
            <p class="hero-wordmark">Ajelix<span class="hero-wordmark-code">Code</span></p>
            <h1 class="hero-title">What are we building today?</h1>
          </div>
          <div class="hero-composer">
            <ChatComposer ref="landingComposer" />
          </div>
        </div>
      </div>
    </template>

    <template #preview>
      <!-- `scope` rides the preview payload: a workspace file defaults to the
           project, a skill's SKILL.md names its own scope (org / workspace). -->
      <FilePreview v-if="chat.previewFile" :file="chat.previewFile"
                   :project-id="chat.activeProject?.id || ''"
                   :scope="chat.previewFile.scope || ''"
                   :read-only="chat.previewFile.readOnly === true"
                   :fork-for-edit="chat.previewFile.forkForEdit || null"
                   :save-override="chat.previewFile.saveOverride || null"
                   @close="chat.previewFile = null" />
    </template>
  </WsAppShell>
</template>

<style scoped>
/* Landing hero: reference anatomy — centered column, logo tile above the
   28px/600 title, privacy copy under it, composer capped at input width.
   Colors/fonts ride the tokens; the ring-pop entrance is local (scoped)
   so the easter egg replay doesn't depend on global animation CSS. */
.hero-center {
  flex: 1; min-height: 0;
  display: flex; flex-direction: column;
  align-items: center; justify-content: center;
  overflow: hidden;
  padding: 0 20px;
}
.hero-inner {
  width: 100%; max-width: 42rem;
  display: flex; flex-direction: column;
  align-items: center; gap: 20px;
}
.hero-logo {
  position: relative;
  width: 56px; height: 56px;
  display: inline-flex; align-items: center; justify-content: center;
  cursor: pointer; flex-shrink: 0;
}
.hero-ring { position: absolute; inset: 0; border-radius: var(--ws-radius-lg); border: 1px solid var(--ws-border); }
.hero-ring--inner { inset: 4px; border-color: color-mix(in srgb, var(--ws-primary) 22%, transparent); }
.hero-logo-img { width: 28px; }
@keyframes heroRingIn {
  0% { opacity: 0; transform: scale(.6); }
  60% { opacity: 1; transform: scale(1.08); }
  100% { opacity: 1; transform: scale(1); }
}
.hero-ring--outer { animation: heroRingIn .4s ease-out both; }
.hero-ring--inner { animation: heroRingIn .5s ease-out .1s both; }
.hero-logo-img { animation: heroRingIn .4s ease-out .15s both; }
/* The wordmark leads at display size; "Code" keeps the Iosevka italic. */
.hero-wordmark {
  margin: 0 0 -4px;
  font-size: 40px; line-height: 1.1; font-weight: 600;
  letter-spacing: -.025em; color: var(--ws-ink);
  text-align: center; white-space: nowrap;
}
.hero-wordmark-code {
  font-family: 'Iosevka Code', var(--ws-font-mono);
  font-style: italic; font-weight: 400;
  letter-spacing: -.005em;
  padding-left: .10em;
  font-size: 1em;
}
/* Brand + question read as ONE typographic lockup: the question sits tight
   under the wordmark (not centred between it and the composer, which left it
   floating), and carries enough weight to be read rather than skimmed past. */
.hero-lockup {
  display: flex; flex-direction: column; align-items: center;
  gap: 10px; margin-bottom: 8px;
}
.hero-title {
  margin: 0;
  font-size: 19px; line-height: 1.4; font-weight: 500;
  /* Ink at 72%: present, but never competing with the wordmark above it. */
  color: color-mix(in srgb, var(--ws-ink) 72%, transparent);
  letter-spacing: -.01em;
  text-align: center;
  text-wrap: balance;
  max-width: 34ch;
}
.hero-composer { width: 100%; }

@media (max-width: 640px) {
  .hero-title { font-size: var(--ws-fs-16); }
  .hero-wordmark { font-size: 32px; }
  .hero-logo { width: 48px; height: 48px; }
}
@media (prefers-reduced-motion: reduce) {
  .hero-ring--outer, .hero-ring--inner, .hero-logo-img { animation: none; }
}
</style>
