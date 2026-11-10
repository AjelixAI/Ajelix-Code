<!--
  WsPanel — the shared shell for every right-dock panel (files, tasks,
  skills, playbooks, knowledge, mcp, agents). NOT in src/ui: src/ui is
  coordinator-owned; this lives beside its panel consumers in src/panels.

  Desktop: a 272px column sliding with a 280ms width/opacity transition,
  `inert` when closed so a hidden panel can never trap Tab — the component
  STAYS MOUNTED when closed (usePanelFeed / watchers keep working). The
  panel host (Chat.vue panelsCol) stacks several of these side by side,
  exactly like the legacy .panel-col layout it replaces.

  Mobile ≤900px: exclusive full-screen sheet (legacy ajelix.css drawer
  hacks are superseded for panels migrated onto this shell — the legacy
  global CSS stays for panels not yet migrated). Backdrop + Escape +
  focus return to the opener.

  Header 48px: 11px uppercase title (--ws-muted), count chip, right-side
  actions (#actions slot, then built-in refresh/upload/plus/add, then the
  hide toggle). Hairline separators throughout.

  Loading: :busy renders an indeterminate 2px hairline strip under the
  header (zero layout shift) and, unless :ghosts="false", swaps the body
  for three ghost rows (body kept with v-show so scroll state survives).
  Error: :error renders an error strip with a Retry button (@retry).
  Empty: render <WsPanelEmpty> inside the default slot when the list is
  empty — the shell does not guess.

  Slots:
    #search         — default = borderless search row between hairlines
                      (own the <input> inside; give it the ws-search class
                      for styling). :no-search removes the row entirely.
    #actions        — extra header icon buttons (before built-ins)
    default         — body (scrollable)
    #footer-portal  — rendered outside the scroll flow (composers, dialog
                      hosts that must not scroll). Dialogs still Teleport
                      to body themselves.
-->
<script setup>
import { computed, ref, useTemplateRef, watch, onBeforeUnmount, nextTick } from 'vue';
import { PANELS } from '../shell/registry.js';
import WsIcon from '../ui/WsIcon.vue';
import WsIconButton from '../ui/WsIconButton.vue';
import WsButton from '../ui/WsButton.vue';

const props = defineProps({
  open: { type: Boolean, default: true },
  /** Stable id for aria wiring between rows and the panel (optional). */
  panelId: { type: String, default: '' },
  title: { type: String, required: true },
  /** Header count chip text (e.g. visible file count, done/total). */
  count: { type: [String, Number], default: '' },  // panels pass .length numbers or ''/null
  /** Header glyph. Defaults to the registry's icon for this panel-id —
      the registry is the ONE icon source (rail, topnav, panel head). */
  icon: { type: String, default: '' },
  /** Tab label for the mobile sheet aria label (defaults to title). */
  tabLabel: { type: String, default: '' },
  busy: { type: Boolean, default: false },
  error: { type: String, default: '' },
  /** No default search row (panel owns its search UI or has none). */
  noSearch: { type: Boolean, default: false },
  /** No plus button in the header (the default when @plus is unbound). */
  noPlus: { type: Boolean, default: false },
  /** Hide the default ghost rows while busy (panel renders its own). */
  ghosts: { type: Boolean, default: true },
  /** Column width, desktop only (legacy dock width = 272). */
  width: { type: Number, default: 272 },
  /** Optional explanation shown as an info affordance beside the title.
      The SAME pattern the agent editor uses for its Skills tab, so the two
      surfaces teach the same rule. */
  hint: { type: String, default: '' },
});

// Registry is the single icon source: panel head glyph matches the rail and
// topnav destinations (skills bolt, playbooks book — previously the panel
// hardcoded lightbulb/list and disagreed with its own nav entry).
const iconResolved = computed(() => props.icon || PANELS.find(p => p.name === props.panelId)?.icon || '');

const emit = defineEmits(['update:open', 'close', 'retry', 'plus', 'refresh', 'upload', 'add']);

// Whether the parent actually listens — the built-in action buttons only
// render when their event is wired (a panel without upload must not show
// an upload button). vnode-prop sniffing is the standard Vue trick.
const slotProps = getCurrentInstance().vnode.props || {};
const hasRefresh = computed(() => slotProps.onRefresh !== undefined);
const hasUpload = computed(() => slotProps.onUpload !== undefined);
const hasPlus = computed(() => slotProps.onPlus !== undefined && !props.noPlus);
const hasAdd = computed(() => slotProps.onAdd !== undefined);

const openM = computed({
  get: () => props.open,
  set: (v) => { emit('update:open', v); emit('close'); },
});

// ── mobile exclusive sheet ──
// Opened from a touch surface (the opener's element is remembered so focus
// returns when the sheet closes). Escape closes; the backdrop click does
// not (a full-screen sheet has no visible backdrop to aim at).
const openerEl = ref(null);
const panelEl = useTemplateRef('panelEl');
const isMobile = ref(false);
let mq = null;

function onMq(e) {
  const was = isMobile.value;
  isMobile.value = e.matches;
  if (was && !e.matches && openerEl.value) { openerEl.value.focus?.(); openerEl.value = null; }
}

watch(() => props.open, async (v) => {
  if (typeof window === 'undefined') return;
  if (!mq) {
    mq = window.matchMedia('(max-width: 900px)');
    isMobile.value = mq.matches;
    mq.addEventListener?.('change', onMq);
  }
  if (isMobile.value) {
    if (v) {
      // Remember ONLY touch-originated openers — desktop opens come from
      // keyboard/edge-bar and the focus must stay where the user left it.
      openerEl.value = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      document.body.style.overflow = 'hidden';
      await nextTick();
      panelEl.value?.focus?.({ preventScroll: true });
    } else {
      document.body.style.overflow = '';
      openerEl.value?.focus?.({ preventScroll: true });
      openerEl.value = null;
    }
  }
}, { immediate: true });

function onSheetKey(e) {
  if (e.key === 'Escape' && isMobile.value && props.open) {
    e.stopPropagation();
    openM.value = false;
  }
}

onBeforeUnmount(() => {
  mq?.removeEventListener?.('change', onMq);
  mq = null;
  if (typeof document !== 'undefined') document.body.style.overflow = '';
});
</script>

<script>
import { getCurrentInstance } from 'vue';
export default { components: {} };
</script>

<template>
  <div
    ref="panelEl"
    class="ws-panel"
    :class="{ open }"
    :style="{ '--panel-w': width + 'px' }"
    :data-open="String(open)"
    :inert="!open && !isMobile ? true : undefined"
    :aria-label="tabLabel || title"
    :aria-hidden="!open && !isMobile ? 'true' : undefined"
    @keydown="onSheetKey"
  >
    <!-- mobile backdrop (exclusive sheet) -->
    <div v-if="isMobile && open" class="ws-panel-backdrop" aria-hidden="true"></div>

    <aside class="ws-panel-card" role="complementary" :aria-label="tabLabel || title">
      <!-- header: 48px, microlabel title + count chip + actions -->
      <header class="ws-panel-head">
        <WsIcon v-if="iconResolved" :name="iconResolved" :size="14" class="ws-panel-head-icon" />
        <h2 class="ws-panel-title">{{ title }}</h2>
        <span v-if="count" class="ws-panel-count">{{ count }}</span>
        <!-- PrimeVue tooltip, the app's ONE tooltip affordance (WsIconButton).
             A native `title=` renders an OS tooltip: different font, different
             delay, no theme tokens — visibly not part of the design system. -->
        <span v-if="hint" class="ws-panel-hint" tabindex="0" :aria-label="hint"
              v-tooltip.top="{ value: hint, showDelay: 0 }">
          <WsIcon name="info-circle" :size="13" />
        </span>
        <span class="ws-panel-head-actions">
          <slot name="actions" />
          <WsIconButton v-if="hasRefresh" icon="refresh" label="Refresh"
                        @click="emit('refresh')" />
          <!-- The handler needs the BUTTON's position: a menu anchored to a
               click must open under the control that opened it. The bare
               `emit('upload')` passed no event, so the panel's handler read
               `event.currentTarget` as undefined and fell back to (0,0) —
               the dropdown rendered in the top-left corner of the window
               (reported 2026-10-29). -->
          <WsIconButton v-if="hasUpload" icon="upload" label="Upload"
                        @click="emit('upload', $event)" />
          <WsIconButton v-if="hasPlus" icon="plus" label="Add"
                        @click="emit('plus')" />
          <WsButton v-if="hasAdd" variant="secondary" size="sm" @click="emit('add')">
            {{ $attrs.addLabel || 'Add' }}
          </WsButton>
          <WsIconButton icon="sidebar" label="Hide panel" @click="openM = false" />
        </span>
      </header>

      <!-- search row: hairlines above/below, borderless bare input -->
      <div v-if="!noSearch" class="ws-panel-search">
        <slot name="search">
          <WsIcon name="search" :size="14" class="ws-panel-search-icon" />
          <span class="ws-panel-search-hint">Type to filter…</span>
        </slot>
      </div>

      <!-- busy hairline: pinned 2px slot, zero layout participation -->
      <div class="ws-panel-busy-slot" aria-hidden="true">
        <div v-if="busy" class="ws-panel-busy"></div>
      </div>

      <!-- body -->
      <div v-if="!ghosts || !busy" class="ws-panel-body ws-scroll-thin">
        <div v-if="error" class="ws-panel-error" role="alert">
          <WsIcon name="exclamation-circle" :size="14" />
          <span class="ws-panel-error-text">{{ error }}</span>
          <button type="button" class="ws-panel-retry" @click="emit('retry')">Retry</button>
        </div>
        <slot />
      </div>
      <div v-else class="ws-panel-body ws-panel-ghosts" aria-hidden="true">
        <div v-for="n in 3" :key="n" class="ws-panel-ghost" :style="{ '--i': n }">
          <span class="ws-panel-ghost-dot"></span>
          <span class="ws-panel-ghost-bar"></span>
        </div>
      </div>

      <!-- footer portal: outside the scroll flow (composers, dialog hosts) -->
      <div v-if="$slots['footer-portal']" class="ws-panel-footer">
        <slot name="footer-portal" />
      </div>
    </aside>
  </div>
</template>

<style scoped>
.ws-panel { position: relative; height: 100%; width: 0; flex: none; overflow: visible; }
.ws-panel-card {
  position: absolute; top: 0; right: 0; bottom: 0;
  width: var(--panel-w);
  transform: translateX(12px); opacity: 0; pointer-events: none;
  background: var(--ws-surface); border-left: 1px solid var(--ws-border);
  display: flex; flex-direction: column; min-width: 0;
  transition: transform 280ms var(--ws-ease-out), opacity 280ms var(--ws-ease-out);
}
.ws-panel.open { width: var(--panel-w); }
.ws-panel.open .ws-panel-card { transform: none; opacity: 1; pointer-events: auto; }

.ws-panel-head {
  height: var(--ws-topnav-h); flex: none; padding: 0 6px 0 16px;
  border-bottom: 1px solid var(--ws-border);
  display: flex; align-items: center; gap: 8px; min-width: 0;
}
.ws-panel-head-icon { color: var(--ws-muted); flex: none; }
.ws-panel-hint {
  display: inline-flex; align-items: center; flex: none;
  color: var(--ws-faint); cursor: help; outline: none;
}
.ws-panel-hint:hover, .ws-panel-hint:focus-visible { color: var(--ws-muted); }
.ws-panel-title {
  margin: 0; font-size: var(--ws-fs-11); font-weight: 600;
  text-transform: uppercase; letter-spacing: .05em;
  color: var(--ws-muted); white-space: nowrap;
}
.ws-panel-count {
  flex: none; padding: 0 6px; border-radius: 999px;
  background: var(--ws-surface-100); color: var(--ws-muted);
  font-size: var(--ws-fs-11); font-weight: 500; line-height: 16px;
  font-variant-numeric: tabular-nums;
}
.ws-panel-head-actions {
  margin-left: auto; display: flex; align-items: center; gap: 2px; flex: none;
}

.ws-panel-search {
  flex: none; display: flex; align-items: center; gap: 8px;
  padding: 10px 16px; border-bottom: 1px solid var(--ws-border);
}
.ws-panel-search-icon { color: var(--ws-muted); flex: none; }
.ws-panel-search-hint { color: var(--ws-muted); font-size: var(--ws-fs-13); user-select: none; }
/* The consumer's input lands here borderless (bare input, 13px). */
.ws-panel-search :deep(input) {
  flex: 1; min-width: 0; border: 0; background: none; padding: 0;
  font-size: var(--ws-fs-13); color: var(--ws-ink); outline: none;
}
.ws-panel-search :deep(input::placeholder) { color: var(--ws-muted); }

.ws-panel-busy-slot { position: relative; height: 2px; flex: none; overflow: hidden; }
.ws-panel-busy {
  position: absolute; inset: 0;
  background: linear-gradient(90deg, transparent, var(--ws-primary), transparent);
  animation: wsPanelSweep 1.2s var(--ws-ease-press) infinite;
}
@keyframes wsPanelSweep { from { transform: translateX(-100%); } to { transform: translateX(100%); } }

/* overflow-x: hidden — the visible/auto spec combination turns the
   un-declared axis into auto, so any 1px-wide child rendered a NATIVE
   (unstyled) horizontal scrollbar under the body. Panels never scroll
   horizontally; content truncates. */
.ws-panel-body { flex: 1; min-height: 0; overflow-y: auto; overflow-x: hidden; padding: 8px; }
.ws-panel-footer { flex: none; }

.ws-panel-error {
  display: flex; align-items: center; gap: 8px;
  margin: 0 4px 8px; padding: 8px 10px;
  border: 1px solid color-mix(in srgb, var(--ws-error) 25%, transparent);
  border-radius: var(--ws-radius-md);
  background: color-mix(in srgb, var(--ws-error) 6%, transparent);
  color: var(--ws-error); font-size: var(--ws-fs-12);
}
.ws-panel-error-text { flex: 1; min-width: 0; }
.ws-panel-retry {
  flex: none; border: 0; background: none; padding: 2px 6px;
  color: var(--ws-error); font-size: var(--ws-fs-12); font-weight: 500;
  border-radius: var(--ws-radius-sm); cursor: pointer;
}
.ws-panel-retry:hover { background: color-mix(in srgb, var(--ws-error) 10%, transparent); }

/* ghost rows: 3 skeleton bars with a slow staggered pulse */
.ws-panel-ghosts { padding: 12px 16px; }
.ws-panel-ghost {
  display: flex; align-items: center; gap: 10px;
  height: var(--ws-row-h); margin-bottom: 4px;
  animation: wsGhostPulse 2.4s ease-in-out calc(var(--i) * .18s) infinite;
}
.ws-panel-ghost-dot { width: 14px; height: 14px; border-radius: var(--ws-radius-sm); background: var(--ws-surface-100); flex: none; }
.ws-panel-ghost-bar { flex: 0 1 auto; width: 62%; height: 8px; border-radius: 999px; background: var(--ws-surface-100); }
.ws-panel-ghost:nth-child(2) .ws-panel-ghost-bar { width: 48%; }
.ws-panel-ghost:nth-child(3) .ws-panel-ghost-bar { width: 70%; }
@keyframes wsGhostPulse { 0%, 100% { opacity: .45; } 50% { opacity: 1; } }

/* mobile ≤900px: exclusive full-screen sheet */
@media (max-width: 900px) {
  .ws-panel { position: fixed; inset: 0; z-index: var(--ws-z-dock); width: 0 !important; }
  .ws-panel-card {
    position: fixed; inset: 0; width: 100% !important;
    transform: translateY(12px); border-left: 0;
    padding-bottom: env(safe-area-inset-bottom, 0px);
  }
  .ws-panel.open .ws-panel-card { transform: none; }
  .ws-panel-backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, .4); }
}
@media (max-width: 640px) {
  .ws-panel-search :deep(input) { font-size: var(--ws-fs-16); } /* iOS zoom invariant */
}
@media (prefers-reduced-motion: reduce) {
  .ws-panel-card { transition: none; }
  .ws-panel-busy { animation: none; opacity: .5; }
  .ws-panel-ghost { animation: none; opacity: .55; }
}
</style>
