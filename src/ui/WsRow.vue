<!--
  WsRow — the ONE list-row pattern the whole app is built from
  (reference: .row anatomy — status · verb · target chip · meta · spacer ·
  dur · chevron — reused for conversations, files, tasks, skills, agents).

  Slots:
    leading   — status/avatar/icon (16px zone)
    title     — primary label (13px/500 ink)
    chip      — mono target chip (surface-100, 4px radius)
    meta      — trailing text right of chip (12px mono muted)
    default   — optional middle filler (rare)
    trailing  — right side: duration/meta/actions
    expand    — collapsible body below (chevron auto-appears)
  Events: click (row), toggle (expand chevron).

  Desktop rows are 38px min-height like the reference .row; touch devices
  grow to 44px (Apple HIG tap target).
-->
<script setup>
import WsCollapse from './WsCollapse.vue';

defineProps({
  active: { type: Boolean, default: false },
  expandable: { type: Boolean, default: false },
});
const emit = defineEmits(['click', 'toggle']);
const expanded = defineModel('expanded', { type: Boolean, default: false });

function onToggle(e) {
  e.stopPropagation();
  expanded.value = !expanded.value;
  emit('toggle', expanded.value);
}
</script>

<template>
  <div class="ws-row" :class="{ active }" :data-open="expandable ? String(expanded) : undefined"
       role="button" tabindex="0"
       @click="emit('click', $event)"
       @keydown.enter.prevent="emit('click', $event)"
       @keydown.space.prevent="emit('click', $event)">
    <div class="ws-row-main">
      <span v-if="$slots.leading" class="ws-row-leading"><slot name="leading" /></span>
      <span v-if="$slots.title" class="ws-row-title ws-truncate"><slot name="title" /></span>
      <span v-if="$slots.chip" class="ws-row-chip"><slot name="chip" /></span>
      <span v-if="$slots.meta" class="ws-row-meta"><slot name="meta" /></span>
      <span class="ws-row-spacer" />
      <slot />
      <span v-if="$slots.trailing" class="ws-row-trailing"><slot name="trailing" /></span>
      <button v-if="expandable" type="button" class="ws-row-chev" :aria-expanded="String(expanded)"
              :aria-label="expanded ? 'Collapse' : 'Expand'" @click="onToggle">
        <svg class="ws-chev" :data-open="String(expanded)" viewBox="0 0 16 16" width="14" height="14"
             fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3.5l4.5 4.5L6 12.5" /></svg>
      </button>
    </div>
    <WsCollapse v-if="expandable" :open="expanded">
      <div class="ws-row-body"><slot name="expand" /></div>
    </WsCollapse>
  </div>
</template>

<style scoped>
.ws-row { border-radius: var(--ws-radius-sm); }
.ws-row-main {
  display: flex; align-items: center; gap: 10px;
  width: 100%; min-height: var(--ws-row-h); padding: 8px 10px;
  border-radius: var(--ws-radius-sm);
  font-size: var(--ws-fs-13); color: var(--ws-muted); text-align: left;
  cursor: pointer; background: none; border: 0;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.ws-row:hover .ws-row-main, .ws-row-main:focus-visible { background: var(--ws-surface-50); color: var(--ws-ink); }
.ws-row-main:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; }
.ws-row.active .ws-row-main { background: var(--ws-surface-100); color: var(--ws-ink); font-weight: 500; }

.ws-row-leading { flex: none; width: 16px; display: inline-grid; place-items: center; }
.ws-row-title { flex: none; max-width: 100%; font-weight: 500; }
.ws-row.active .ws-row-title { color: var(--ws-ink); }
.ws-row-chip {
  min-width: 0; max-width: 32ch; padding: 1px 6px; border-radius: var(--ws-radius-sm);
  background: var(--ws-surface-100); color: var(--ws-muted);
  font: 400 var(--ws-fs-12)/1.6 var(--ws-font-mono);
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.ws-row-meta { flex: none; font: 400 var(--ws-fs-12) var(--ws-font-mono); color: var(--ws-muted); }
.ws-row-spacer { flex: 1; }
.ws-row-trailing { display: inline-flex; align-items: center; gap: 8px; flex: none;
  font-size: var(--ws-fs-12); font-variant-numeric: tabular-nums; color: var(--ws-muted); }
.ws-row-chev { flex: none; width: 14px; height: 14px; color: var(--ws-muted); background: none; border: 0; padding: 0; display: grid; place-items: center; }
.ws-row[data-open='true'] .ws-row-main { background: none; }
.ws-row-body { padding: 2px 2px 14px 26px; font-size: var(--ws-fs-13); color: var(--ws-muted); }

@media (hover: none) { .ws-row-main { min-height: 44px; } }
</style>
