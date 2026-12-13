<!--
  PromptDialog — branded single-field prompt (WsDialog + WsInput).
  Imperative API: const p = useTemplateRef('p'); const v = await p.value?.open({...});
  Resolves with the trimmed value, or null on cancel (Esc, Cancel button,
  backdrop click). WsDialog only emits `close` for user-initiated closes,
  so the promise settles exactly once per open — no PrimeVue-style hide
  storm to guard against.
-->
<script setup>
import { ref, useTemplateRef, useId, nextTick, watch } from 'vue';
import { WsDialog, WsButton, WsInput } from '../ui/index.js';

const visible = ref(false);
const value = ref('');
const input = useTemplateRef('input');
const inputId = useId();
const state = ref({ title: '', label: '', initial: '', okLabel: 'OK', placeholder: '' });
let resolveFn = null;

function open({ title, label, initial = '', okLabel = 'OK', placeholder = '' }) {
  state.value = { title, label, initial, okLabel, placeholder };
  value.value = initial;
  visible.value = true;
  return new Promise((resolve) => { resolveFn = resolve; });
}
function submit() { finish(value.value.trim()); }
function finish(result) {
  visible.value = false;
  if (resolveFn) { resolveFn(result); resolveFn = null; }
}

// WsDialog focuses the card one tick after open; stealing focus for the
// input must land AFTER that or the card focus wins. Two nextTicks make
// the ordering deterministic regardless of watcher registration order.
watch(visible, async (v) => {
  if (!v) return;
  await nextTick(); await nextTick();
  // WsInput is a component — the native <input> hangs off $el.
  const el = input.value?.$el;
  if (!el) return;
  el.focus();
  if (typeof el.select === 'function') el.select();
});

defineExpose({ open });
</script>

<template>
  <WsDialog :open="visible" width="384px" @close="finish(null)">
    <template #title>{{ state.title }}</template>

    <form @submit.prevent="submit">
      <label :for="inputId" class="pd-label">{{ state.label }}</label>
      <WsInput :id="inputId" ref="input" v-model="value" :placeholder="state.placeholder" />
    </form>

    <template #footer>
      <WsButton variant="secondary" size="lg" @click="finish(null)">Cancel</WsButton>
      <WsButton variant="primary" size="lg" @click="submit">{{ state.okLabel }}</WsButton>
    </template>
  </WsDialog>
</template>

<style scoped>
.pd-label { display: block; margin-bottom: 6px; font-size: var(--ws-fs-13); color: var(--ws-muted); }
</style>
