<!--
  WsAppShell — the workspace frame (reference .app-layout): flex row of
  sidebar · stage (topnav + content) · dock zone · rail.

  Store-free by contract: props in, events out. Chat.vue binds the chat
  store and passes `activePanel` (derived from its persisted exclusive
  docks map) + rail badge inputs; the shell renders exactly one WsDock
  zone whose body hosts the active registry panel (exclusive), plus the
  FilePreview slot beside it. The preview Transition's @before-leave is
  forwarded to the host — Chat.vue keeps the iframe killer exactly as
  today.

  Panel destinations: WsRail and WsTopNav both call shell.openDock()/write
  shell.dockPanel; a watcher mirrors dockPanel → `panel-toggle` upward and
  the host answers with the exclusive outcome (activePanel prop flows back
  down and re-syncs the mirror). One loop, one owner of truth: the host.

  Shell state: created HERE (per useShell's docblock) and provided as
  'ws-shell' for every descendant (sidebar, topnav, rail, panels).

  Mobile ≤900px: the sidebar becomes an off-canvas drawer (transform 300ms
  expo-out + backdrop click-to-close + Esc); docks are full-screen sheets
  (WsDock handles its own mobile CSS); the rail is hidden (destinations
  live in WsTopNav's panels menu). Entering mobile closes the drawer;
  leaving restores the prior state.

  Self-contained: this file owns the new mobile-backdrop CSS — nothing
  here depends on the ajelix.css drawer hacks.
-->
<script setup>
import { computed, defineAsyncComponent, ref, watch, onMounted, onBeforeUnmount, provide } from 'vue';
import WsSidebar from './WsSidebar.vue';
import WsTopNav from './WsTopNav.vue';
import WsRail from './WsRail.vue';
import WsDock from '../ui/WsDock.vue';
import { PANELS } from './registry.js';
import { createShellState } from './useShell.js';

const props = defineProps({
  /** Exclusive active panel name | null (host-derived, persisted there). */
  activePanel: { type: String, default: null },
  /** Rail badge inputs (store-derived in Chat.vue). */
  streaming: { type: Boolean, default: false },
  pendingTodos: { type: Boolean, default: false },
});

const emit = defineEmits(['panel-toggle', 'panel-close', 'preview-before-leave', 'new-chat', 'preview', 'editai']);

// ── shell singleton: create + provide for every descendant ──
const shell = createShellState();
provide('ws-shell', shell);

// ── exclusive dock zone ──
// The active panel's component is cached per name (defineAsyncComponent
// once per registry entry) so toggling never recreates the module.
const panelComps = new Map();
function panelComp(name) {
  const entry = PANELS.find(p => p.name === name);
  if (!entry) return null;
  if (!panelComps.has(name)) panelComps.set(name, defineAsyncComponent(entry.load));
  return panelComps.get(name);
}
const activeEntry = computed(() => PANELS.find(p => p.name === props.activePanel) || null);
const activeComp = computed(() => (activeEntry.value ? panelComp(activeEntry.value.name) : null));

// Which panel stays MOUNTED while the dock is closed: keep the last active
// panel alive (state preserved — the old .panel-col never unmounted either);
// a NEW activation swaps the mounted component.
const mountedPanel = ref(props.activePanel);
watch(() => props.activePanel, (n) => { if (n) mountedPanel.value = n; });

// The mounted panel's `open` model: true only while its dock is open.
const mountedOpen = computed(() => !!props.activePanel && props.activePanel === mountedPanel.value);
// Panel-internal hide buttons emit update:open=false → forward as panel-close.
function onPanelOpenUpdate(v) {
  if (!v && mountedPanel.value) emit('panel-close', mountedPanel.value);
}

function onDockClose() {
  if (activeEntry.value) emit('panel-close', activeEntry.value.name);
}

// ── two-way dock mirror ──
// Host → shell: dockPanel follows the host's exclusive state, so useShell
// consumers always read the live truth. Shell → host: a rail/topnav/panel
// openDock() lands here and is offered upward; the host's answer flows
// back through activePanel and re-syncs the mirror. One loop, one owner
watch(() => props.activePanel, (n) => { if (shell.dockPanel.value !== n) shell.dockPanel.value = n; }, { immediate: true });
watch(shell.dockPanel, (n) => { if (n !== props.activePanel) emit('panel-toggle', n); });

// Dock head: the registry label keeps the 11px uppercase microlabel.
const dockTitle = computed(() => activeEntry.value?.label || '');
const dockIcon = computed(() => activeEntry.value?.icon || '');

// ── drawer vs breakpoints: entering mobile hides the drawer (it overlays
//    content); leaving restores the prior state — the old page wrote the
//    same restore into its leftOpen pref on mode flip. ──
const drawerRestore = ref(null);
watch(shell.isMobile, (mobile, was) => {
  if (mobile && !was) {
    drawerRestore.value = shell.sidebarOpen.value;
    shell.sidebarOpen.value = false;
  } else if (!mobile && was) {
    shell.sidebarOpen.value = drawerRestore.value !== false;
  }
}, { immediate: true });  // first mobile load: drawer starts closed (chat-first)

// ── mobile drawer Esc: closes ONLY the drawer (preview Esc is the page's
//    own window keydown; guard on defaultPrevented so both never double-act) ──
function onShellKeydown(e) {
  if (e.key !== 'Escape' || e.defaultPrevented) return;
  if (shell.isMobile.value && shell.sidebarOpen.value) {
    e.preventDefault();
    shell.sidebarOpen.value = false;
  }
}
onMounted(() => window.addEventListener('keydown', onShellKeydown));
onBeforeUnmount(() => window.removeEventListener('keydown', onShellKeydown));
</script>

<template>
  <div class="ws-app">
    <!-- mobile: dim backdrop under the left drawer -->
    <div v-if="shell.isMobile.value && shell.sidebarOpen.value" class="ws-mobile-backdrop"
         @click="shell.sidebarOpen.value = false" aria-hidden="true"></div>

    <WsSidebar v-model:open="shell.sidebarOpen.value" @new-chat="$emit('new-chat', $event)" />

    <div class="ws-stage">
      <WsTopNav />
      <div class="ws-stage-row">
        <main class="ws-main">
          <!-- conversation / landing hero (Chat.vue's slot) -->
          <slot name="stage" />
        </main>
        <!-- right zone: preview + exclusive dock, in that order -->
        <div class="ws-right">
          <Transition name="preview-dock" appear @before-leave="$emit('preview-before-leave')">
            <slot name="preview" />
          </Transition>
          <!-- No #head: every WsPanel renders its own header (title, count,
               actions) — a generic dock frame head above it produced the
               double 'WORKSPACE' bar. -->
          <!-- 272 = the WsPanel column width; a wider frame left an empty strip
               between the panel edge and the rail (user-reported). -->
          <WsDock :open="!!activePanel" :width="272" @close="onDockClose">
            <!-- Forward the panel contracts the old host bound directly:
                 @preview (row click → chat.previewFile → the preview dock)
                 and @editai (Edit-with-AI flow). A dynamic <component>
                 drops any event not explicitly bound — the preview never
                 opened without these (user-reported). -->
            <component v-if="mountedPanel && panelComp(mountedPanel)"
                       :is="panelComp(mountedPanel)" :open="mountedOpen"
                       @update:open="onPanelOpenUpdate"
                       @preview="$emit('preview', $event)"
                       @editai="$emit('editai', $event)" />
          </WsDock>
          <WsRail v-if="!shell.isMobile.value" :streaming="streaming" :pending-todos="pendingTodos" />
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.ws-app {
  display: flex;
  height: 100dvh;
  width: 100%;
  overflow: hidden;
  position: relative;
  background: var(--ws-bg);
  color: var(--ws-ink);
}

/* stage: topnav + (main | right) */
.ws-stage { flex: 1; min-width: 0; display: flex; flex-direction: column; height: 100%; position: relative; background: var(--ws-surface); }
.ws-stage-row { flex: 1; min-height: 0; display: flex; overflow: hidden; position: relative; }
.ws-main { flex: 1; min-width: 0; display: flex; flex-direction: column; height: 100%; background: var(--ws-surface); }
.ws-right { position: relative; display: flex; height: 100%; flex: none; }

/* dock head helpers */
.ws-dock-title-ico { color: var(--ws-muted); flex: none; }
.ws-dock-title { flex: 1; min-width: 0; }

/* composer band safe-area: the conversation's band class rides the slot —
   re-tokenized padding-bottom without touching ChatConversation internals */
.ws-main :deep(.composer-safe) { padding-bottom: calc(20px + env(safe-area-inset-bottom, 0px)); }

/* mobile backdrop: below the drawer (z sidebar 40), above content */
.ws-mobile-backdrop {
  display: none;
  position: fixed; inset: 0;
  background: rgba(0, 0, 0, .4);
  z-index: calc(var(--ws-z-sidebar) - 1);
  animation: wsBackdropIn var(--ws-dur-base) ease-out both;
}
@keyframes wsBackdropIn { from { opacity: 0; } to { opacity: 1; } }

/* preview exit: fade + right slide (FilePreview owns its own enter keys) */
.preview-dock-leave-active { transition: opacity var(--ws-dur-slow) var(--ws-ease-out), transform var(--ws-dur-slow) var(--ws-ease-out); }
.preview-dock-leave-to { opacity: 0; transform: translateX(24px); }

@media (max-width: 900px) {
  .ws-mobile-backdrop { display: block; }
  /* mobile: preview + dock are full-screen sheets — the right zone stops
     being a flow column (WsDock/preview carry their own fixed CSS) */
  .ws-right { position: static; }
}
@media (prefers-reduced-motion: reduce) {
  .ws-mobile-backdrop, .preview-dock-leave-active { animation: none; transition: none; }
}
</style>
