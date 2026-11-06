<!--
  StreamingMarkdown — single owner of markdown → rendered output for a
  message body. Backed by vue-stream-markdown (Comark stateful parser):
    • live path: mode="streaming" — the parser reuses the stable prefix and
      Vue preserves completed nodes; only the growing tail re-renders. Full
      arrival speed (no pacing, no typewriter), smooth by construction.
    • settled path: mode="static" — same parser, final text.
  Artifact chips (hoisted code blocks ≥5 lines) ride the SAME store
  (utils/markdown.js artifactStore) so the row's delegation + preview dock
  keep working; the chip element is provided via the components mapping so
  both paths render one identical affordance.
-->
<script setup>
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { Markdown } from 'vue-stream-markdown';
import { smComponents as components, smHardenOptions as hardenOptions, smExtensions as extensions, smUiComponents } from '../utils/smConfig.js';
import { hoistArtifacts, wrapWorkspacePaths, defuseFilenameAutolinks } from '../utils/markdown.js';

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
const props = defineProps({
  markdown: { type: String, default: '' },
  live: { type: Boolean, default: false },
});
const hoistRef = ref({ text: '', keys: [] });
// Fenced ```latex blocks: models often emit math this way, but a code
// fence renders as CODE — the user wants the math. Rewrite the fence to
// $$ delimiters before parsing so KaTeX picks it up.
function demoteLatexFences(raw) {
  if (!raw || !raw.includes('```')) return raw;
  return raw.replace(/(^|\n) {0,3}```\s*(latex|tex|math)\b[^\n]*\n([\s\S]*?)\n {0,3}```(?=\n|$)/gi,
    (_, pre, _lang, body) => pre + "$$\n" + body + "\n$$");
}

// Frame-aligned coalescing (the header comment promised this — the code
// didn't have it): while LIVE (streaming), SSE content events arrive 30-60/s
let pendingSrc = null;
let transformRaf = null;
let lastRunAt = 0;
// Minimum interval between transforms while live: rAF alone caps at display
// refresh (60/s), but the EXPENSIVE consumer downstream is the parser's code
// extension — Shiki re-tokenizes the whole growing code block per parse (no
// prefix reuse in @stream-markdown/code). ~15 updates/s is visually
// indistinguishable for text growth and cuts highlight work ~4x on
// code-heavy streams. Static mode ignores the throttle (single final run).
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
// STATIC for live too: the library's streaming parser reuses the stable
// prefix and renders the growing tail as plain text INSIDE the last open
// paragraph — paragraph breaks (\n\n) arriving mid-stream are consumed
// (rendered glued: "tooling.No", "instead:Workbook saved") until finalize;
// static re-parses the full text per update, which the frame coalescing
// already bounds at ~15/s. Cost: no word animation/caret; gain: the live
// render equals the settled one at every frame. */
const mode = 'static';   // library mode constant; `live` still drives the
                         // transform throttle + artifact streaming flag.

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
  <Markdown :content="hoistRef.text" :mode="mode" :extensions="extensions" :components="components" :harden-options="hardenOptions" :ui-components="smUiComponents" class="sm-host" data-streaming-host />
</template>
