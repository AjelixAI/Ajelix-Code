<!--
  WsChip — the mono target chip (reference: .target / .proj-badge styles):
  surface-100 fill, 4px radius, 12px Geist Mono, muted ink, truncates at
  32ch with a native title tooltip carrying the full text.
-->
<script setup>
defineProps({
  /** Full text for the tooltip; defaults to slot content. */
  title: { type: String, default: '' },
});
</script>

<template>
  <code class="ws-chip" :title="title || undefined"><slot /></code>
</template>

<style scoped>
.ws-chip {
  display: inline-block; min-width: 0; max-width: 32ch;
  padding: 1px 6px; border-radius: var(--ws-radius-sm);
  background: var(--ws-surface-100); color: var(--ws-muted);
  font: 400 var(--ws-fs-12)/1.6 var(--ws-font-mono);
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
</style>
