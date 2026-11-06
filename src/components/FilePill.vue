<!--
  FilePill — workspace-path affordance inside model prose. Emitted as a
  <file-pill path="…" kind="…" accent="…"> custom tag by wrapWorkspacePaths
  (utils/markdown.js) and mapped here via the library's components prop.
  Same element contract as the old v-html pill (.file-pill-inline +
  data-file-path + role/tabindex) so the row's delegation opens the preview
  dock and ajelix.css styles apply unchanged.
-->
<script setup>
import { computed } from 'vue';
import { chipArtOf } from '../utils/fileIcon.js';

const props = defineProps({
  node: { type: Object, default: null },      // Comark element tuple
  path: { type: String, default: '' },
  kind: { type: String, default: 'file' },
  accent: { type: String, default: '#715cf7' },
  attrs: { type: Object, default: () => ({}) },
});

const pPath = computed(() => props.path || props.attrs?.path || props.node?.attributes?.path || '');
const pKind = computed(() => props.kind || props.attrs?.kind || 'file');
const pAccent = computed(() => props.accent || props.attrs?.accent || '#715cf7');
const safeDecode = (p) => { try { return decodeURIComponent(p); } catch { return p; } };
const name = computed(() => safeDecode(pPath.value).replace(/\\/g, '/').replace('/mnt/workspace/', '').replace('/mnt/', '').split('/').pop());
// The tag's CHILD TEXT is the label (markdown.js emits it as the basename);
// fall back to the path basename when the library passes no children.
const label = computed(() => {
  const kids = props.node?.children;
  if (Array.isArray(kids) && kids.length) return kids.map(k => (typeof k === 'string' ? k : k?.content ?? '')).join('').trim();
  if (typeof kids === 'string' && kids.trim()) return kids.trim();
  return name.value;
});
</script>

<template>
  <span class="file-pill-inline" :data-file-path="pPath" role="button" tabindex="0" :title="'Open ' + name"
        :data-kind="pKind" :style="{ '--pill-accent': pAccent }">
    <svg class="kind-art" viewBox="0 0 24 24" fill="none" v-html="chipArtOf(name)"></svg>{{ label }}
  </span>
</template>
