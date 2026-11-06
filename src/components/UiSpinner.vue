<!--
  UiSpinner — the app's ONE "in progress" glyph. Canonical design: the SVG
  track+arc (gray ring + main-colored arc, linecap round). Replaces both
  pre-existing shapes: the border-ring span (tailwind trick, visually
  heavier stroke, no round cap) and the copy-pasted inline SVG arcs (7+
  verbatim duplicates across components, drifting stroke-opacity variants).

  Size: pixel-perfect via the `size` prop (default 14). Color: currentColor
  via text-* classes, defaulting to text-main-500 like every call site.
  `tone="inverse"` renders the white variant used on solid main buttons.
-->
<script setup>
const props = defineProps({
  size: { type: Number, default: 14 },
  inverse: { type: Boolean, default: false },
});
const style = `width:${props.size}px;height:${props.size}px`;
</script>

<template>
  <svg viewBox="0 0 24 24" fill="none" class="anim-spin-ease shrink-0"
       :class="inverse ? 'text-white' : 'text-main-500'" :style="style"
       aria-hidden="true">
    <circle cx="12" cy="12" r="10" stroke="currentColor" :stroke-opacity="inverse ? .4 : .2" stroke-width="2.5" />
    <path d="M22 12a10 10 0 0 1-10 10" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" />
  </svg>
</template>
