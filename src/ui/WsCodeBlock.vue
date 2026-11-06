<!--
  WsCodeBlock — the code/terminal body (reference: pre.code / pre.term):
  code-bg fill, 6px radius, 12px/1.65 Geist Mono, 200px scroll cap,
  ws-tok-* syntax classes. Optional filename header with copy button
  (reference: .file-head + .icon-btn, "Copied" label for 1.4s).
-->
<script setup>
import { computed, ref } from 'vue';
import WsIcon from './WsIcon.vue';

const props = defineProps({
  code: { type: String, default: '' },
  /** terminal renders the muted `$ cmd` prompt line styling */
  variant: { type: String, default: 'code' }, // code | terminal
  file: { type: String, default: '' },
});
const copied = ref(false);
const hasHead = computed(() => !!props.file);
async function copy() {
  try {
    await navigator.clipboard.writeText(props.code);
    copied.value = true;
    setTimeout(() => { copied.value = false; }, 1400);
  } catch { /* denied */ }
}
</script>

<template>
  <!-- variant prop was DEAD CODE: the class was never bound, so
       .ws-code--terminal (pre-wrap, prompt styling) never applied and
       terminal bodies overflowed horizontally under the copy overlay. -->
  <div class="ws-code" :class="`ws-code--${variant}`">
    <div v-if="hasHead" class="ws-code-head">
      <span class="ws-code-name ws-truncate">{{ file }}</span>
      <button type="button" class="ws-code-copy" :aria-label="copied ? 'Copied' : 'Copy code'"
              :data-copied="copied ? '' : undefined" @click="copy">
        <WsIcon :name="copied ? 'check' : 'copy'" :size="14" />
        <span class="ws-code-copy-lbl">Copied</span>
      </button>
    </div>
    <pre class="ws-code-pre" tabindex="0"><code><slot>{{ code }}</slot></code></pre>
  </div>
</template>

<style scoped>
.ws-code { min-width: 0; }
.ws-code-head { display: flex; align-items: center; gap: 8px; margin-bottom: 6px;
  font: 400 12px var(--ws-font-mono); }
.ws-code-name { flex: 1; color: var(--ws-muted); }
.ws-code-copy {
  display: inline-flex; align-items: center; gap: 4px; height: 24px; padding: 0 6px;
  border: 0; border-radius: var(--ws-radius-sm); background: none;
  color: var(--ws-muted); font-size: var(--ws-fs-12); cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.ws-code-copy:hover { background: var(--ws-surface-100); color: var(--ws-ink); }
.ws-code-copy:active { color: var(--ws-primary); }
.ws-code-copy-lbl { display: none; }
.ws-code-copy[data-copied] .ws-code-copy-lbl { display: inline; }
.ws-code-pre {
  margin: 0; padding: 10px 12px; max-height: 200px; overflow: auto;
  border-radius: var(--ws-radius-md);
  background: var(--ws-code-bg); color: var(--ws-ink);
  font: 400 13px/1.65 var(--ws-font-mono); tab-size: 2;
}
.ws-code--terminal .ws-code-pre { white-space: pre-wrap; word-break: break-word; }
</style>
