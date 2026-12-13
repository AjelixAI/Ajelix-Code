<!--
  ArtifactChip — the hoisted-code-block affordance, extracted from the old
  StreamingMarkdown template. Same element contract as before (classes,
  data-lc, tabindex) so:
    • the row's useProseDelegation click/keydown delegation opens the
      preview dock exactly as with the settled chips
    • ajelix.css .artifact-chip styles apply unchanged
    • press-dip / hover animations behave identically
  Used both mid-stream (streaming=1: meta shows "Generating… N lines" off
  the live store entry) and settled (meta shows the line count).
-->
<script setup>
import { computed } from 'vue';
import { artifactOf } from '../utils/markdown.js';
import WsIcon from '../ui/WsIcon.vue';
import { langLabel } from '../utils/format.js';

import UiSpinner from './UiSpinner.vue';

const props = defineProps({
  node: { type: Object, default: null },      // Comark element tuple (library injects)
  hash: { type: String, default: '' },        // <artifact hash="…"> attr
  streaming: { type: String, default: '' },
  attrs: { type: Object, default: () => ({}) },
});

const hc = computed(() => props.hash || props.attrs?.hash || props.node?.attributes?.hash || '');
const live = computed(() => artifactOf(hc.value) || {});
const title = computed(() => live.value.title || langLabel(live.value.lang) || 'Code');
const lines = computed(() => (live.value.code ? live.value.code.split('\n').length : 0));
const isStreaming = computed(() => props.streaming === '1' || !!live.value.streaming);
const meta = computed(() => (isStreaming.value ? (lines.value > 1 ? `Generating… ${lines.value} lines` : 'Generating…') : (lines.value > 1 ? `${lines.value} lines` : langLabel(live.value.lang) || '')));
</script>

<template>
  <article class="artifact-chip art-chip press-dip" tabindex="0"
           :data-lc="hc" :aria-label="title ? 'Open in preview: ' + title : 'Open in preview'"
           title="Open in preview">
    <!-- TODO-icon: no registry match (artifact code glyph) -->
    <svg class="art-glyph" viewBox="0 0 24 24" fill="none" stroke="currentColor" aria-hidden="true">
      <g stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">
        <path d="M10.5 8.5l-3 3.5 3 3.5" />
        <path d="M13.5 8.5l3 3.5-3 3.5" />
      </g>
    </svg>
    <span class="art-body">
      <span class="art-title">{{ title }}</span>
      <span class="art-meta">{{ meta }}</span>
    </span>
    <span v-if="!isStreaming" class="art-preview">Preview<WsIcon name="arrow-up-right" :size="12" /></span>
    <!-- TODO-icon: no registry match (custom spinner) -->
    <UiSpinner v-if="isStreaming" :size="14" />
  </article>
</template>
