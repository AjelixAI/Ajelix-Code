<script setup>
defineProps({
  mode: { type: String, default: 'indeterminate' },
  value: { type: Number, default: 0 },
  showValue: { type: Boolean, default: false },
});
</script>

<template>
  <div class="ws-progress" role="progressbar"
       :aria-valuenow="mode === 'determinate' ? value : undefined"
       aria-valuemin="0" aria-valuemax="100">
    <div v-if="mode === 'indeterminate'" class="ws-progress-bar ws-progress-indeterminate"></div>
    <div v-else class="ws-progress-bar" :style="{ width: `${Math.max(0, Math.min(100, value))}%` }"></div>
  </div>
</template>

<style scoped>
.ws-progress {
  position: relative; width: 100%; height: 2px;
  overflow: hidden; background: transparent;
}
.ws-progress-bar {
  height: 100%; background: var(--ws-primary, #715cf7);
  transition: width 150ms ease;
}
.ws-progress-indeterminate {
  position: absolute; inset: 0 auto 0 0; width: 40%;
  animation: ws-progress-slide 1.2s ease-in-out infinite;
}
@keyframes ws-progress-slide {
  0% { transform: translateX(-100%); }
  100% { transform: translateX(350%); }
}
@media (prefers-reduced-motion: reduce) {
  .ws-progress-indeterminate { animation: none; width: 100%; opacity: 0.6; }
}
</style>
