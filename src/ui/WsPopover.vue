<script setup>
import { ref, nextTick, onBeforeUnmount, useTemplateRef } from 'vue';

defineOptions({ inheritAttrs: false });

const emit = defineEmits(['show', 'hide']);
const visible = ref(false);
const panelEl = useTemplateRef('panelEl');
const pos = ref({ top: '0px', left: '0px' });

function positionNear(anchorEl) {
  if (!anchorEl?.getBoundingClientRect) return;
  const rect = anchorEl.getBoundingClientRect();
  const panel = panelEl.value;
  const pw = panel?.offsetWidth || 380;
  const ph = panel?.offsetHeight || 320;
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  let left = Math.max(8, Math.min(rect.left, vw - pw - 8));
  let top = rect.top - ph - 8;
  if (top < 8) top = Math.min(rect.bottom + 8, vh - ph - 8);
  pos.value = { top: `${Math.max(8, top)}px`, left: `${left}px` };
}

function onDocPointerDown(e) {
  if (!visible.value) return;
  if (panelEl.value?.contains(e.target)) return;
  hide();
}

function onDocKey(e) {
  if (e.key === 'Escape' && visible.value) {
    e.preventDefault();
    hide();
  }
}

function bindListeners() {
  document.addEventListener('pointerdown', onDocPointerDown, true);
  document.addEventListener('keydown', onDocKey);
}

function unbindListeners() {
  document.removeEventListener('pointerdown', onDocPointerDown, true);
  document.removeEventListener('keydown', onDocKey);
}

function show(event, target) {
  const anchor = target || event?.currentTarget || event?.target || null;
  visible.value = true;
  bindListeners();
  emit('show');
  nextTick(() => positionNear(anchor));
}

function hide() {
  if (!visible.value) return;
  visible.value = false;
  unbindListeners();
  emit('hide');
}

function toggle(event, target) {
  if (visible.value) hide();
  else show(event, target);
}

onBeforeUnmount(unbindListeners);

defineExpose({ show, hide, toggle, visible });
</script>

<template>
  <Teleport to="body">
    <div v-if="visible" ref="panelEl" v-bind="$attrs" class="ws-popover" :style="pos">
      <div class="ws-popover-content">
        <slot />
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.ws-popover {
  position: fixed; z-index: var(--ws-z-popover, 1100);
  width: min(92vw, 25rem); max-height: 62vh;
  background: var(--ws-surface); color: var(--ws-ink);
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg, 10px);
  box-shadow: var(--ws-shadow-lg, 0 16px 40px rgba(0, 0, 0, 0.2));
  overflow: hidden;
}
.ws-popover-content { padding: 0; }
</style>
