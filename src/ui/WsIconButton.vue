<!--
  WsIconButton — square quiet icon button (reference: .tool-icon-btn,
  .icon-btn, nav chevron buttons): 28px square (24px small), 6px radius,
  muted icon, hover wash. `danger` turns hover red (destructive actions).
  PrimeVue tooltip is immediate (`showDelay: 0`) and carries the label prop.
-->
<script setup>
import { computed } from 'vue';
import WsIcon from './WsIcon.vue';

const props = defineProps({
  icon: { type: String, required: true },
  size: { type: [Number, String], default: undefined },
  small: { type: Boolean, default: false },
  danger: { type: Boolean, default: false },
  label: { type: String, required: true },
  // Declared so the button is natively disabled AND visibly so. Call sites
  // already passed :disabled and it fell through $attrs — the <button> was
  // disabled (browsers drop clicks on it) but it looked enabled, so a blocked
  // action read as a broken button.
  disabled: { type: Boolean, default: false },
});
const emit = defineEmits(['click']);
// Glyph scale: 14px standard tier in both box sizes (24px small, 28px
// regular). Explicit size prop wins.
const iconSize = computed(() => props.size ?? 14);
</script>

<template>
  <!-- `title` is NOT redundant with the PrimeVue tooltip: it is the native
       fallback when the tooltip plugin is absent, and the stable hook tests
       query (button[title="…"]). Without it every icon button was anonymous
       to the suite and had no native tooltip. -->
  <button type="button" class="ws-iconbtn" :class="{ small, danger }"
          :disabled="disabled"
          :title="label" v-tooltip.bottom="{ value: label, showDelay: 0 }" :aria-label="label"
          @click="e => emit('click', e)">
    <slot name="icon">
      <WsIcon :name="icon" :size="iconSize" />
    </slot>
  </button>
</template>

<style scoped>
.ws-iconbtn:disabled { opacity: .45; cursor: not-allowed; }
.ws-iconbtn:disabled:hover { background: none; color: var(--ws-muted); }
.ws-iconbtn {
  display: inline-grid; place-items: center; width: 28px; height: 28px; flex: none;
  border: 0; border-radius: var(--ws-radius-md); background: none; padding: 0;
  color: var(--ws-muted); cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.ws-iconbtn:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.ws-iconbtn:active { transform: scale(.94); }
.ws-iconbtn.small { width: 24px; height: 24px; border-radius: var(--ws-radius-sm); }
.ws-iconbtn.danger:hover { color: var(--ws-error); background: color-mix(in srgb, var(--ws-error) 8%, transparent); }
@media (hover: none) { .ws-iconbtn { width: 36px; height: 36px; } }
</style>
