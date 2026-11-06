<!--
  WsInput — text/textarea field styled after the dashboard .form-control:
  hairline border, 6px radius, focus = primary border. Owns its own focus
  ring (no external :focus-visible double outline inside dialogs).

  Renders <input> or <textarea> (rows prop) depending on `multiline`.
  v-model supported via defineModel.
-->
<script setup>
defineProps({
  multiline: { type: Boolean, default: false },
  rows: { type: [Number, String], default: undefined },
  placeholder: { type: String, default: '' },
  disabled: { type: Boolean, default: false },
  invalid: { type: Boolean, default: false },
});
const model = defineModel({ type: [String, Number], default: '' });
</script>

<template>
  <textarea v-if="multiline" class="ws-field ws-field--area" :class="{ invalid }"
            :rows="rows" :placeholder="placeholder" :disabled="disabled || undefined"
            v-model="model" v-bind="$attrs" />
  <input v-else class="ws-field" :class="{ invalid }" type="text"
         :placeholder="placeholder" :disabled="disabled || undefined"
         v-model="model" v-bind="$attrs" />
</template>

<style scoped>
.ws-field {
  width: 100%; padding: 8px 12px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-14); line-height: 1.5;
  transition: border-color var(--ws-dur-fast) ease;
}
.ws-field::placeholder { color: var(--ws-muted); }
.ws-field:focus { border-color: var(--ws-primary); outline: none; }
.ws-field:disabled { background: var(--ws-surface-50); color: var(--ws-muted); }
.ws-field--area { resize: vertical; min-height: 56px; }
.ws-field.invalid { border-color: var(--ws-error); }
@media (max-width: 640px) { .ws-field { font-size: var(--ws-fs-16); } } /* iOS zoom invariant */
</style>
