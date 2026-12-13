<!--
  WsMenu — the dropdown menu primitive (reference: dashboard .dropdown-menu).

  Desktop: absolutely-positioned card under (or above) the trigger, min-width
  220px, 10px radius, menu shadow, fade + 6px slide on open. Flips upward when
  the viewport has no room below. Closes on outside press, Escape, item
  activation, window scroll/resize (position is computed once at open).

  Mobile (≤640px): becomes a bottom sheet — pinned to the bottom edge with
  safe-area padding, slide-up 200ms, same items. No scrim (outside tap closes).

  Keyboard: ArrowUp/Down/Home/End rove among .ws-menu-item; Enter/Space
  activate; focus returns to the trigger on close. ARIA: role=menu +
  aria-haspopup/aria-expanded wiring on the trigger via slot props.

  Usage:
    <WsMenu @select="...">
      <template #trigger="{ toggle, open }">
        <button :aria-expanded="open" @click="toggle">Open</button>
      </template>
      <template #default="{ close }">
        <WsMenuItem icon="folder" @click="close(); doThing()">Label</WsMenuItem>
        <WsMenuDivider />
      </template>
    </WsMenu>
-->
<script setup>
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue';

defineEmits(['select']);
const props = defineProps({
  align: { type: String, default: 'left' },   // left | right (desktop edge alignment)
  offset: { type: Number, default: 6 },       // gap below the trigger
});

const open = defineModel('open', { type: Boolean, default: false });
const triggerEl = ref(null);
const menuEl = ref(null);
const style = ref(null);      // desktop inline style (fixed positioning)
// Stacking: a menu opened INSIDE a dialog must paint above its host.
// WsDialog publishes its top slot on window.__wsDialogZ.top.
const z = computed(() => {
  const top = window.__wsDialogZ?.top || 0;
  return top > 0 ? top + 1 : null;   // null → CSS token (--ws-z-dropdown)
});
const up = ref(false);        // flipped above trigger
const isMobile = ref(false);

function measure() {
  const t = triggerEl.value;
  if (!t) return;
  const r = t.getBoundingClientRect();
  isMobile.value = window.matchMedia('(max-width: 640px)').matches;
  if (isMobile.value) { style.value = null; up.value = false; return; }
  const menuH = menuEl.value?.offsetHeight || 0;
  const below = window.innerHeight - r.bottom;
  up.value = menuH && below < menuH + 12 && r.top > menuH + 12;
  // CLAMP to the viewport. Anchoring the card's right edge to a trigger that
  // sits near the LEFT edge pushed a 220px menu ~90px off-screen (only its last
  // characters were visible). An aligned menu still prefers its anchor, but it
  // must never leave the window — that is what every real menu does.
  const w = menuEl.value?.offsetWidth || 220;
  const gutter = 8;
  let left = props.align === 'right' ? r.right - w : r.left;
  left = Math.min(left, window.innerWidth - w - gutter);
  left = Math.max(gutter, left);
  style.value = up.value
    ? { top: `${Math.max(8, r.top - 6)}px`, transform: 'translateY(-100%)', left: `${left}px` }
    : { top: `${r.bottom + 6}px`, left: `${left}px` };
}

async function show() {
  open.value = true;
  await nextTick();
  measure();
  window.addEventListener('scroll', onScroll, true);
  window.addEventListener('resize', onResize);
}

function hide(refocus = true) {
  if (!open.value) return;
  open.value = false;
  window.removeEventListener('scroll', onScroll, true);
  window.removeEventListener('resize', onResize);
  if (refocus) triggerEl.value?.focus?.({ preventScroll: true });
}
function toggle() { open.value ? hide() : show(); }
function onResize() { hide(false); }
function onScroll(e) {
  const target = e?.target;
  // Scrolling INSIDE the menu must not close it.
  if (target && menuEl.value?.contains(target)) return;
  // Only close when the viewport or an ANCESTOR of the trigger scrolls (which
  // moves the trigger away from the fixed menu). Unrelated sibling scrollers
  // — e.g. the chat transcript auto-scrolling while streaming — never move the
  // trigger and must not dismiss the menu.
  if (
    target &&
    target !== document &&
    target !== window &&
    triggerEl.value &&
    !(target instanceof Node && target.contains(triggerEl.value))
  ) {
    return;
  }
  hide(false);
}

function onDocPointerdown(e) {
  if (!open.value) return;
  const t = e.target;
  if (menuEl.value?.contains(t) || triggerEl.value?.contains(t)) return;
  hide(false);
}

function onMenuKeydown(e) {
  if (e.key === 'Escape') { e.preventDefault(); hide(); return; }
  const inInput = e.target?.tagName === 'INPUT' || e.target?.tagName === 'TEXTAREA';
  const items = [...menuEl.value?.querySelectorAll('.ws-menu-item:not([disabled])') || []];
  if (!items.length) return;
  const idx = items.indexOf(document.activeElement);
  if (e.key === 'ArrowDown') {
    e.preventDefault();
    items[inInput ? 0 : Math.min(idx + 1, items.length - 1)]?.focus();
  }
  else if (e.key === 'ArrowUp' && !inInput) { e.preventDefault(); items[Math.max(idx - 1, 0)]?.focus(); }
  else if (e.key === 'Home' && !inInput) { e.preventDefault(); items[0]?.focus(); }
  else if (e.key === 'End' && !inInput) { e.preventDefault(); items[items.length - 1]?.focus(); }
}

watch(open, (v) => {
  if (v) { show(); return; }
  window.removeEventListener('scroll', onScroll, true);
  window.removeEventListener('resize', onResize);
});

document.addEventListener('pointerdown', onDocPointerdown, true);
onBeforeUnmount(() => {
  document.removeEventListener('pointerdown', onDocPointerdown, true);
  window.removeEventListener('scroll', onScroll, true);
  window.removeEventListener('resize', onResize);
});

defineExpose({ open: show, close: () => hide(false), toggle });
</script>

<template>
  <span ref="triggerEl" class="ws-menu-anchor" @keydown="e => { if (e.key === 'ArrowDown' && !open) { e.preventDefault(); show(); } }">
    <slot name="trigger" :toggle="toggle" :open="open" />
  </span>
  <Teleport to="body">
    <Transition :name="isMobile ? 'ws-sheet' : 'ws-menu'">
      <div v-if="open" ref="menuEl" class="ws-menu" :class="{ 'ws-menu--sheet': isMobile }"
           :style="[{ zIndex: z }, style]" role="menu" @keydown="onMenuKeydown">
        <slot :close="() => hide(false)" />
      </div>
    </Transition>
  </Teleport>
</template>

<style scoped>
.ws-menu-anchor { display: inline-flex; min-width: 0; }

.ws-menu {
  position: fixed; z-index: var(--ws-z-dropdown);
  min-width: 220px; max-height: min(60vh, 420px); overflow-y: auto; overflow-x: hidden;
  background: var(--ws-surface);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg);
  box-shadow: var(--ws-shadow-menu);
  padding: 6px;
}
.ws-menu:not(.ws-menu--sheet) { transform-origin: top; }

/* desktop open animation: fade + 6px drop (the mockup's .show) */
.ws-menu-enter-active { transition: opacity var(--ws-dur-base) ease, transform var(--ws-dur-base) ease; }
.ws-menu-leave-active { transition: opacity var(--ws-dur-fast) ease, transform var(--ws-dur-fast) ease; }
.ws-menu-enter-from, .ws-menu-leave-to { opacity: 0; transform: translateY(-6px) !important; }
.ws-menu-enter-to, .ws-menu-leave-from { opacity: 1; }

/* mobile: bottom sheet */
@media (max-width: 640px) {
  .ws-menu--sheet {
    left: 8px; right: 8px; bottom: calc(8px + env(safe-area-inset-bottom, 0px));
    top: auto !important; transform: none !important;
    max-height: 65dvh; min-width: 0;
  }
  .ws-sheet-enter-active { transition: transform var(--ws-dur-collapse) var(--ws-ease-out), opacity var(--ws-dur-base) ease; }
  .ws-sheet-leave-active { transition: transform var(--ws-dur-base) ease, opacity var(--ws-dur-fast) ease; }
  .ws-sheet-enter-from, .ws-sheet-leave-to { opacity: 0; transform: translateY(16px) !important; }
  .ws-sheet-enter-to, .ws-sheet-leave-from { opacity: 1; }
}
</style>
