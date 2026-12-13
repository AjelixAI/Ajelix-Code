<!--
  WsContextMenu — a right-click menu anchored to the POINTER.

  WsMenu positions itself against its trigger element, which is right for a
  dropdown but wrong for a context menu: the menu must appear where the user
  right-clicked, not under a button. This is that primitive.

  Rendered through <Teleport to="body">: the hosts that need it (the sidebar,
  the file panel) sit inside a CSS transform, and `position: fixed` inside a
  transformed ancestor resolves against that ancestor — a menu near the bottom
  would be clipped by the panel instead of the viewport.

  Usage:
    <WsContextMenu :open="ctxOpen" :x="x" :y="y" :items="items"
                   label="Chat actions" @select="run" @close="ctxOpen = false" />

  `items`: [{ key, label, icon?, danger?, separator? }]
  `select` receives the item, so the caller keeps one switch over its actions.
-->
<script setup>
import { computed } from 'vue';
import WsIcon from './WsIcon.vue';

const props = defineProps({
  open: { type: Boolean, default: false },
  x: { type: Number, default: 0 },
  y: { type: Number, default: 0 },
  items: { type: Array, default: () => [] },
  label: { type: String, default: 'Actions' },
});
const emit = defineEmits(['select', 'close']);

const ITEM_H = 37;    // measured item height incl. padding
const PAD = 12;       // card padding + a little breathing room

// Flip UP by anchoring to `bottom` rather than translateY(-100%): the enter
// animation ends at `transform: none`, which would override an inline
// translate and force every menu downward (cut off at the viewport bottom).
const style = computed(() => {
  const count = props.items.filter(i => !i.separator).length;
  const estH = count * ITEM_H + PAD;
  const flip = window.innerHeight - props.y < estH + PAD && props.y > estH + PAD;
  return flip
    ? { bottom: Math.max(8, window.innerHeight - props.y + 6) + 'px', left: props.x + 'px' }
    : { top: props.y + 6 + 'px', left: props.x + 'px' };
});
</script>

<template>
  <Teleport to="body">
    <div v-if="open" class="ws-ctx-scrim" @click="emit('close')" @contextmenu.prevent="emit('close')"></div>
    <div v-if="open" class="ws-ctx" :style="style" role="menu" :aria-label="label">
      <template v-for="(item, i) in items" :key="item.key || i">
        <div v-if="item.separator" class="ws-ctx-divider"></div>
        <button v-else type="button" class="ws-ctx-item" :class="{ danger: item.danger }"
                role="menuitem" @click="emit('select', item)">
          <WsIcon v-if="item.icon" :name="item.icon" :size="14" />
          {{ item.label }}
        </button>
      </template>
    </div>
  </Teleport>
</template>

<style scoped>
.ws-ctx-scrim { position: fixed; inset: 0; z-index: calc(var(--ws-z-dropdown) - 1); }
.ws-ctx {
  position: fixed; z-index: var(--ws-z-dropdown);
  min-width: 200px; max-height: min(60vh, 420px); overflow-y: auto; overflow-x: hidden;
  background: var(--ws-surface);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg);
  box-shadow: var(--ws-shadow-menu);
  padding: 6px;
  animation: wsCtxIn var(--ws-dur-base) var(--ws-ease-out) both;
}
@keyframes wsCtxIn { from { opacity: 0; transform: translateY(-6px); } to { opacity: 1; transform: none; } }
.ws-ctx-divider { height: 1px; background: var(--ws-border); margin: 4px 0; }
.ws-ctx-item {
  width: 100%; display: flex; align-items: center; gap: 8px;
  padding: 8px 10px; background: none; border: 0; border-radius: var(--ws-radius-sm);
  text-align: left; font-size: var(--ws-fs-13); color: var(--ws-ink); cursor: pointer;
  transition: background var(--ws-dur-fast) ease;
}
.ws-ctx-item:hover { background: var(--ws-surface-50); }
.ws-ctx-item.danger { color: var(--ws-error); }
.ws-ctx-item.danger:hover { background: color-mix(in srgb, var(--ws-error) 10%, transparent); }
</style>
