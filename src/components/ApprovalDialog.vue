<script setup>
import { computed } from 'vue';
import { WsButton, WsDialog } from '../ui/index.js';

const props = defineProps({
  requests: { type: Array, default: () => [] },
  busyId: { type: String, default: '' },
});
const emit = defineEmits(['resolve']);
const current = computed(() => props.requests[0] || null);
</script>

<template>
  <WsDialog :open="!!current" :dismissible="false" :hide-close="true" width="520px">
    <template #title>
      <span>Approve {{ current?.tool || 'tool' }} action</span>
      <span v-if="requests.length > 1" class="approval-queue">+{{ requests.length - 1 }} more</span>
    </template>
    <p class="approval-copy">The agent wants to perform this action in your workspace:</p>
    <pre class="approval-summary">{{ current?.summary }}</pre>
    <p class="approval-note">Review the action before allowing it. Nothing runs until you choose.</p>
    <template #footer>
      <WsButton variant="ghost" :disabled="!!busyId" @click="emit('resolve', current, false)">
        {{ busyId === current?.requestId ? 'Working…' : 'Deny' }}
      </WsButton>
      <WsButton variant="primary" :disabled="!!busyId" @click="emit('resolve', current, true)">
        {{ busyId === current?.requestId ? 'Allowing…' : 'Allow' }}
      </WsButton>
    </template>
  </WsDialog>
</template>

<style scoped>
.approval-queue { margin-left: 8px; color: var(--ws-muted); font-size: var(--ws-fs-12); font-weight: 400; }
.approval-copy, .approval-note { margin: 0 0 12px; color: var(--ws-muted); font-size: var(--ws-fs-14); line-height: 1.5; }
.approval-summary {
  margin: 0 0 12px; padding: 12px; max-height: 240px; overflow: auto; white-space: pre-wrap;
  overflow-wrap: anywhere; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
  background: var(--ws-surface-100); color: var(--ws-ink); font: 12px/1.5 var(--ws-font-mono);
}
</style>
