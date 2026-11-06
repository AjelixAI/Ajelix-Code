<script setup>
// MicEqualizer — live mic waveform on the dictation strip.
//
// Rendering is delegated to vue-audio-visual's <AVMedia>: the plugin owns
// its AudioContext + AnalyserNode built from the raw MediaStream and paints
// on canvas via useRafFn. type="frequ" + frequ-direction="mo" (middle-out) —
// every line is a REAL frequency band, dense enough to read as a voice
// waveform (the ChatGPT-voice grammar). The line color is the Ws brand
// token, resolved from the token system (not a hardcoded hex) so dark
// mode rides the same override the rest of the app uses.
//
// Props: media (MediaStream | null), connecting (dims the canvas while the
// WS dial completes).
import { computed, getCurrentInstance } from 'vue';
import { AVMedia } from 'vue-audio-visual';

defineProps({
  media: { type: Object, default: null },
  connecting: { type: Boolean, default: false },
});

// vue-audio-visual paints the waveform on CANVAS — it cannot consume a CSS
// var() (canvas 2D strokeStyle doesn't resolve custom properties). Resolve
// the Ws brand token once per render from the :root/app-dark cascade so
// dark mode still works: the component re-renders on theme flips because
// the dictation strip mounts/unmounts with the mic state (vue-audio-visual
// recreates the canvas on mount, picking up the current cascade).
const vm = getCurrentInstance();
const lineColor = computed(() => {
  const el = vm?.proxy?.$el;
  const probe = (el && el.parentElement) || document.documentElement;
  const v = getComputedStyle(probe).getPropertyValue('--ws-primary').trim();
  return v || '#6d28d9';
});
</script>

<template>
  <div class="eq-host" aria-hidden="true">
    <AVMedia
      v-if="media"
      :media="media"
      type="frequ"
      frequ-direction="mo"
      :frequ-lnum="40"
      :canv-width="220"
      :canv-height="40"
      :fft-size="1024"
      :line-width="2"
      frequ-line-cap
      :line-color="lineColor"
      :connect-destination="false"
      :class="connecting ? 'eq-connecting' : ''"
    />
  </div>
</template>

<style scoped>
.eq-host {
  display: flex;
  align-items: center;
  justify-content: center;
  padding-left: 10px;
}
.eq-host canvas { border-radius: 999px; display: block; }
.eq-connecting :deep(canvas) { opacity: 0.45; }
@media (prefers-reduced-motion: reduce) {
  .eq-connecting :deep(canvas) { opacity: 0.7; }
}
</style>
