<script setup>
// SmAlertDialog — our design-system replacement for the library's builtin
// shadcn-styled Alert (the "Open external link?" confirm). Injected via the
// Markdown component's uiComponents prop so every surface (chat rows, file
// preview, playbook/skill dialogs) gets the SAME designed dialog.
// Contract (UIAlertProps): open (v-model), title, description, icon?,
// confirmText, cancelText + emits confirm/cancel — preserved verbatim.
// The library's link node passes a footer slot with its own shadcn-styled
// action buttons — we DELIBERATELY ignore it: the labels arrive as props
// (cancelText/confirmText) and our house footer renders them. Rendering the
// slot too produced two clashing button rows.
import { computed } from 'vue';
import { WsDialog, WsButton } from '../ui/index.js';

const props = defineProps({
  open: { type: Boolean, default: false },
  title: { type: String, default: '' },
  description: { type: String, default: '' },
  icon: { type: String, default: '' },
  confirmText: { type: String, default: '' },
  cancelText: { type: String, default: '' },
  zIndex: { type: Number, default: undefined },
});
const emit = defineEmits(['confirm', 'cancel', 'update:open']);

// WsDialog only emits `close` for user-initiated closes (backdrop/Escape),
// so Cancel and confirm need no @hide guard: each path emits its own event
// exactly once.
function onConfirm() {
  emit('confirm');
  emit('update:open', false);
}
function onCancel() { emit('cancel'); emit('update:open', false); }
// The WsDialog cross/backdrop/Escape path emits `close`. This handler only
// emitted `cancel` and never cleared `open`, so the dialog could not be
// dismissed with the cross (the Cancel button worked because it emits both).
function onClose() { onCancel(); }

const visible = computed({
  get: () => props.open,
  set: (v) => { if (!v) emit('update:open', false); },
});
</script>

<template>
  <WsDialog :open="visible" width="384px" @close="onClose">
    <template #title>{{ title }}</template>

    <p v-if="description" class="sm-alert-desc">{{ description }}</p>
    <slot />

    <template #footer>
      <WsButton variant="secondary" size="lg" @click="onCancel">
        {{ cancelText || 'Cancel' }}
      </WsButton>
      <WsButton variant="danger" size="lg" @click="onConfirm">
        {{ confirmText || 'Confirm' }}
      </WsButton>
    </template>
  </WsDialog>
</template>

<style scoped>
.sm-alert-desc { margin: 0; font-size: var(--ws-fs-13); color: var(--ws-muted); line-height: 1.5; }
</style>
