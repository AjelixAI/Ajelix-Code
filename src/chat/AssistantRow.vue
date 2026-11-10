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
import WsStatusIcon from '../ui/WsStatusIcon.vue';
import ThinkingBlock from './ThinkingBlock.vue';
import ToolGroup from './ToolGroup.vue';
import ProseBody from './ProseBody.vue';
import MessageActions from './MessageActions.vue';

const props = defineProps({
  msg: { type: Object, required: true },
  streaming: { type: Boolean, default: false },
  contentText: { type: String, default: '' },
});
const emit = defineEmits(['zoom']);

const chat = useChatStore();

// Web-search source citations: the agent emits <source url="…" snippet="…"/>
// markers; they are STRIPPED from the displayed text (parity with the old
// row; the stacked source chips were render-unused in the old template —
// the sources computed there was dead code and is intentionally not ported).
const displayText = computed(() => props.contentText.replace(/<source url="[^"]+"\s+snippet="[^"]*"\s*\/>/g, '').trim());

const reasoningText = computed(() => (props.streaming ? chat.streamReasoning : props.msg.reasoning) || '');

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
    <!-- Pre-first-token pending state: the live row rendered NOTHING until
         content/reasoning/tool cards arrived, leaving a blank gap under
         the user's message during model prefill. Wordless in the row on
         purpose: the informative phrase lives in the composer; gone the
         instant real content replaces it. -->
    <div v-if="streaming && !contentText && !reasoningText && !(msg.tools && msg.tools.length)"
         class="pre-token" role="status" aria-label="Assistant is preparing a response">
      <WsStatusIcon state="running" :size="14" class="pre-token-spin" />
      <span class="pre-token-label">Thinking</span>
    </div>
    <div class="assistant-inner">
      <div class="thinking-host">
        <ThinkingBlock :msg="msg" :streaming="streaming" :reasoning-text="reasoningText"
                       :shimmer="streaming && !contentText" />
      </div>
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

      <!-- Legacy fallback: images without position stamps (rows persisted
           before inline positioning existed) keep the end-of-bubble strip. -->
      <div v-if="!streaming && trailingImages.length" class="img-strip">
        <img v-for="g in trailingImages" :key="g.rel" :src="g.url" class="gen-img"
             alt="Generated image" role="button" tabindex="0" title="Open image"
             @click="openPreview(g)" @keydown="onImgKeydown($event, g)" />
      </div>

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
.toolgroup-host { padding: 12px 14px 0 14px; }
/* Hover-reveal: assistant footer actions appear on row hover/focus; user
   rows keep theirs always visible (owned in MessageRow's scope via deep). */
.assistant-foot :deep(.row-actions) { opacity: 1; transition: opacity var(--ws-dur-base) ease; }
</style>
