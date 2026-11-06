<!--
  WsMenuItem — one action row inside WsMenu (reference: dashboard .dropdown-item).
  13px ink text, icon muted, hover = surface-50 wash; disabled supported.
  Keyboard focusable (roving handled by WsMenu). role=menuitem.
-->
<script setup>
import WsIcon from './WsIcon.vue';

defineProps({
  icon: { type: String, default: '' },
  disabled: { type: Boolean, default: false },
});
const emit = defineEmits(['click']);
</script>

<template>
  <button class="ws-menu-item" role="menuitem" :disabled="disabled || undefined"
          @click="e => !disabled && emit('click', e)">
    <slot name="icon">
      <WsIcon v-if="icon" :name="icon" :size="14" class="ws-menu-item-icon" />
    </slot>
    <span class="ws-menu-item-label ws-truncate"><slot /></span>
    <slot name="trailing" />
  </button>
</template>

<style scoped>
.ws-menu-item {
  width: 100%; display: flex; align-items: center; gap: 8px;
  padding: 8px 10px; background: none; border: 0; border-radius: var(--ws-radius-sm);
  text-align: left; font-size: var(--ws-fs-13); color: var(--ws-ink); cursor: pointer;
  transition: background var(--ws-dur-fast) ease;
}
.ws-menu-item:hover:not(:disabled) { background: var(--ws-surface-50); }
.ws-menu-item:focus-visible { outline: none; background: var(--ws-surface-50); }
.ws-menu-item:disabled { opacity: .5; cursor: not-allowed; }
.ws-menu-item-icon { color: var(--ws-muted); }
.ws-menu-item-label { flex: 1; min-width: 0; }
</style>
