<!--
  ThinkingBlock — the "Thinking" disclosure (port of the old ChatMessageRow's
  <details> block onto WsCollapse). Semantics preserved exactly:
    • pinned-open while streaming (user toggle during the run pins their
      choice; a user close mid-stream closes it)
    • finalized → collapsed (watch on streaming)
    • nested scroll pin 40/30px: follow while streaming, yield on user
      scroll-up (dist > 40), re-arm near bottom (dist ≤ 30), never touch a
      finalized row; a re-opened block starts at the bottom too.
  One renderer for streaming + finalized states — no branch flip at
  finalize, so the node is reused (the remount-at-finalize bug class).
-->
<script setup>
import { ref, computed, watch, nextTick, useTemplateRef } from 'vue';
import { WsCollapse, WsIcon } from '../ui/index.js';
const props = defineProps({
  msg: { type: Object, required: true },
  streaming: { type: Boolean, default: false },
  reasoningText: { type: String, default: '' },
  /** shimmer only when this is the live row with no prose yet */
  shimmer: { type: Boolean, default: false },
});

// Thinking: open during the live turn, collapsed once the turn ends. A
// user toggle pins their choice; the streaming watch drives the reset and
// the finalize collapse (no imperative DOM poking — WsCollapse is
// controlled state, immune to :open-binding/toggle-event timing).
const pinned = ref(false);
const open = computed(() => pinned.value || props.streaming);
function onToggle() { pinned.value = !open.value; }
watch(() => props.streaming, (live) => {
  if (live) pinned.value = false;   // new turn: fresh open
  else pinned.value = false;        // finalize: tuck it away
});

// ── Reasoning auto-scroll (the inner max-h scroller) ──
// The outer conversation stays pinned to its own bottom, but reasoning
// overflows into a NESTED scroller — without its own pin, new lines land
// below the fold the moment the text exceeds the cap. Mirror the
// conversation's stick semantics locally: follow while streaming, yield
// the instant the user scrolls up, re-arm when they return, and never
// touch a finalized row.
const reasoningEl = useTemplateRef('reasoningEl');
let reasoningStick = true;
function onReasoningScroll(e) {
  const c = e.target;
  const dist = c.scrollHeight - c.scrollTop - c.clientHeight;
  if (dist > 40) reasoningStick = false;
  if (dist <= 30) reasoningStick = true;
}
function pinReasoning() {
  const c = reasoningEl.value;
  if (!c || !reasoningStick) return;
  c.scrollTop = c.scrollHeight;
}
watch(() => props.reasoningText, () => { if (props.streaming) nextTick(pinReasoning); });
watch(open, (openNow) => { if (openNow && props.streaming) nextTick(pinReasoning); });
</script>

<template>
  <div v-if="reasoningText && reasoningText.length > 5" class="thinking">
    <button type="button" class="think-head" :aria-expanded="String(open)" @click="onToggle">
      <span class="think-label" :class="{ shimmer }">{{ shimmer ? 'Thinking' : 'Thinking' }}</span>
      <!-- right-collapsed / down-open — same convention as tool rows -->
      <WsIcon name="chevron-right" :size="12" class="ws-chev" :data-open="String(open)" />
    </button>
    <WsCollapse :open="open">
      <div ref="reasoningEl" class="think-body ws-scroll-thin" @scroll.passive="onReasoningScroll">{{ reasoningText }}</div>
    </WsCollapse>
  </div>
</template>


<style scoped>
.thinking { padding: 2px 0; }
/* The quote-rail belongs to the reasoning BODY (below the label), not the
   container: collapsed = clean label; open = label stays put, the body
   gets the rail. The old container rail made the label jump right on
   open (user-reported). */
.think-body { border-left: 1.5px solid var(--ws-border); padding-left: 14px; }
.think-head {
  display: inline-flex; align-items: center; gap: 4px;
  background: none; border: 0; padding: 0; cursor: pointer;
  font: 500 var(--ws-fs-12)/1 var(--ws-font-ui); letter-spacing: .08em; text-transform: uppercase;
  color: var(--ws-muted); font-family: inherit;
  transition: color var(--ws-dur-fast) ease;
}
.think-head:hover { color: var(--ws-muted); }
.think-head:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 2px; border-radius: var(--ws-radius-sm); }
.think-label { position: relative; }
/* streaming shimmer: ink text sweeps under a moving highlight */
.think-label.shimmer { color: transparent; background: linear-gradient(90deg, var(--ws-faint) 0%, var(--ws-muted) 50%, var(--ws-faint) 100%); background-size: 200% 100%; -webkit-background-clip: text; background-clip: text; animation: thinkShimmer 1.6s linear infinite; }
.think-label-ghost { display: none; }
.think-body {
  margin-top: 8px; max-height: 192px; overflow: auto; white-space: pre-wrap;
  font-size: var(--ws-fs-12); line-height: 1.6; color: var(--ws-muted);
}
.think-head .ws-chev { color: var(--ws-muted); }
@keyframes thinkShimmer { from { background-position: 200% 0; } to { background-position: -200% 0; } }
@media (prefers-reduced-motion: reduce) { .think-label.shimmer { animation: none; } }
</style>
