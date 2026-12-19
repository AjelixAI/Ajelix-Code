<!--
  AssistantRow — the agent turn (port of the old ChatMessageRow's assistant
  template). ONE renderer for streaming + finalized states: the footer is
  v-show (branch-less), ThinkingBlock/ToolGroup render in both states —
  zero remount at finalize.

  Order: pre-token spinner (wordless; the informative phrase lives in the
  composer) → ThinkingBlock → ToolGroup → prose segments (generated images
  render at their imageInsertAfter stamps; legacy rows keep the trailing
  strip) → footer actions (hover-reveal) → model label.
  aria-live polite only while THIS row streams or is stalled.
-->
<script setup>
import { computed } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { formatModelName } from '../utils/tools.js';
import ThinkingBlock from './ThinkingBlock.vue';
import ToolGroup from './ToolGroup.vue';
import StepStream from './StepStream.vue';
import ProseBody from './ProseBody.vue';
import MessageActions from './MessageActions.vue';

const props = defineProps({
  msg: { type: Object, required: true },
  streaming: { type: Boolean, default: false },
  contentText: { type: String, default: '' },
});
defineEmits(['zoom']);

const chat = useChatStore();

// Web-search source citations: the agent emits <source url="…" snippet="…"/>
// markers; they are STRIPPED from the displayed text (parity with the old
// row; the stacked source chips were render-unused in the old template —
// the sources computed there was dead code and is intentionally not ported).

// True when this turn's tools carry ordering stamps, i.e. it can be rendered
// as a chronological transcript. A turn with tools but no stamps is a legacy
// row: the grouped layout is its correct rendering, not a degraded one.
const hasTimeline = computed(() =>
  ((props.msg && props.msg.tools) || []).some((t) => typeof t.imageInsertAfter === 'number')
);

const displayText = computed(() => props.contentText.replace(/<source url="[^"]+"\s+snippet="[^"]*"\s*\/>/g, '').trim());

const reasoningText = computed(() => (props.streaming ? chat.streamReasoning : props.msg.reasoning) || '');

// Wordless editorial "Ghost Ink Lines" presence indicator: sits right where
// the next output will land (below the user bubble on send, or below the last
// tool card while the model thinks between steps). Hides the instant a tool is
// composing/executing or prose is actively streaming.
const showGhostPresence = computed(() => {
  if (!props.streaming) return false;
  const tools = (props.msg && props.msg.tools) || [];
  const hasActiveTool = tools.some(t => t.status === 'executing' || t.status === 'pending');
  if (hasActiveTool || props.msg?.generatingTool) return false;
  if (displayText.value && !props.msg?.awaitingNextTurn) return false;
  return true;
});

// Generated images: extract image paths from completed tool results (the
// generate_image tool's result text carries /mnt/workspace/images/…). Each
// entry carries `at` = the tool's imageInsertAfter stamp (prose length at
// completion) for chronological placement; the click opens the preview dock.
const generatedImages = computed(() => {
  const pid = chat.activeProject?.id || '';
  if (!pid) return [];
  const seen = new Set();
  const out = [];
  for (const t of (props.msg?.tools || [])) {
    // ONLY the generate_image tool counts. Any other tool (ls, read, code
    // interpreter…) can mention a /mnt/workspace/images path in its output
    // (e.g. a file listing) — matching that would render an inline image
    // the AI never generated.
    if (t.status !== 'completed' || t.name !== 'generate_image') continue;
    const m = String(t.result || '').match(/\/mnt\/workspace\/(images\/[\w.-]+\.png)/);
    if (!m || seen.has(m[1])) continue;
    seen.add(m[1]);
    out.push({
      rel: m[1],
      at: typeof t.imageInsertAfter === 'number' ? t.imageInsertAfter : null,
      url: '/api/storage/download?' + new URLSearchParams({ path: m[1], scope: 'project:' + pid }).toString(),
    });
  }
  return out;
});

// Chronological layout: text/image SEGMENTS in generation order. Each
// generate_image tool carries imageInsertAfter (prose length AT completion —
// stamped live by stream.js, on history load by history.js). Text before the
// offset precedes the image; text after follows it. Legacy persisted rows
// (stamped before this existed) have no offset → their images fall back to
// the END strip below the prose, exactly the old behavior.
// PERF: deliberately simple — the re-derives per recompute are cheap
// (ProseBody already coalesces renders to one per animation frame, ~15/s,
// so this runs at frame cadence, not token cadence; slices are memcpy).
const proseSegments = computed(() => {
  const raw = props.contentText;
  const imgs = generatedImages.value.filter(g => g.at != null);
  if (!imgs.length) return null;   // no positioned images: single-segment path
  const segs = [];
  let cursor = 0;
  for (const g of imgs) {
    const at = Math.min(g.at, raw.length);
    if (at > cursor) {
      segs.push({ text: raw.slice(cursor, at).replace(/<source url="[^"]+"\s+snippet="[^"]*"\s*\/>/g, '').trim() });
    } else if (segs.length && segs[segs.length - 1].imgs) {
      // consecutive images collapse into one segment (no empty text gap)
      segs[segs.length - 1].imgs.push(g);
      continue;
    }
    segs.push({ text: '', imgs: [g] });
    cursor = at;
  }
  if (cursor < raw.length) {
    segs.push({ text: raw.slice(cursor).replace(/<source url="[^"]+"\s+snippet="[^"]*"\s*\/>/g, '').trim() });
  }
  return segs;
});
// Images WITHOUT a position stamp (legacy rows): the end-of-prose strip.
const DEFAULT_AGENT_KEY = 'general-agent';
const trailingImages = computed(() => generatedImages.value.filter(g => g.at == null));

const modelLabel = computed(() => {
  // Agent attribution: the row's agent when known (workflow/agent runs),
  // else the model label as before. The agent is the WHO of the turn —
  // the model is an implementation detail of it.
  // The platform default agent is not an ATTRIBUTION — a plain chat turn should
  // read as "Amber", not "general-agent". Any other agent IS the who-of-the-turn.
  // (This used to special-case the removed internal 'workspace' agent.)
  const ag = props.msg.agentName;
  if (ag && ag !== DEFAULT_AGENT_KEY) return ag;
  return formatModelName(props.msg.model || chat.model, chat.modelCatalog);
});

function openPreview(g) {
  // Scope-relative path (storage download expects no /mnt prefix) — same
  // normalization the prose-pill delegation applies; a raw /mnt/workspace/…
  // path fetched under scope=project: 404s ("Failed to load file content").
  const p = g.rel.replace(/\\/g, '/').replace(/^\/mnt\/(?:workspace\/)?/, '');
  chat.previewFile = { path: p, name: g.rel.split('/').pop(), size: null };
}
function onImgKeydown(e, g) {
  if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); openPreview(g); }
}
</script>

<template>
  <!-- aria-live: polite only while THIS row is the live stream (or
       stalled) — everything that announces (status, tool cards, prose)
       lives inside this wrapper. -->
  <div class="assistant-col" :aria-live="msg.isStreaming || msg.isStalled ? 'polite' : 'off'">
    <div class="assistant-inner">
      <!-- Live status & reasoning live exclusively in the composer's fixed
           status bar + floating thinking overlay while streaming (zero
           duplicate "Thinking" indicators in the chat). Once the turn
           finalizes, ThinkingBlock appears here as a clean collapsed
           disclosure for reading history. -->
      <div v-if="!streaming && reasoningText && reasoningText.length > 5" class="thinking-host">
        <ThinkingBlock :msg="msg" :streaming="false" :reasoning-text="reasoningText" :shimmer="false" />
      </div>
      <!-- CHRONOLOGICAL transcript: prose and steps in the order the turn
           produced them. Before this, every turn rendered as reasoning ->
           ONE collapsed card -> one prose blob, so a developer could not see
           that the agent read, then spoke, then edited, then tested.
           Turns with no ordering stamps (persisted before stamping existed)
           fall through to the grouped layout below, unchanged. -->
      <StepStream v-if="hasTimeline" class="steps-host" :msg="msg" :streaming="streaming" :content-text="contentText" />

      <template v-else>
        <div class="toolgroup-host">
          <ToolGroup :msg="msg" :streaming="streaming" />
        </div>

        <!-- Prose: SEGMENTED when the turn generated images with position
             stamps — each image renders at its chronological spot (text the
             model wrote before the tool ran precedes it). Streaming text
             grows inside the LAST segment, so images never reflow. -->
        <template v-if="proseSegments">
          <template v-for="(seg, si) in proseSegments" :key="si">
            <div v-if="seg.text" class="prose-wrap">
              <ProseBody :markdown="seg.text" :live="streaming && si === proseSegments.length - 1" />
            </div>
            <div v-if="seg.imgs" class="img-strip">
              <img v-for="g in seg.imgs" :key="g.rel" :src="g.url" class="gen-img"
                   alt="Generated image" role="button" tabindex="0" title="Open image"
                   @click="openPreview(g)" @keydown="onImgKeydown($event, g)" />
            </div>
          </template>
        </template>
        <div v-else-if="displayText" class="prose-wrap">
          <ProseBody :markdown="displayText" :live="streaming" />
        </div>
      </template>

      <!-- Legacy fallback: images without position stamps (rows persisted
           before inline positioning existed) keep the end-of-bubble strip. -->
      <div v-if="!streaming && trailingImages.length" class="img-strip">
        <img v-for="g in trailingImages" :key="g.rel" :src="g.url" class="gen-img"
             alt="Generated image" role="button" tabindex="0" title="Open image"
             @click="openPreview(g)" @keydown="onImgKeydown($event, g)" />
      </div>

      <!-- Wordless Ghost Ink Lines: shows live processing right where the next
           content will appear, using ThinkingBlock's exact 1.5px left rail. -->
      <Transition name="ghost-fade">
        <div v-if="showGhostPresence" class="ghost-presence" role="status" aria-label="Processing">
          <div class="ghost-rail" aria-hidden="true">
            <span class="ghost-line ghost-line--1" />
            <span class="ghost-line ghost-line--2" />
          </div>
        </div>
      </Transition>

      <!-- Footer: v-show (branch-less) — the single-renderer invariant. -->
      <div v-show="!streaming && contentText" class="assistant-foot">
        <MessageActions :msg="msg" variant="assistant" :streaming="streaming" :run-active="chat.isStreaming"
                        :text="displayText || contentText" :model-label="modelLabel" />
      </div>
    </div>
  </div>
</template>

<style scoped>
.assistant-col { width: 100%; }
.assistant-inner { display: flex; flex-direction: column; }
.thinking-host { padding: 12px 14px 0 14px; }
.prose-wrap { padding: 14px 14px 4px 14px; min-width: 0; }
.img-strip { padding: 8px 14px; display: flex; flex-direction: column; gap: 8px; }
.gen-img {
  width: 100%; max-width: 448px; border-radius: var(--ws-radius-md);
  border: 1px solid var(--ws-border); cursor: zoom-in; object-fit: contain; display: block;
}
.assistant-foot { padding: 10px 14px; }
.ghost-presence { padding: 12px 14px 4px 14px; }
.ghost-rail {
  display: flex; flex-direction: column; gap: 7px;
  border-left: 1.5px solid var(--ws-border);
  padding: 2px 0 2px 14px;
}
.ghost-line {
  display: block; height: 7px; border-radius: 999px;
  background: linear-gradient(90deg, var(--ws-surface-100) 0%, var(--ws-border) 50%, var(--ws-surface-100) 100%);
  background-size: 220% 100%;
  animation: ghostSweep 2s ease-in-out infinite;
}
.ghost-line--1 { width: 168px; }
.ghost-line--2 { width: 108px; animation-delay: .15s; }
@keyframes ghostSweep {
  from { background-position: 200% 0; }
  to { background-position: -200% 0; }
}
.ghost-fade-enter-active, .ghost-fade-leave-active { transition: opacity 180ms ease; }
.ghost-fade-enter-from, .ghost-fade-leave-to { opacity: 0; }
@media (prefers-reduced-motion: reduce) {
  .ghost-line { animation: none; }
  .ghost-fade-enter-active, .ghost-fade-leave-active { transition: none; }
}
.toolgroup-host { padding: 12px 14px 0 14px; }
/* No host padding: StepStream owns its own insets so prose, cards and
   the legacy grouped card all agree on the left edge. */
.steps-host { padding: 0; }
/* Hover-reveal: assistant footer actions appear on row hover/focus; user
   rows keep theirs always visible (owned in MessageRow's scope via deep). */
.assistant-foot :deep(.row-actions) { opacity: 1; transition: opacity var(--ws-dur-base) ease; }
</style>
