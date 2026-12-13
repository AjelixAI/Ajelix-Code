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
import { useToast } from '../ui/toast.js';
import { persisted, keyedPersisted } from '../utils/persist.js';
import { invoke } from '@tauri-apps/api/core';
import { useChatStore } from '../stores/chat.js';
import { useSessionStore } from '../stores/session.js';
import {
  showPanel as dockShow, togglePanel as dockToggle, closePanel as dockClose,
  shouldRedockTasks, openTaskCount, PANEL_KEYS,
} from './dockModel.js';
import ChatComposer from '../components/ChatComposer.vue';
import ChatConversation from '../components/ChatConversation.vue';
import FilePreview from '../components/FilePreview.vue';
import WsAppShell from '../shell/WsAppShell.vue';
import { useNativeFileDrop } from '../composables/useNativeFileDrop.js';
import { api, chooseProjectFolder, importNativePaths, friendlyError } from '../utils/api.js';
import { WsButton, WsIcon } from '../ui/index.js';

const chat = useChatStore();
const session = useSessionStore();

import logoLight from '../assets/ajelixcode-logo-light-bg.png';
import logoLight2x from '../assets/ajelixcode-logo-light-bg@2x.png';
import logoDark from '../assets/ajelixcode-logo-dark-bg.png';
import logoDark2x from '../assets/ajelixcode-logo-dark-bg@2x.png';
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
function formatChatError(raw) {
  let detail = String(raw || '').trim();
  const httpPrefix = detail.match(/^(?:Provider returned|HTTP)\s+(\d{3})\s*:\s*([\s\S]*)$/i);
  const statusCode = httpPrefix ? Number(httpPrefix[1]) : null;
  if (httpPrefix) detail = httpPrefix[2].trim();
  if (detail.startsWith('{')) {
    try {
      const parsed = JSON.parse(detail);
      const extracted = parsed?.error?.message || (typeof parsed?.error === 'string' ? parsed.error : '') || parsed?.message || parsed?.detail;
      if (extracted && typeof extracted === 'string') detail = extracted.trim();
    } catch { /* leave as-is */ }
  }
  const lower = `${raw || ''} ${detail}`.toLowerCase();
  const isBilling = statusCode === 402 || /\b(402|billing|trial|subscription|payment required)\b/i.test(lower);
  const isQuota = /\b(quota|limit reached|monthly.*limit|rate limit|429|credit|budget|cap)\b/i.test(lower);
  if (isBilling) {
    return {
      summary: 'Billing required',
      detail: detail && !detail.startsWith('{')
        ? detail
        : 'Your Ajelix Cloud subscription or trial needs attention. Update your plan in Account & billing.',
    };
  }
  if (isQuota) {
    return {
      summary: 'Plan limit reached',
      detail: detail && !detail.startsWith('{')
        ? detail
        : 'You have reached your usage or rate limit. Check your plan in Account & billing or try again later.',
    };
  }
  return {
    summary: 'Something went wrong',
    detail: detail || 'Please try again.',
  };
}

watch(() => chat.error, (msg) => {
  if (!msg) return;
  const { summary, detail } = formatChatError(msg);
  toast.add({ severity: 'error', summary, detail, life: 6000 });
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
// deleting a task closed the Tasks panel.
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

// web easter egg: tapping the logo tile re-triggers its animation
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

// Native OS drag-and-drop (Windows Explorer / macOS Finder). Dropping over the
// Workspace panel (or a specific folder row inside it) copies files/folders
// straight on disk via Rust; dropping over the chat stage attaches them to the
// composer without reading large binaries into JS memory.
useNativeFileDrop({
  async onWorkspaceDrop(paths, targetDir) {
    try {
      const { entries } = await importNativePaths(paths, targetDir, chat.activeProject?.id || null);
      try {
        window.dispatchEvent(new CustomEvent('aj:workspace-changed', {
          detail: { type: 'import', dir: targetDir, count: entries.length },
        }));
      } catch { /* notify is best-effort */ }
      if (entries.length === 1) {
        toast.add({
          severity: 'success',
          summary: 'Added to workspace',
          detail: targetDir ? `${entries[0].name} → ${targetDir}` : entries[0].name,
          life: 4000,
        });
      } else if (entries.length > 1) {
        toast.add({
          severity: 'success',
          summary: 'Added to workspace',
          detail: `${entries.length} items added${targetDir ? ` to ${targetDir}` : ''}`,
          life: 4000,
        });
      }
    } catch (err) {
      toast.add({
        severity: 'error',
        summary: 'Workspace import failed',
        detail: friendlyError(err, 'Could not add files to the workspace.'),
        life: 6000,
      });
    }
  },
  async onComposerDrop(paths) {
    await chat.acceptNativePaths(paths);
  },
});

// Rail badge inputs (WsRail is store-free): tasks spinner while streaming,
// dot when the conversation carries open todos.
const pendingTodos = computed(() => chat.todos.some(x => x.status === 'pending' || x.status === 'in_progress'));

const openingProject = ref(false);
const billingBanner = computed(() => {
  if (!session.billingBlocked) return null;
  const st = session.billingStatus;
  const canManage = session.billing?.canManageBilling !== false;
  if (st === 'canceled') {
    return {
      text: canManage
        ? 'Your Ajelix Cloud subscription has ended.'
        : 'Your Ajelix Cloud subscription has ended. Ask your organization admin to reactivate.',
      cta: canManage ? 'Reactivate plan' : '',
      url: 'https://console.ajelix.com/Billing?reactivate=1&from=desktop',
    };
  }
  if (st === 'pastdue') {
    return {
      text: canManage
        ? 'Your last Ajelix Cloud payment failed.'
        : 'Your Ajelix Cloud payment is past due. Ask your organization admin to update billing.',
      cta: canManage ? 'Update payment' : '',
      url: 'https://console.ajelix.com/Billing?from=desktop',
    };
  }
  return {
    text: canManage
      ? 'Start your 7-day free trial to use Ajelix Cloud models.'
      : 'Ask your organization admin to activate Ajelix Cloud billing.',
    cta: canManage ? 'Start trial' : '',
    url: 'https://console.ajelix.com/?startTrial=1&from=desktop',
  };
});

async function openBillingLink(url) {
  try {
    await invoke('open_external_url', { url });
  } catch {
    window.open(url, '_blank', 'noopener');
  }
}

function onBillingFocusRefresh() {
  if (document.visibilityState === 'hidden') return;
  void session.refreshBilling();
}
onMounted(() => {
  window.addEventListener('focus', onBillingFocusRefresh);
  document.addEventListener('visibilitychange', onBillingFocusRefresh);
});
onBeforeUnmount(() => {
  window.removeEventListener('focus', onBillingFocusRefresh);
  document.removeEventListener('visibilitychange', onBillingFocusRefresh);
});

async function openFirstProject() {
  if (openingProject.value) return;
  openingProject.value = true;
  try {
    const folder = await chooseProjectFolder();
    if (!folder) return;
    const project = await api('/api/projects/open', { method: 'POST', body: { path: folder } });
    await chat.loadProjects();
    const fresh = chat.projects.find(x => (x.id || x.Id) === (project.id || project.Id)) || project;
    chat.switchProject(fresh);
  } catch (e) {
    toast.add({
      severity: 'error',
      summary: 'Could not open folder',
      detail: friendlyError(e, 'Please try again.'),
      life: 5000,
    });
  } finally {
    openingProject.value = false;
  }
}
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
      <div v-if="billingBanner" class="ws-billing-banner" role="status">
        <span class="ws-billing-banner__text">{{ billingBanner.text }}</span>
        <button v-if="billingBanner.cta" type="button" class="ws-billing-banner__cta" @click="openBillingLink(billingBanner.url)">
          {{ billingBanner.cta }} &rarr;
        </button>
      </div>
      <ChatConversation v-if="chat.messages.length || isStreaming || chat.loadingHistory" ref="conversationRef" />
      <div v-else class="hero-center">
        <div class="hero-inner">
          <!-- The supplied AjelixCode lockup, alone. Two colour renditions
               rather than CSS filters: the artwork is dark ink on transparent,
               which disappears on the dark theme. -->
          <div :key="emptyStateKey" class="hero-brand" @click="emptyStateKey++">
            <!-- srcset, not a single bitmap: a 161px-wide <img> fed a 1328px
                 file makes the browser do an 8x resample at 1x DPR but wastes
                 it at 2x. The 2x rendition is exactly 322x72, so both DPRs get
                 a clean integer downscale. width/height are pinned to integers
                 because 36px * (1328/297) = 160.97 — a fractional box forces
                 sub-pixel resampling, which is what made the lockup soft. -->
            <img class="hero-logo hero-logo--light" :src="logoLight"
                 :srcset="`${logoLight} 1x, ${logoLight2x} 2x`"
                 width="161" height="36" alt="AjelixCode" draggable="false" />
            <img class="hero-logo hero-logo--dark" :src="logoDark"
                 :srcset="`${logoDark} 1x, ${logoDark2x} 2x`"
                 width="161" height="36" alt="AjelixCode" draggable="false" />
          </div>
          <h1 class="hero-title">What are we building today?</h1>
          <div v-if="chat.projectsLoaded && !chat.projects.length" class="hero-empty-project">
            <p class="hero-empty-sub">Open a local project folder to get started.</p>
            <WsButton variant="primary" size="lg" :disabled="openingProject" @click="openFirstProject">
              <WsIcon name="folder-open" :size="14" />
              {{ openingProject ? 'Opening…' : 'Open project folder' }}
            </WsButton>
          </div>
          <div v-else class="hero-composer">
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
/* Landing hero: the AjelixCode lockup, the question, then the composer, in
   one centered column. Colors/fonts ride the tokens; the entrance animation is
   scoped so its replay does not depend on global animation CSS. */
.hero-center {
  flex: 1; min-height: 0;
  display: flex; flex-direction: column;
  align-items: center; justify-content: center;
  overflow: hidden;
  padding: 0 20px;
}
.ws-billing-banner {
  display: flex; align-items: center; justify-content: center; gap: 10px; flex-wrap: wrap;
  padding: 7px 14px;
  border-bottom: 1px solid color-mix(in srgb, var(--ws-error, #dc2626) 22%, var(--ws-border));
  background: color-mix(in srgb, var(--ws-error, #dc2626) 6%, var(--ws-surface));
  font-size: 12.5px; line-height: 1.4;
  color: var(--ws-ink);
  flex-shrink: 0;
}
.ws-billing-banner__cta {
  border: 0; background: transparent; padding: 0; cursor: pointer;
  font: inherit; font-weight: 600; color: var(--ws-primary);
}
.ws-billing-banner__cta:hover { text-decoration: underline; }
.hero-inner {
  width: 100%; max-width: 42rem;
  display: flex; flex-direction: column;
  align-items: center; gap: 20px;
}
.hero-brand {
  display: inline-flex; align-items: center; justify-content: center;
  cursor: pointer; flex-shrink: 0;
  /* Sized by HEIGHT, not width: the artwork is 4.47:1 and its height is
     dominated by the A mark, so a width cap rendered as a 76px-tall banner.
     36px -> 161px wide, which is:
       • x-height 14.4px vs the 19px heading (cap ~13px) — a logo mark beside
         the heading rather than a competing display element;
       • 24% of the 672px content column (340px was 51%, banner scale);
       • a 36px hit area for the click-to-replay easter egg, clearing
         WCAG 2.5.8's 24x24 minimum.
     Optically nudged down 1px: the A's apex overshoots its cap line. */
  height: 36px;
  padding: 0;                        /* hit area IS the lockup, no invisible growth */
  margin-top: -1px;
  animation: markIn .32s var(--ws-ease-out) both;
}
.hero-logo { display: block; height: 100%; width: auto; user-select: none; }
/* Theme swap, same pattern as the sidebar wordmark: the artwork's ink is dark
   navy, so it disappears on the dark surface. Both renditions are always in
   the DOM (no JS theme watcher, no first-paint flash) and CSS shows one.
   NOTE: plain `.app-dark` — `:global()` inside a scoped rule compiled to
   `.hero-logo--dark, .app-dark { display: none }` and hid the whole
   dark-theme subtree. */
.hero-logo--dark { display: none; }
.app-dark .hero-logo--light { display: none; }
.app-dark .hero-logo--dark { display: block; }
@keyframes markIn {
  0% { opacity: 0; transform: translateY(2px); }
  100% { opacity: 1; transform: none; }
}
.hero-title {
  margin: 0;
  font-size: 19px; line-height: 1.45; font-weight: 500;
  /* FULL ink. The previous value was ink at 72% alpha, which on a #fafafa
     ground composites to a washed grey — alpha-blended small text is the
     classic "soft heading" cause, and it also failed contrast. Hierarchy comes
     from size and spacing, not from fading the type. */
  color: var(--ws-ink);
  letter-spacing: -.011em;
  text-align: center;
  text-wrap: balance;
  max-width: 34ch;
  /* Crisp rendering for a single display line. */
  text-rendering: optimizeLegibility;
}
.hero-composer { width: 100%; }
.hero-empty-project {
  display: flex; flex-direction: column; align-items: center; gap: 12px;
  padding: 20px 24px; border-radius: var(--ws-radius-xl);
  border: 1px solid var(--ws-border); background: var(--ws-surface);
  box-shadow: var(--ws-shadow-1);
}
.hero-empty-sub { margin: 0; font-size: var(--ws-fs-13); color: var(--ws-muted); }

@media (max-width: 640px) {
  .hero-title { font-size: var(--ws-fs-16); }
  .hero-brand { height: 30px; }
}
@media (prefers-reduced-motion: reduce) {
  .hero-brand { animation: none; }
}
</style>
