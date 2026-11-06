<!--
  WsPanelEmpty — the shared empty state for right-dock panels
  (reference: the 'No files yet' pattern — centered faint icon, muted
  title, faint hint, optional single CTA button).

  Props: icon (WsIcon registry name), label, hint, ctaLabel, ctaVariant
  ('secondary' | 'primary'). Emits 'cta' when the button is pressed.
-->
<script setup>
import WsIcon from '../ui/WsIcon.vue';
import WsButton from '../ui/WsButton.vue';

defineProps({
  icon: { type: String, required: true },
  label: { type: String, required: true },
  hint: { type: String, default: '' },
  ctaLabel: { type: String, default: '' },
  ctaVariant: { type: String, default: 'secondary' }, // secondary | primary
});
const emit = defineEmits(['cta']);
</script>

<template>
  <div class="ws-empty">
    <span class="ws-empty-icon"><WsIcon :name="icon" :size="32" /></span>
    <p class="ws-empty-label">{{ label }}</p>
    <p v-if="hint" class="ws-empty-hint">{{ hint }}</p>
    <div v-if="ctaLabel" class="ws-empty-actions">
      <WsButton :variant="ctaVariant === 'primary' ? 'primary' : 'secondary'" size="md" @click="emit('cta')">
        {{ ctaLabel }}
      </WsButton>
    </div>
  </div>
</template>

<style scoped>
.ws-empty {
  display: flex; flex-direction: column; align-items: center;
  text-align: center; padding: 40px 16px;
}
.ws-empty-icon { display: grid; place-items: center; margin-bottom: 8px; color: var(--ws-muted); }
.ws-empty-label { margin: 0; font-size: var(--ws-fs-13); color: var(--ws-muted); }
.ws-empty-hint { margin: 6px 0 0; font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 1.5; }
.ws-empty-actions { margin-top: 14px; display: flex; gap: 8px; }
</style>
