<!--
  WsDialog — the modal primitive (reference: dashboard .modal-backdrop/.modal-card).

  Desktop: centered 440px card, 10px radius, modal shadow, backdrop
  rgba(0,0,0,.4) + 2px blur; scale .95 → 1 with 200ms expo-out.
  Mobile (≤640px): bottom sheet — full-width, top-rounded, slide-up,
  scrollable, safe-area bottom padding.

  A11y: role=dialog + aria-modal, labelled by the header title (use the
  #title slot), focus moves to the card on open, Escape closes, focus
  trapped inside while open, focus restored to the opener on close.
  Body scroll locks while open.

  Slots: title, header-actions (right of title), default (body),
  footer (right-aligned actions on the surface-50 band).
-->
<script setup>
import { nextTick, onBeforeUnmount, ref, watch } from 'vue';

const props = defineProps({
  /** Controlled visibility. */
  open: { type: Boolean, default: false },
  /** Max content width (desktop), default 440px per reference. */
  width: { type: String, default: '440px' },
  /** Close on backdrop click. */
  dismissible: { type: Boolean, default: true },
  /** Plain-string title (alternative to the #title slot). Passing it as an
      attribute was silently DROPPED before — the Vue
      "Extraneous non-props attributes (title)" warning — leaving dialogs
      with an empty header band and no close button. */
  title: { type: String, default: '' },
  /** Hide the ✕ header button (rare: e.g. blocking progress dialogs). */
  hideClose: { type: Boolean, default: false },
});

const emit = defineEmits(['close']);
const titleId = `ws-dialog-title-${Math.random().toString(36).slice(2, 8)}`;

// Dialogs stack (Workspaces manager → New workspace child). One shared
// z-index made DOM order decide, so the OLDER dialog could cover the one
// just opened. Each open takes the next slot: last-opened paints on top.
//
// The seed is the modal layer itself (200), NOT 0. Starting at 0 gave the
// FIRST dialog an inline z-index of 1, which beat the stylesheet's
// --ws-z-modal: 200 — so a dialog opened over the app shell painted UNDER the
// topnav (50) and the sidebar (40).
const zStack = (window.__wsDialogZ ||= { n: 200, top: 0 });
const z = ref(0);
const cardEl = ref(null);
let lastActive = null;
let mqSheet = null;

const isSheet = ref(false);
function onMq(e) { isSheet.value = e.matches; }

watch(() => props.open, async (v) => {
  if (typeof window === 'undefined') return;
  if (v) {
    z.value = ++zStack.n;
    zStack.top = z.value;
    mqSheet = window.matchMedia('(max-width: 640px)');
    isSheet.value = mqSheet.matches;
    mqSheet.addEventListener?.('change', onMq);
    lastActive = document.activeElement;
    document.body.style.overflow = 'hidden';
    await nextTick();
    cardEl.value?.focus?.({ preventScroll: true });
    window.addEventListener('keydown', onKey);
  } else {
    // Recompute top from remaining open dialogs (teleported, unmounted —
    // decrementing is enough because every open dialog holds a unique slot)
    if (zStack.top === z.value) zStack.top = Math.max(0, z.value - 1);
    z.value = 0;
    mqSheet?.removeEventListener?.('change', onMq);
    mqSheet = null;
    document.body.style.overflow = '';
    window.removeEventListener('keydown', onKey);
    lastActive?.focus?.({ preventScroll: true });
    lastActive = null;
  }
});

function onKey(e) {
  if (e.key === 'Escape') { e.stopPropagation(); emit('close'); return; }
  // focus trap: cycle Tab within the card
  if (e.key !== 'Tab' || !cardEl.value) return;
  const focusables = cardEl.value.querySelectorAll(
    'a[href], button:not([disabled]), textarea, input, select, [tabindex]:not([tabindex="-1"])');
  if (!focusables.length) return;
  const first = focusables[0], last = focusables[focusables.length - 1];
  if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
}

onBeforeUnmount(() => {
  document.body.style.overflow = '';
  window.removeEventListener('keydown', onKey);
  mqSheet?.removeEventListener?.('change', onMq);
});
</script>

<template>
  <Teleport to="body">
    <Transition name="ws-modal">
      <div v-if="open" class="ws-modal-backdrop" :style="{ zIndex: z || undefined }" @pointerdown.self="dismissible && emit('close')">
        <div ref="cardEl" class="ws-modal-card" role="dialog" aria-modal="true" :style="{ maxWidth: width }"
             :aria-labelledby="titleId" tabindex="-1">
          <header class="ws-modal-header">
            <h3 :id="titleId" class="ws-modal-title">
              <slot name="title">{{ props.title }}</slot>
            </h3>
            <div class="ws-modal-header-actions">
              <slot name="header-actions" />
              <button v-if="!hideClose" type="button" class="ws-modal-close ws-press"
                      aria-label="Close dialog" @click="dismissible && emit('close')">
                <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor"
                     stroke-width="1.6" stroke-linecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18" /></svg>
              </button>
            </div>
          </header>
          <div class="ws-modal-body"><slot /></div>
          <footer v-if="$slots.footer" class="ws-modal-footer"><slot name="footer" /></footer>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>

<style scoped>
.ws-modal-backdrop {
  position: fixed; inset: 0; z-index: var(--ws-z-modal);  /* fallback; inline stacking slot overrides */
  background: rgba(0, 0, 0, .4); backdrop-filter: blur(2px);
  display: grid; place-items: center; padding: 16px;
}
.ws-modal-card {
  background: var(--ws-surface);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg);
  width: 100%; box-shadow: var(--ws-shadow-modal);
  overflow: hidden;
  outline: none;
}
.ws-modal-header {
  padding: 16px 20px; border-bottom: 1px solid var(--ws-border);
  display: flex; align-items: center; justify-content: space-between; gap: 12px;
}
.ws-modal-close {
  display: grid; place-items: center; width: 24px; height: 24px;
  border: 0; border-radius: var(--ws-radius-sm); background: none; padding: 0;
  color: var(--ws-muted); cursor: pointer; flex: none;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.ws-modal-close:hover { background: var(--ws-surface-100); color: var(--ws-ink); }
.ws-modal-header-actions:empty { display: none; }
.ws-modal-title { margin: 0; font-size: var(--ws-fs-15); font-weight: 600; color: var(--ws-ink); }
.ws-modal-header-actions { display: flex; align-items: center; gap: 4px; flex: none; }
.ws-modal-body { padding: 20px; display: flex; flex-direction: column; gap: 14px; max-height: 70dvh; overflow-y: auto; overflow-x: hidden; font-size: var(--ws-fs-15); line-height: 1.55; }
.ws-modal-footer {
  padding: 12px 20px; border-top: 1px solid var(--ws-border);
  background: var(--ws-surface-50);
  display: flex; justify-content: flex-end; align-items: center; gap: 8px;
}

/* open/close: backdrop fade, card scale .95 → 1 (the mockup's .show) */
.ws-modal-enter-active { transition: opacity .2s ease; }
.ws-modal-enter-active .ws-modal-card { transition: transform .2s var(--ws-ease-out); }
.ws-modal-leave-active { transition: opacity .15s ease; }
.ws-modal-leave-active .ws-modal-card { transition: transform .15s ease; }
.ws-modal-enter-from, .ws-modal-leave-to { opacity: 0; }
.ws-modal-enter-from .ws-modal-card { transform: scale(.95); }
.ws-modal-leave-to .ws-modal-card { transform: scale(.97); }

/* phone: bottom sheet */
@media (max-width: 640px) {
  .ws-modal-backdrop { padding: 0; align-items: end; }
  .ws-modal-card { border-radius: var(--ws-radius-lg) var(--ws-radius-lg) 0 0; max-width: none !important; max-height: 88dvh; display: flex; flex-direction: column; }
  .ws-modal-card .ws-modal-body { flex: 1; max-height: none; }
  .ws-modal-enter-from .ws-modal-card { transform: translateY(24px); }
  .ws-modal-leave-to .ws-modal-card { transform: translateY(24px); }
  .ws-modal-footer { padding-bottom: calc(12px + env(safe-area-inset-bottom, 0px)); }
}
</style>
