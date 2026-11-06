<!--
  WsIcon — the design system's single icon primitive.

  Glyphs come from @primeicons/vue (PrimeVue 5's SVG icon components — the
  same geometry the reference mockup draws with the pi font). The explicit
  registry in ./icons/registry.js keeps every import static and
  tree-shakable: only icons actually referenced land in the bundle.

  Props:  name (registry key, kebab), size (px, default 14)
  Attrs:  fall through to the rendered <svg> (class, style, aria).
  A11y:   aria-hidden by default; pass aria-label + role for meaningful icons.
-->
<script setup>
import { computed } from 'vue';
import { ICONS } from './icons/registry.js';

const props = defineProps({
  name: { type: String, required: true },
  size: { type: [Number, String], default: 14 },
});

const comp = computed(() => {
  const c = ICONS[props.name];
  if (!c) {
    console.warn(`[WsIcon] unknown icon "${props.name}"`);
    return ICONS.circle;
  }
  return c;
});
</script>

<template>
  <!-- primeicons sizes via its `size` prop (-> --px-icon-size -> .p-icon
       width/height). `font-size` was inert: every icon silently rendered
       at the theme default (~11px) regardless of the size prop. -->
  <component :is="comp" :size="Number(size)" class="ws-icon" aria-hidden="true" />
</template>

<style scoped>
.ws-icon { display: inline-block; vertical-align: -0.125em; flex: none; }
</style>
