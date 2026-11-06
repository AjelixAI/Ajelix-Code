<!--
  MonacoEditor — the Vue-native wrapper for in-preview editing.
  ONE component owns the editor lifecycle: mount → create → value sync →
  dispose. Monaco itself is a DYNAMIC import (defineAsyncComponent in the
  host, same pattern as PdfViewer) — non-editor users never download the
  ~1.5MB chunk. Workers ride Vite's ?worker plugin (blob-URL harness below),
  no CDN, no global require.config (that was the B2C pattern; this is the
  native equivalent).
-->
<script setup>
import { ref, watch, onMounted, onBeforeUnmount, useTemplateRef } from 'vue';
defineOptions({ inheritAttrs: false });
// ?worker&url: a plain hashed URL served from /assets — the worker loads as a
// classic script, no blob/importScripts harness. The blob approach crashes
// language workers (tsMode → FileAccessImpl.toUri: Cannot read 'toUrl' of
// undefined) because the in-worker AMD loader can't resolve its own URL
// through the blob.
import editorWorkerUrl from 'monaco-editor/esm/vs/editor/editor.worker.js?worker&url';
import tsWorkerUrl from 'monaco-editor/esm/vs/language/typescript/ts.worker.js?worker&url';
const props = defineProps({
  value: { type: String, default: '' },
  language: { type: String, default: 'plaintext' },
  // Extra monaco options (host may pass readOnly, fontSize, …).
  options: { type: Object, default: () => ({}) },
});
const emit = defineEmits(['update:value']);

const host = useTemplateRef('host');
const failed = ref(false);
let editor = null;
let monaco = null;
let suppress = false;   // programmatic setValue → don't echo an update back

// Vite-native worker wiring: the ?worker import (bundled chunk, hashed URL —
// no CDN, no global require.config). Set once per page; every editor
// instance shares it.
function ensureWorkerEnv() {
  if (self.MonacoEnvironment) return;
  self.MonacoEnvironment = {
    getWorkerUrl() { return editorWorkerUrl; },
    // Language features (javascript/typescript) spawn the TS worker.
    getWorker(workerId, label) {
      return new Worker(label === 'typescript' || label === 'javascript' ? tsWorkerUrl : editorWorkerUrl,
        { type: 'classic' });
    },
  };
}

onMounted(async () => {
  try {
    ensureWorkerEnv();
    const mod = await import('monaco-editor');
    monaco = mod;
    editor = monaco.editor.create(host.value, {
      value: props.value,
      language: props.language,
      automaticLayout: true,
      minimap: { enabled: false },
      fontSize: 12.5,
      scrollBeyondLastLine: false,
      wordWrap: 'on',
      padding: { top: 8, bottom: 8 },
      ...props.options,
    });
    editor.onDidChangeModelContent(() => {
      if (suppress) return;
      emit('update:value', editor.getValue());
    });
  } catch {
    // Chunk fetch failed (offline): the host keeps its plain-text fallback.
    failed.value = true;
  }
});

// External value changes (file switch while the editor is mounted).
watch(() => props.value, (v) => {
  if (!editor || editor.getValue() === v) return;
  suppress = true;
  editor.setValue(v ?? '');
  suppress = false;
});
watch(() => props.language, (lang) => {
  if (!editor || !monaco) return;
  monaco.editor.setModelLanguage(editor.getModel(), lang || 'plaintext');
});
watch(() => props.options, (o) => { editor?.updateOptions(o ?? {}); }, { deep: true });

onBeforeUnmount(() => {
  if (editor) { editor.dispose(); editor = null; }
});
</script>

<template>
  <!-- Failed chunk → plain textarea fallback (the save path stays usable;
       styling mirrors the editor chrome so the swap is visually quiet). -->
  <textarea v-if="failed" :value="value" class="monaco-fallback"
            aria-label="File content editor" spellcheck="false"
            @input="emit('update:value', $event.target.value)"></textarea>
  <!-- Fixed-height host: Monaco manages its own scrolling. -->
  <div v-show="!failed" ref="host" v-bind="$attrs" class="w-full h-full min-h-0" aria-label="Code editor"></div>
</template>

<style scoped>
/* Fallback textarea mirrors the editor chrome (token pass). */
.monaco-fallback {
  width: 100%; height: 100%; min-height: 0; resize: none;
  padding: 12px; border: 0; outline: none;
  background: var(--ws-surface); color: var(--ws-ink);
  font: 12.5px/1.6 var(--ws-font-mono);
}
</style>
