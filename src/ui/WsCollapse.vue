<!--
  WsCollapse — the reference pattern's height primitive.

  One Vue wrapper around the dashboard's grid-rows collapse (200ms expo-out):
  a container whose inner grid row animates between 0fr and 1fr, with the
  inner box clipping overflow. Element stays in the DOM (no v-if) so
  transitions and inert state stay smooth.

  Props:
    open    Boolean (controlled). Parent owns the toggle.
    inert   Boolean — true blocks focus/AT while closed (default: !open).
  Slots:
    default — content inside the animated body.
  The TOGGLE (button with aria-expanded) belongs to the parent; pair with
  aria-controls via an id you pass through $attrs.
-->
<script setup>
import { computed } from 'vue';

const props = defineProps({
  open: { type: Boolean, default: false },
  inert: { type: Boolean, default: undefined },
});

const isInert = computed(() => props.inert ?? !props.open);
</script>

<template>
  <div class="ws-collapse" :data-open="String(open)">
    <div class="ws-collapse-inner" :inert="isInert || undefined">
      <slot />
    </div>
  </div>
</template>
