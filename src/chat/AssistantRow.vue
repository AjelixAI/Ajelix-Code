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
import { computed, ref, watch } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { formatModelName } from '../utils/tools.js';
import WsIcon from '../ui/WsIcon.vue';
import WsStatusIcon from '../ui/WsStatusIcon.vue';
import { liveVerbFor, targetFor } from '../utils/toolVerbs.js';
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
/**
 * One short line naming what the agent is doing right now.
 *
 * Order is by concreteness: an EXECUTING tool is a fact, a pending one is the
 * model's chosen next action, reasoning is thought, and the rest is prefill.
 * Never blank — an empty status row reads as a frozen app.
 */
const activityLabel = computed(() => {
  const tools = (props.msg && props.msg.tools) || [];
  const executing = tools.filter((t) => t.status === 'executing');
  const active = executing.length ? executing[0] : tools.find((t) => t.status === 'pending');
  if (active) {
    // Reuse the row's own phrasing so the status line and the card agree.
    const verb = liveVerbFor(active) || 'Working';
    const target = targetFor(active);
    const extra = executing.length > 1 ? ` +${executing.length - 1} more` : '';
    return target ? `${verb} ${target}${extra}` : `${verb}${extra}`;
  }
  return 'Thinking';
});

// True when this turn's tools carry ordering stamps, i.e. it can be rendered
// as a chronological transcript. A turn with tools but no stamps is a legacy
// row: the grouped layout is its correct rendering, not a degraded one.
const hasTimeline = computed(() =>
  ((props.msg && props.msg.tools) || []).some((t) => typeof t.imageInsertAfter === 'number')
);

const displayText = computed(() => props.contentText.replace(/<source url="[^"]+"\s+snippet="[^"]*"\s*\/>/g, '').trim());

const reasoningText = computed(() => (props.streaming ? chat.streamReasoning : props.msg.reasoning) || '');

// Fluid bottom-anchored live thought preview: while a multi-turn run is
// actively reasoning (after tools have already run, so the top ThinkingBlock
// is scrolled out of view), surface a calm 3-line faded preview right at the
// bottom of the timeline where the developer's eyes already are.
const hasToolsOrTimeline = computed(() => hasTimeline.value || (props.msg.tools?.length ?? 0) > 0);
const liveThoughtTail = computed(() => {
  if (!props.streaming || !hasToolsOrTimeline.value) return '';
  const hasRunningTool = (props.msg.tools || []).some(t => t.status === 'executing' || t.status === 'pending');
  if (hasRunningTool || props.msg.generatingTool) return '';
  const raw = reasoningText.value.trim();
  if (raw.length < 16) return '';
  // Take the trailing ~340 chars and clean into up to 3 readable lines.
  const slice = raw.length > 340 ? raw.slice(-340) : raw;
  const trimmed = raw.length > 340 ? slice.replace(/^\S*\s+/, '') : slice;
  return trimmed.trim();
});
const liveThoughtExpanded = ref(false);
watch(() => props.streaming, (s) => { if (!s) liveThoughtExpanded.value = false; });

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
    <!-- LIVE ACTIVITY: name the actual work instead of a generic "Thinking".
         Measured on a real 89-turn session: the agent read, wrote, tested and
         fixed for eleven minutes while the only status was one word, so a
         stuck run and a busy one looked identical. Tool verbs are already
         computed for the cards, so this adds no new event stream. -->
    <div v-if="streaming && !contentText && activityLabel" class="pre-token" role="status"
         :aria-label="activityLabel">
      <WsStatusIcon state="running" :size="14" class="pre-token-spin" />
      <span class="pre-token-label">{{ activityLabel }}</span>
    </div>
    <div class="assistant-inner">
      <div class="thinking-host">
        <ThinkingBlock :msg="msg" :streaming="streaming" :reasoning-text="reasoningText"
                       :shimmer="streaming && !contentText" />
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

      <!-- Fluid bottom-anchored live thought preview (multi-turn runs only):
           matches ThinkingBlock's native visual grammar (shimmering uppercase
           THINKING > header + 1.5px left rail, zero card chrome), showing the
           latest ~3 lines with a soft top fade and gliding out once the next
           tool or reply begins. -->
      <Transition name="thought-glide">
        <div v-if="liveThoughtTail" class="live-thought">
          <button type="button" class="live-think-head"
                  :aria-expanded="String(liveThoughtExpanded)"
                  @click="liveThoughtExpanded = !liveThoughtExpanded">
            <span class="live-think-label shimmer">Thinking</span>
            <WsIcon name="chevron-right" :size="12" class="ws-chev" :data-open="String(liveThoughtExpanded)" />
          </button>
          <div class="live-think-body ws-scroll-thin"
               :class="{ 'live-think-body--open': liveThoughtExpanded }"
               @click="!liveThoughtExpanded && (liveThoughtExpanded = true)">
            {{ liveThoughtExpanded ? reasoningText : liveThoughtTail }}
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
.pre-token {
  padding: 12px 14px 4px 14px; display: inline-flex; align-items: center; gap: 8px;
}
.pre-token-spin { color: var(--ws-primary); }
.pre-token-label {
  font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-muted);
  animation: preTokenShimmer 1.6s ease-in-out infinite;
}
@keyframes preTokenShimmer {
  0%, 100% { opacity: .55; }
  50% { opacity: 1; }
}
@media (prefers-reduced-motion: reduce) {
  .pre-token-label { animation: none; }
}
.assistant-inner { display: flex; flex-direction: column; }
.thinking-host { padding: 12px 14px 0 14px; }
.prose-wrap { padding: 14px 14px 4px 14px; min-width: 0; }
.img-strip { padding: 8px 14px; display: flex; flex-direction: column; gap: 8px; }
.gen-img {
  width: 100%; max-width: 448px; border-radius: var(--ws-radius-md);
  border: 1px solid var(--ws-border); cursor: zoom-in; object-fit: contain; display: block;
}
.assistant-foot { padding: 10px 14px; }
.live-thought {
  padding: 12px 14px 4px 14px;
}
.live-think-head {
  display: inline-flex; align-items: center; gap: 4px;
  background: none; border: 0; padding: 0; cursor: pointer;
  font: 500 var(--ws-fs-12)/1 var(--ws-font-ui); letter-spacing: .08em; text-transform: uppercase;
  color: var(--ws-muted); font-family: inherit;
  transition: color var(--ws-dur-fast) ease;
}
.live-think-head:focus-visible {
  outline: 2px solid var(--ws-primary); outline-offset: 2px; border-radius: var(--ws-radius-sm);
}
.live-think-head .ws-chev { color: var(--ws-muted); }
.live-think-label.shimmer {
  color: transparent;
  background: linear-gradient(90deg, var(--ws-faint) 0%, var(--ws-muted) 50%, var(--ws-faint) 100%);
  background-size: 200% 100%;
  -webkit-background-clip: text; background-clip: text;
  animation: liveThinkShimmer 1.6s linear infinite;
}
@keyframes liveThinkShimmer {
  from { background-position: 200% 0; }
  to { background-position: -200% 0; }
}
@media (prefers-reduced-motion: reduce) {
  .live-think-label.shimmer { animation: none; color: var(--ws-muted); background: none; }
}
.live-think-body {
  margin-top: 8px;
  border-left: 1.5px solid var(--ws-border);
  padding-left: 14px;
  font-size: var(--ws-fs-12); line-height: 1.6; color: var(--ws-muted);
  white-space: pre-wrap; word-break: break-word;
  max-height: 4.8em; overflow: hidden;
  cursor: pointer;
  -webkit-mask-image: linear-gradient(to bottom, rgba(0, 0, 0, .28) 0%, #000 36%, #000 100%);
  mask-image: linear-gradient(to bottom, rgba(0, 0, 0, .28) 0%, #000 36%, #000 100%);
  transition: max-height 220ms ease;
}
.live-think-body--open {
  max-height: 240px; overflow-y: auto;
  cursor: text;
  -webkit-mask-image: none; mask-image: none;
}
.thought-glide-enter-active, .thought-glide-leave-active {
  transition: opacity 220ms ease, transform 220ms ease;
}
.thought-glide-enter-from, .thought-glide-leave-to {
  opacity: 0; transform: translateY(4px);
}
.toolgroup-host { padding: 12px 14px 0 14px; }
/* No host padding: StepStream owns its own insets so prose, cards and
   the legacy grouped card all agree on the left edge. */
.steps-host { padding: 0; }
/* Hover-reveal: assistant footer actions appear on row hover/focus; user
   rows keep theirs always visible (owned in MessageRow's scope via deep). */
.assistant-foot :deep(.row-actions) { opacity: 1; transition: opacity var(--ws-dur-base) ease; }
</style>
