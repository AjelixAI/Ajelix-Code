<!--
  WsStatusIcon — the one status glyph used by tool groups, steps, task
  lists, panel rows (reference: .status / STATUS_ICON set).

  States: pending (muted circle) · running (primary spinner) · done
  (primary check — the dashboard's .step[data-status=done] .status color)
  · error (red X).
-->
<script setup>
import { computed } from 'vue';

const props = defineProps({
  state: { type: String, default: 'done' }, // pending | running | done | error
  size: { type: [Number, String], default: 14 },
});
const px = computed(() => `${Number(props.size)}px`);
</script>

<template>
  <span class="ws-status" :data-st="state" :style="{ width: px, height: px }" aria-hidden="true">
    <svg v-if="state === 'running'" class="ws-spin" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><circle cx="8" cy="8" r="5.5" opacity=".25" /><path d="M8 2.5a5.5 5.5 0 015.5 5.5" /></svg>
    <svg v-else-if="state === 'done'" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8.5l3 3 6-7" /></svg>
    <svg v-else-if="state === 'error'" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><circle cx="8" cy="8" r="5.75" /><path d="M6 6l4 4M10 6l-4 4" /></svg>
    <svg v-else viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6"><circle cx="8" cy="8" r="5.25" /></svg>
  </span>
</template>

<style scoped>
.ws-status { display: inline-grid; place-items: center; flex: none; color: var(--ws-muted); }
.ws-status svg { width: 100%; height: 100%; }
.ws-status[data-st='running'], .ws-status[data-st='done'] { color: var(--ws-primary); }
.ws-status[data-st='error'] { color: var(--ws-error); }
</style>
