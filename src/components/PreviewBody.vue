<!--
  PreviewBody — the type-aware render surface for FilePreview.
  ONE component owns the "what does a preview look like for this file?"
  question. FilePreview keeps only chrome (header, tabs, states).

  Vue 3.5 patterns:
    • computed type resolution from (ext, explicit type hint, virtual flag)
    • tab model as a derived state machine: preview-first for every
      renderable type; code is the FALLBACK view for textual types, and the
      ONLY view for pure-code with no meaningful preview
    • slots not needed: each branch is a first-class <template> arm; the tab
      bar is derived, not hand-maintained
    • file virtual artifacts (chip-opened snippets) render through the SAME
      pipeline — path==null just means "no fetch", content is in memory
-->
<script setup>
import { computed, ref, watch, onWatcherCleanup, useTemplateRef } from 'vue';
import WsIcon from '../ui/WsIcon.vue';
import { Markdown } from 'vue-stream-markdown';
import { smComponents, smHardenOptions, smExtensions, smUiComponents } from '../utils/smConfig.js';
import { highlightSource } from '../utils/highlight.js';
import { forDisplay } from '../utils/markdown.js';
import DOMPurify from 'dompurify';
import CsvGrid from './CsvGrid.vue';

import UiSpinner from './UiSpinner.vue';


const props = defineProps({
  // file descriptor, same shape FilePreview owns:
  //   { path, name, size, virtualContent? }
  file: { type: Object, required: true },
  // the in-memory file body (already fetched by the host), or '' while loading
  content: { type: String, default: '' },
  // host's resolved type ('' = not resolved yet)
  type: { type: String, default: '' },
  // loading / error passthrough so this component paints all states
  loading: { type: Boolean, default: false },
  error: { type: String, default: '' },
  // two-way tab state (host also needs it for its lane header)
  viewTab: { type: String, default: 'preview' },
  // The host may render the Preview/Code toggle in its own header — the
  // in-body toggle would then be duplicate chrome.
  hideTabs: { type: Boolean, default: false },
  // Real-URL render mode: the host's inline-preview endpoint for WORKSPACE
  // files. The frame then takes its CSP from that response (`sandbox
  // allow-scripts` = opaque origin) instead of inheriting the app's
  // script-src — CDN <script> tags in LLM-authored HTML render faithfully.
  // Virtual artifacts (no workspace path) keep the srcdoc mode below.
  previewUrl: { type: String, default: '' },
});
const emit = defineEmits(['update:viewTab']);

// ── Table wheel relay ──
//
// stream-markdown wraps every table in `overflow-y-auto` — a scroll container.
// With no maxHeight configured it never scrolls itself, but the BROWSER still
// gives it the wheel gesture: the event lands on that wrapper and the outer
// preview never moves, so hovering a table froze the whole pane (reported
// 2026-11-09). The chat conversation hit exactly this and relays the gesture
// manually; the preview needs the same.
//
// Vertical intent scrolls the preview. Horizontal intent is left to the table,
// which genuinely needs it for wide tables.
const mdHost = useTemplateRef('mdHost');
function onTableWheel(e) {
  if (!e.target.closest?.('[data-stream-markdown="table-inner-wrapper"]')) return;
  if (Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return;
  const host = mdHost.value;
  if (!host) return;
  e.preventDefault();
  host.scrollTop += e.deltaY;
}

const ext = computed(() => {
  const n = props.file?.name || '';
  const i = n.lastIndexOf('.');
  return i > 0 ? n.slice(i + 1).toLowerCase() : '';
});

// ── renderability model ─────────────────────────────────────────────
// Reactive expression of the resolved kind — the SINGLE source for every
// renderability computed below (and safe to expose in template context).
const resolvedType = computed(() => props.type || '');

// 'render'  = composed/visual result exists (html, md, latex, mermaid, svg,
//             data, code+previewable) — preview tab makes sense
// 'media'   = image/video/audio/pdf — single view, no tabs
// 'raw'     = plain file — code/text is the only meaningful view
const isHtml   = computed(() => resolvedType.value === 'html');
const isMd     = computed(() => ['markdown', 'md'].includes(resolvedType.value));
const isLatex  = computed(() => ['tex', 'latex', 'tikz'].includes(ext.value));
const isMermaid= computed(() => resolvedType.value === 'mermaid' || ['mmd', 'mermaid'].includes(ext.value) || /^\s*(graph|flowchart|sequenceDiagram|classDiagram|stateDiagram|erDiagram|gantt|pie)\b/.test(props.content));
const isSvg    = computed(() => resolvedType.value === 'svg');

// A .mermaid/.mmd FILE is raw diagram source — no fence, no code block. The
// renderer below only upgrades <code class="language-mermaid"> elements, so
// feeding raw source to <Markdown> produced plain text and the diagram never
// rendered (chat worked because a ```mermaid fence creates that element).
// Wrap a bare mermaid file in a fence so the md pipeline emits the element the
// renderer expects. Markdown files already carry their own fences — untouched.
const mdSource = computed(() => {
  // Markdown FILES render through the same display seam as chat prose, so a
  // workspace path inside a document becomes a pill (or a clean relative name)
  // exactly as it does in a message. The preview pane used to render raw
  // content, which is how `/mnt/workspace/...` reached the user as plain text
  //. Mermaid keeps its own fence handling below.
  // forDisplay returns { text, keys } — the hoisted-artifact wrapper, not a
  // string. Passing that object to <Markdown :content> made the renderer emit
  // an empty <div class="stream-markdown">, so the Preview tab was blank while
  // Code worked. Chat avoided it by passing hoistRef.text; unwrap here.
  if (isMd.value) return forDisplay(props.content).text;
  if (!isMermaid.value) return props.content;
  const body = props.content ?? '';
  // Already fenced (someone pasted a full block): don't double-wrap.
  if (/^\s*```/.test(body)) return body;
  return '```mermaid\n' + body.replace(/\s+$/, '') + '\n```';
});
// SVG preview: the file body is FOREIGN markup (workspace-shared files) —
// never bind it raw. DOMPurify with an SVG profile strips <script>,
// event handlers (onload=...), and javascript: URLs before v-html.
const sanitizedSvg = computed(() => DOMPurify.sanitize(props.content, {
  USE_PROFILES: { svg: true, svgFilters: true },
  ADD_TAGS: ['style'],
  FORBID_TAGS: ['script', 'foreignObject'],
  FORBID_ATTR: ['onload', 'onerror', 'onclick', 'onmouseover'],
}));
// Delimited tabular → CsvGrid table view; structured data → source view.
const isTable  = computed(() => ['csv', 'tsv'].includes(resolvedType.value));
const isDataTree = computed(() => ['json', 'xml', 'data'].includes(resolvedType.value));
const isMedia  = computed(() => ['image', 'video', 'audio', 'pdf'].includes(resolvedType.value));
const isTexty  = computed(() => ['code', 'text', 'data', 'csv', 'html', 'markdown', 'svg', 'latex', 'mermaid', 'other'].includes(resolvedType.value));

function typeIs(t) { return resolvedType.value === t; }

// Tab model: preview-first everywhere it makes sense. Tabs appear only for
// textual types where BOTH views exist; media has no tabs; pure code with
// no renderer falls back to code-as-main (legacy behavior preserved).
const hasTabs = computed(() => {
  if (isMedia.value) return false;
  // latex/mermaid render via md pipeline → preview real; code tab available
  return isHtml.value || isMd.value || isLatex.value || isMermaid.value || isDataTree.value || isTable.value || isSvg.value ||
         (isTexty.value && resolvedType.value !== 'other');
});

// On file switch: always START on preview when tabs exist; otherwise the
// only view. (This is the "open preview by default" ask.)
// MOUNT seeds from the host's viewTab, not a hardcoded 'preview': leaving
// Edit unmounts this component, and the host re-mounts it with
// viewTab='code' when the user picked Code — a hardcoded seed emitted
// 'preview' back up and clobbered the choice. A REAL file switch still resets to preview.
const tab = ref(props.viewTab === 'code' ? 'code' : 'preview');
watch(() => props.file, () => {
  // immediate:true runs on MOUNT too — reset only on a REAL file change,
  // not on first fire (the mount seed above may legitimately be 'code':
  // the host re-mounts this component when the user picked Code from Edit;
  // hardcoding preview here emitted 'preview' up and clobbered it again).
  tab.value = props.viewTab === 'code' ? 'code' : 'preview';
  emit('update:viewTab', tab.value);
}, { immediate: true });
// Header-driven toggle: the host's segmented control updates viewTab; the
// internal tab must follow (single source of truth = the emitted value).
watch(() => props.viewTab, (v) => { if (v && v !== tab.value) tab.value = v; });

function setTab(t) {
  tab.value = t;
  emit('update:viewTab', t);
}

// ── rendered content ────────────────────────────────────────────────
// markdown pipeline for md/latex/mermaid (svg-in-md flows through it too)

// Mermaid is rendered by the markdown renderer's own extension (see
// utils/smConfig.js). This component used to post-process the DOM afterwards,
// but the library's output shape never matched the selector and the lazy import
// resolved the @stream-markdown/mermaid PLUGIN rather than mermaid.js, so
// initialize() did not exist and the failure was swallowed by `catch { return }`.
// No post-processing remains: the fence renders as a diagram during parsing.


// code → light syntax tint (delegated to utils/highlight.js — placeholder-
// guarded passes so nothing ever re-matches markup a previous pass inserted).
const highlighted = computed(() => highlightSource(props.content, resolvedType.value));

defineExpose({ tab, hasTabs });

// ── big-HTML guard v2 ──
// Chart exports (Plotly/Chart.js) carry megabytes of JS whose parse+exec
// stalls for seconds INSIDE the child frame. Three rules keep the UI alive:
//   1. ONE mount per file: the [file, content] watcher double-fires per
//      switch (blank content, then the body) — the blank fire must NOT tear
//      down + remount the frame (that parsed Plotly twice per open).
//   2. DEFER the first load past the enter transition (350ms) — the frame's
//      parse never contends with panel animation frames.
//   3. LOAD COVER: the iframe reports readiness via its own load event; the
//      cover spinner paints until then, so a 2-3s parse reads as "working".
const DEFER_MS = 350;
let deferTimer = null;

const frameSrc = ref('');                // deferred mount payload
const frameIsUrl = ref(false);          // true -> render via :src (blob URL), false -> :srcdoc
let blobUrl = null;                     // last artifact-preview URL (revoke on switch)
// Antiforgery token for the artifact-preview POST: fetched once per session
// (the BFF binds the request token to its cookie at mint time), cached
// module-wide, transparently refreshed once if the POST is rejected
// (stale pair — e.g. the session cookie was renewed server-side).
let afToken = null;
async function antiforgeryToken(force = false) {
  if (afToken && !force) return afToken;
  const r = await fetch('/api/antiforgery/token', { credentials: 'same-origin' });
  if (!r.ok) return null;
  afToken = (await r.json()).token;
  return afToken;
}
/**
 * Guarantee UTF-8 decoding for HTML fragments/documents rendered in a blob: or
 * srcdoc iframe. Bare fragments (e.g. `<p>...</p>` containing Latvian, Cyrillic,
 * CJK, or emoji text) lack `<meta charset>`, and a `Blob` with bare
 * `type: 'text/html'` causes Chromium/WebView2 to fall back to Windows-1252,
 * producing mojibake (`â€“`, `Ä«`, `Ä`).
 */
function ensureUtf8Html(html) {
  const s = String(html ?? '');
  if (/<meta\s[^>]*charset\s*=/i.test(s)) return s;
  if (/<head(\s[^>]*)?>/i.test(s)) {
    return s.replace(/<head(\s[^>]*)?>/i, '$&<meta charset="utf-8">');
  }
  return `<meta charset="utf-8">${s}`;
}

// POST the artifact body to the BFF and resolve with the URL that carries
// its own `sandbox allow-scripts allow-popups` response CSP.
async function artifactPreviewUrl(html) {
  try {
    const token = await antiforgeryToken();
    const post = (t) => fetch('/api/artifact/preview', {
      method: 'POST', credentials: 'same-origin',
      headers: {
        'Content-Type': 'text/html; charset=utf-8',
        ...(t ? { 'X-Request-Verification-Token': t } : {}),
      },
      body: html,
    });
    let r = await post(token);
    if (r.status === 400) {   // stale token pair — mint once and retry
      const retry = await antiforgeryToken(true);
      if (retry) r = await post(retry);
    }
    if (!r.ok) return null;
    const text = ensureUtf8Html(await r.text());
    if (blobUrl) URL.revokeObjectURL(blobUrl);
    blobUrl = URL.createObjectURL(new Blob([text], { type: 'text/html;charset=utf-8' }));
    return blobUrl;
  } catch { return null; }
}
const frameLoading = ref(false);

function frameOnLoad() { frameLoading.value = false; }

watch(() => [props.file, props.content, props.previewUrl], ([f, c, purl]) => {
  // ignore the blank intermediate fire on HOSTED files (file flip nulls
  // content first). Virtual files (artifact snippets, path=null) arrive
  // with content already in memory — they must NEVER early-return here.
  if (f?.path && !c && !purl) return;

  // Vue 3.5: framework-scheduled cleanup before re-run/unmount — kills the
  // deferred mount so a superseded run can't paint after cleanup.
  onWatcherCleanup(() => {
    if (deferTimer) { clearTimeout(deferTimer); deferTimer = null; }
    frameSrc.value = '';
    frameLoading.value = false;
    if (blobUrl) { URL.revokeObjectURL(blobUrl); blobUrl = null; }
  });

  // Frame needs: html TYPE + body. Virtual files (no path) qualify when the
  // artifact's language maps to html — the memory content IS the document.
  // This block previously required f?.path, which made every artifact-HTML
  // preview mount a cover spinner forever (content never reached frameSrc).
  const virtual = !f?.path && !!c;
  if ((!f?.path && !virtual) || !typeIs('html') || (!c && !purl)) {
    frameSrc.value = '';
    frameLoading.value = false;
    return;
  }

  frameLoading.value = true;
  frameSrc.value = '';
  if (purl) {
    frameIsUrl.value = true;
    frameSrc.value = purl;
    return;
  }
  deferTimer = setTimeout(() => {
    deferTimer = null;
    artifactPreviewUrl(c).then((u) => {
      if (u) { frameIsUrl.value = true; frameSrc.value = u; }
      else { frameIsUrl.value = false; frameSrc.value = ensureUtf8Html(c); }
    });
  }, DEFER_MS);
}, { immediate: true });
</script>
<template>
  <div class="h-full flex flex-col">

    <!-- Tab segmented control (derived, icon-only like the rest of the app) -->
    <div v-if="hasTabs && !hideTabs" class="pb-tabs">
      <button @click="setTab('preview')" title="Preview" :aria-pressed="tab === 'preview' ? 'true' : 'false'"
              :class="['pb-tab', tab === 'preview' ? 'on' : '']">
        <WsIcon name="eye" :size="14" />
        <span class="sr-only">Preview</span>
      </button>
      <button @click="setTab('code')" title="Code" :aria-pressed="tab === 'code' ? 'true' : 'false'"
              :class="['pb-tab', tab === 'code' ? 'on' : '']">
        <WsIcon name="code" :size="14" />
        <span class="sr-only">Code</span>
      </button>
    </div>

    <!-- ── HTML: sandboxed frame ── -->
    <template v-if="isHtml">
      <!-- HTML preview, two modes: workspace files render via a REAL url
           (previewUrl -> /api/storage/preview, whose response carries its
           own `CSP: sandbox allow-scripts`) so CDN <script> tags in
           LLM-authored HTML are NOT blocked by the app CSP — a real-URL
           frame takes its policy from its own response, while srcdoc/blob
           frames INHERIT the parent script-src and can never relax it.
           Virtual artifact snippets (no path) keep srcdoc + the sandbox
           attribute (opaque origin, app CSP applies). -->
      <!-- ONE container owns the space; the frame fills it absolutely and the
           load cover is an OVERLAY that crossfades away on the frame's own
           load event. Frame and cover are never flow siblings — two flex-1
           boxes here used to split the column for one paint window (the
           "grows + loader slides down" artifact). -->
      <div v-if="tab === 'preview'" class="flex-1 relative min-h-0 mt-2 overflow-hidden">
        <!-- URL frames (workspace file or virtual-artifact blob URL) render via
             :src — the frame is a distinct document, NOT subject to the app CSP
             (blob: URLs are a local document exemption). srcdoc frames inherit
             the parent script-src and can never load CDNs. The sandbox attr is
             kept on ALL html frames: opaque origin, no app cookies/storage. -->
        <iframe v-if="frameSrc && frameIsUrl" :key="frameSrc" :src="frameSrc"
                :sandbox="props.previewUrl ? 'allow-scripts allow-same-origin allow-forms allow-modals allow-popups allow-downloads' : 'allow-scripts allow-popups'"
                title="HTML preview"
                class="absolute inset-0 w-full h-full border-0 pb-frame" @load="frameOnLoad"></iframe>
        <iframe v-else-if="frameSrc" :srcdoc="frameSrc" sandbox="allow-scripts allow-popups" title="HTML preview"
                class="absolute inset-0 w-full h-full border-0 pb-frame" @load="frameOnLoad"></iframe>
        <Transition name="preview-cover">
          <div v-if="!frameSrc || frameLoading" class="absolute inset-0 flex items-center justify-center pb-frame">
            <!-- spinner is UiSpinner, not a registry glyph -->
            <UiSpinner :size="28" />
          </div>
        </Transition>
      </div>
      <pre v-if="tab === 'code'" class="flex-1 overflow-auto pv-grid-scroll px-4 py-3 leading-relaxed pv-code-text pv-code-surface"><code v-html="highlighted"></code></pre>
    </template>

    <!-- ── SVG ── -->
    <template v-else-if="isSvg">
      <div v-if="tab === 'preview'" class="flex-1 overflow-auto pv-grid-scroll flex items-center justify-center p-4 pv-code-surface" v-html="sanitizedSvg"></div>
      <pre v-else class="flex-1 overflow-auto pv-grid-scroll px-4 py-3 leading-relaxed pv-code-text pv-code-surface"><code v-html="highlighted"></code></pre>
    </template>

    <!-- ── Markdown / LaTeX / Mermaid (md pipeline + tabs) ── -->
    <template v-else-if="isMd || isLatex || isMermaid">
      <div v-if="tab === 'preview'" ref="mdHost" class="sm-host flex-1 overflow-auto pv-grid-scroll p-4 prose prose-sm max-w-none mt-2"
           @wheel.capture="onTableWheel"><Markdown :content="mdSource" mode="static" :extensions="smExtensions" :components="smComponents" :harden-options="smHardenOptions" :ui-components="smUiComponents" /></div>
      <pre v-else class="flex-1 overflow-auto pv-grid-scroll px-4 py-3 leading-relaxed pv-code-text pv-code-surface"><code v-html="highlighted"></code></pre>
    </template>

    <!-- ── csv/tsv: sortable grid; structured data: tinted source ── -->
    <template v-else-if="isTable">
      <CsvGrid v-if="tab === 'preview'" :content="content" :type="type" />
      <pre v-else class="flex-1 overflow-auto pv-grid-scroll px-4 py-3 leading-relaxed pv-code-text pv-code-surface"><code v-html="highlighted"></code></pre>
    </template>

    <!-- json/xml: source-only view (a JSON file has no delimiters to imply
         columns; the tree view is the upgrade path if needed) -->
    <template v-else-if="isDataTree">
      <pre class="flex-1 overflow-auto pv-grid-scroll px-4 py-3 leading-relaxed pv-code-text pv-code-surface"><code v-html="highlighted"></code></pre>
    </template>

    <!-- non-textual types render by the HOST (image/video/audio/pdf blobs,
         office iframe) — here we only catch code/text/other -->
    <pre v-else-if="isTexty" class="flex-1 overflow-auto pv-grid-scroll px-4 py-3 leading-relaxed pv-code-text pv-code-surface"><code v-html="highlighted"></code></pre>
  </div>
</template>

<style scoped>
/* Token pass: code/data source surfaces + the html frame container.
   Frame + cover share one bg so the cover crossfade never shows a seam. */
.pb-tabs {
  flex-shrink: 0; display: flex; align-items: center;
  background: var(--ws-surface-100); border-radius: var(--ws-radius-md);
  padding: 2px; margin: 12px 16px 8px; width: fit-content;
}
.pb-tab {
  padding: 2px 8px; border-radius: var(--ws-radius-sm); border: 0;
  display: flex; align-items: center; justify-content: center;
  color: var(--ws-muted); background: none; cursor: pointer;
  transition: color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.pb-tab:hover { color: var(--ws-ink); }
.pb-tab.on { color: var(--ws-ink); background: var(--ws-surface); box-shadow: var(--ws-shadow); }
.pb-frame { background: var(--ws-surface); }
.pv-code-surface { background: var(--ws-surface); color: var(--ws-ink); }
/* Code is READING CONTENT — 14px mono (VS Code/GitHub parity; ISO 9241-303).
   text-xs (12px) was below the body-content legibility floor. */
.pv-code-text { font-size: var(--ws-fs-code); font-family: var(--ws-font-mono); }
</style>
