<!--
  WsDock — the right-side panel frame every workspace tool docks into
  (reference: a 360px column beside the rail, header = 48px like the top nav,
  11px uppercase label, icon actions, hairline separators).

  One dock zone, exclusive content: the panel host shows AT MOST one panel
  at a time (width animation 280ms). Mobile (≤900px): full-screen sheet
  with the same header and a back/close affordance.

  Slots: default = panel content; #actions = header-right icon buttons.
  Width + open are controlled by the parent (WsRail drives them).
-->
<script setup>
defineProps({
  open: { type: Boolean, default: false },
  width: { type: Number, default: 360 },
});
defineEmits(['close']);
</script>

<template>
  <div class="ws-dock" :class="{ open }" :style="{ '--dock-w': width + 'px' }" :data-open="String(open)">
    <div class="ws-dock-panel" role="complementary">
      <!-- The frame head renders only when the host supplies head/actions
           content; panels carry their own headers and pass only the close
           affordance, which then lives in the panel's own header row
           (no double header). -->
      <header v-if="$slots.head || $slots.actions" class="ws-dock-head">
        <slot name="head" />
        <span class="ws-dock-actions"><slot name="actions" />
          <WsIconButton icon="times" label="Close panel" @click="$emit('close')" />
        </span>
      </header>
      <!-- No floating close: WsPanel carries its own 'Hide panel' button in
         its header (a second close affordance would duplicate it). Bare
         WsDock users (no head/actions slots) get the floating button. -->
    <button v-if="!($slots.head || $slots.actions) && !$slots.default" type="button"
            class="ws-dock-close" aria-label="Close panel" title="Close panel"
            @click="$emit('close')">
      <WsIcon name="times" :size="14" />
    </button>
    <div class="ws-dock-body ws-scroll-thin"><slot /></div>
    </div>
  </div>
</template>

<script>
import WsIconButton from './WsIconButton.vue';
import WsIcon from './WsIcon.vue';
export default { components: { WsIconButton, WsIcon } };
</script>

<style scoped>
.ws-dock { position: relative; height: 100%; width: 0; flex: none; overflow: visible; }
.ws-dock-panel {
  position: absolute; top: 0; right: 0; bottom: 0;
  width: var(--dock-w);
  transform: translateX(12px); opacity: 0; pointer-events: none;
  background: var(--ws-surface); border-left: 1px solid var(--ws-border);
  display: flex; flex-direction: column; min-width: 0;
  transition: transform var(--ws-dur-collapse) var(--ws-ease-out), opacity var(--ws-dur-collapse) var(--ws-ease-out);
}
.ws-dock.open { width: var(--dock-w); }
.ws-dock.open .ws-dock-panel { transform: none; opacity: 1; pointer-events: auto; }

.ws-dock-head {
  height: var(--ws-topnav-h); flex: none; padding: 0 6px 0 16px;
  border-bottom: 1px solid var(--ws-border);
  display: flex; align-items: center; gap: 10px; min-width: 0;
}
.ws-dock-head :deep(.ws-dock-title) {
  flex: 1; min-width: 0;
  font-size: var(--ws-fs-11); font-weight: 600; text-transform: uppercase;
  letter-spacing: .05em; color: var(--ws-muted);
}
.ws-dock-actions { display: flex; align-items: center; gap: 2px; flex: none; }
.ws-dock-body { flex: 1; min-height: 0; overflow-y: auto; overflow-x: hidden; }
.ws-dock-close {
  position: absolute; top: 10px; right: 10px; z-index: 2;
  width: 28px; height: 28px; display: grid; place-items: center;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-muted); cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.ws-dock-close:hover { background: var(--ws-surface-50); color: var(--ws-ink); }

/* mobile: full-screen sheet */
@media (max-width: 900px) {
  .ws-dock { position: fixed; inset: 0; z-index: var(--ws-z-dock); width: 0 !important; }
  .ws-dock-panel {
    position: fixed; inset: 0; width: 100% !important;
    transform: translateY(12px);
    border-left: 0;
    padding-bottom: env(safe-area-inset-bottom, 0px);
  }
  .ws-dock.open .ws-dock-panel { transform: none; }
}
</style>
