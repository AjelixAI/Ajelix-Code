<!--
  ProseBody — one prose segment (port of components/StreamingMarkdown.vue:
  same script logic, markdown wrapper classes swapped for token-scoped
  styling; the .prose class stays so ajelix.css's global list/code rules
  keep applying).

  Backed by vue-stream-markdown (Comark stateful parser):
    • live path: the transform pipeline coalesces to ~15 renders/s (rAF +
      66ms floor) — full arrival speed, smooth by construction.
    • settled path: single final run.
  STATIC mode in both: the library's streaming parser renders the growing
  tail glued inside the last open paragraph; static re-parses the full
  text per update, which the frame coalescing already bounds.

  Artifact chips (hoisted code blocks ≥5 lines) ride the SAME store
  (utils/markdown.js artifactStore) so the row's delegation + preview dock
  keep working; the chip element is provided via the components mapping
  (smConfig — read-only import) so both paths render one identical
  affordance. Delegation (useProseDelegation) attaches on the prose
  container HERE.
-->
<script setup>
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { Markdown } from 'vue-stream-markdown';
import { smComponents as components, smHardenOptions as hardenOptions, smExtensions as extensions, smUiComponents } from '../utils/smConfig.js';
import { hoistArtifacts, wrapWorkspacePaths, defuseFilenameAutolinks } from '../utils/markdown.js';
import { useProseDelegation } from '../composables/useProseDelegation.js';

const { onProseClick, onChipKeydown } = useProseDelegation();

// Stranded teleported overlays: the table-view dropdown (CSV/TSV/Markdown)
// teleports to <body> with absolute page coordinates and can fail to dismiss
// when a scroll/re-render races its outside-click close — leaving it stranded
// mid-page over the table. The host can't reach the library's open-state, but
// the overlay is a plain DOM node (body > [data-stream-markdown="tooltip"]).
// On scroll/resize, remove overlays that no longer intersect any live table
// area — exactly the "dismiss it" the library would have done.
function dismissStrandedSmTooltips() {
  // Fires per scroll EVENT — and while a stream follows, the pin generates
  // ~60 scroll events/s. Coalesce to one body query + rect pass per frame:
  // the overlay check is only needed once the user actually scrolled, and
  // a rAF tick is far more granular than any dismiss decision requires.
  if (dismissRaf != null) return;
  dismissRaf = requestAnimationFrame(() => {
    dismissRaf = null;
    const overlays = document.body.querySelectorAll(':scope > [data-stream-markdown="tooltip"]');
    if (!overlays.length) return;
    const hosts = [...document.querySelectorAll('.sm-host')].map(h => h.getBoundingClientRect());
    for (const el of overlays) {
      const er = el.getBoundingClientRect();
      const stillOver = hosts.some(hr => er.top < hr.bottom && er.bottom > hr.top);
      if (!stillOver) el.remove();
    }
  });
}
let dismissRaf = null;

// Hoist artifact-fence pairs into the shared store (utils/markdown.js) and
// wrap workspace paths into <file-pill> tags BEFORE the parser sees the
// text. The components mapping (smConfig) renders both tags as real Vue
// nodes; security posture (null raw HTML + protocol allowlist) lives in
// smConfig.js — one place for every markdown surface.

// Fenced ```latex blocks: models often emit math this way, but a code
// fence renders as CODE — the user wants the math. Rewrite the fence to
// $$ delimiters before parsing so KaTeX picks it up.
function demoteLatexFences(raw) {
  if (!raw || !raw.includes('```')) return raw;
  return raw.replace(/(^|\n) {0,3}```\s*(latex|tex|math)\b[^\n]*\n([\s\S]*?)\n {0,3}```(?=\n|$)/gi,
    (_, pre, _lang, body) => pre + "$$\n" + body + "\n$$");
}

// Frame-aligned coalescing: while LIVE, SSE content events arrive 30-60/s.
// Minimum interval between transforms while live: rAF alone caps at display
// refresh (60/s), but the EXPENSIVE consumer downstream is the parser's code
// extension — Shiki re-tokenizes the whole growing code block per parse (no
// prefix reuse in @stream-markdown/code). ~15 updates/s is visually
// indistinguishable for text growth and cuts highlight work ~4x on
// code-heavy streams. Static mode ignores the throttle (single final run).
const props = defineProps({
  markdown: { type: String, default: '' },
  live: { type: Boolean, default: false },
});
const hoistRef = ref({ text: '', keys: [] });
let pendingSrc = null;
let transformRaf = null;
let lastRunAt = 0;
const MIN_TRANSFORM_INTERVAL = 66;   // ms
function runTransform() {
  transformRaf = null;
  if (pendingSrc == null) return;
  if (props.live) {
    const elapsed = performance.now() - lastRunAt;
    if (elapsed < MIN_TRANSFORM_INTERVAL) {
      transformRaf = requestAnimationFrame(runTransform);
      return;
    }
  }
  lastRunAt = performance.now();
  const src = pendingSrc;
  pendingSrc = null;
  hoistRef.value = hoistArtifacts(wrapWorkspacePaths(defuseFilenameAutolinks(demoteLatexFences(src || ''))));
}
watch(() => props.markdown, (src) => {
  pendingSrc = src;
  if (props.live) {
    if (transformRaf == null) transformRaf = requestAnimationFrame(runTransform);
  } else {
    if (transformRaf != null) { cancelAnimationFrame(transformRaf); transformRaf = null; }
    runTransform();
  }
}, { immediate: true });
onBeforeUnmount(() => { if (transformRaf != null) cancelAnimationFrame(transformRaf); if (dismissRaf != null) cancelAnimationFrame(dismissRaf); });

onMounted(() => {
  window.addEventListener('scroll', dismissStrandedSmTooltips, { capture: true, passive: true });
  window.addEventListener('resize', dismissStrandedSmTooltips);
});
onBeforeUnmount(() => {
  window.removeEventListener('scroll', dismissStrandedSmTooltips, { capture: true });
  window.removeEventListener('resize', dismissStrandedSmTooltips);
});
</script>

<template>
  <!-- .prose keeps ajelix.css's global markdown rules (lists, inline code,
       code cards); scoped overrides below retune typography to tokens. -->
  <div class="prose prose-body" @click="onProseClick" @keydown="onChipKeydown">
    <Markdown :content="hoistRef.text" :mode="'static'" :extensions="extensions" :components="components" :harden-options="hardenOptions" :ui-components="smUiComponents" class="sm-host" data-streaming-host />
  </div>
</template>

<style scoped>
.prose-body { font-size: var(--ws-fs-15); line-height: 1.6; color: var(--ws-ink); max-width: 100%; }
.prose-body :deep(p) { margin: 0 0 .75em; }
.prose-body :deep(p:last-child) { margin-bottom: 0; }
.prose-body :deep(h1), .prose-body :deep(h2), .prose-body :deep(h3), .prose-body :deep(h4) { color: var(--ws-ink); font-weight: 600; margin: 1.1em 0 .4em; }
.prose-body :deep(h1) { font-size: var(--ws-fs-17); }
.prose-body :deep(h2), .prose-body :deep(h3) { font-size: var(--ws-fs-15); }
.prose-body :deep(strong) { color: var(--ws-ink); font-weight: 600; }
.prose-body :deep(a) { color: var(--ws-primary); text-decoration: underline; text-underline-offset: 2px; }
.prose-body :deep(hr) { border: 0; border-top: 1px solid var(--ws-border); margin: 1em 0; }
.prose-body :deep(blockquote) { margin: .5em 0; padding: 0 0 0 12px; border-left: 2px solid var(--ws-border); color: var(--ws-muted); }
.prose-body :deep(table) { display: block; max-width: 100%; overflow-x: auto; border-collapse: collapse; font-size: var(--ws-fs-13); }
.prose-body :deep(th), .prose-body :deep(td) { border: 1px solid var(--ws-border); padding: 4px 10px; text-align: left; }
.prose-body :deep(th) { background: var(--ws-surface-50); font-weight: 500; color: var(--ws-ink); }
.prose-body :deep(td) { color: var(--ws-muted); }
</style>
