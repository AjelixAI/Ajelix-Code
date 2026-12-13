<!--
  Switch — the Ajelix toggle (portal OfficialResources pattern): 36×20 track,
  14 thumb, exact px. Replaces PrimeVue's preset-styled ToggleSwitch inside
  designed rows (its stock theme surface doesn't match the panels). Built on
  the Ws design system: primary fill when on, surface-100 when off, 200ms
  motion. Contract: v-model + disabled + aria-pressed + tooltip passthrough —
  a drop-in for ToggleSwitch bindings.
-->
<script setup>
defineOptions({ name: 'UiSwitch' });
const props = defineProps({
  modelValue: Boolean,
  disabled: Boolean,
});
const emit = defineEmits(['update:modelValue']);
function flip() {
  if (!props.disabled) emit('update:modelValue', !props.modelValue);
}
</script>

<template>
  <button type="button" role="switch" :aria-checked="modelValue ? 'true' : 'false'"
          :disabled="disabled"
          class="ws-switch" :class="{ on: modelValue }" @click="flip">
    <!-- Thumb position via scoped CSS classes: Tailwind's scanner can't
         see runtime-built :class strings (translate-x-[3px]/[19px] were
         never generated — the thumb sat at 0 in both states). Scoped classes
         are scanner-proof and survive re-renders. -->
    <span class="ws-switch-thumb" :class="modelValue ? 'ws-switch-thumb-on' : 'ws-switch-thumb-off'" />
  </button>
</template>

<style scoped>
.ws-switch {
  position: relative; display: inline-flex; align-items: center;
  height: 20px; width: 36px; flex-shrink: 0;
  border: 0; padding: 0; border-radius: 999px;
  background: var(--ws-surface-100);
  box-shadow: inset 0 0 0 1px var(--ws-border);
  cursor: pointer;
  transition: background var(--ws-dur-collapse) var(--ws-ease-out),
              box-shadow var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.ws-switch:active { transform: scale(.96); }
.ws-switch.on { background: var(--ws-primary); box-shadow: none; }
.ws-switch:disabled { opacity: .5; cursor: not-allowed; pointer-events: none; }
.ws-switch:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 2px; }
.ws-switch-thumb {
  display: inline-block; height: 14px; width: 14px; border-radius: 999px;
  background: var(--ws-surface); box-shadow: 0 1px 2px rgba(0, 0, 0, .2);
  transition: transform var(--ws-dur-collapse) var(--ws-ease-out);
}
.ws-switch-thumb-on { transform: translateX(19px); }
.ws-switch-thumb-off { transform: translateX(3px); }
</style>
