<!--
  PdfViewer — continuous-scroll PDF rendering via @tato30/vue-pdf.
  ALL pages in one scrollable column (the "first page only" complaint:
  the old layout rendered a single page with prev/next buttons). Pages
  render lazily on approach (IntersectionObserver): a fast scroll past
  page 40 never rasterizes pages 2–39 unless they touch the viewport.
  The annotation layer is OFF — pdfjs 6.2's link-annotation sorter throws
  'object null is not iterable' on PDFs whose link annotations carry null
  rects (pdf.mjs #addElementsToDOM destructures data.rect); text layer
  stays ON (select/copy). Zoom + rotate apply to every page.
  Loaded ASYNC by FilePreview so pdfjs (~2MB + WASM worker) never enters
  the main chat bundle. Bytes come from the same authenticated blob URL
  the old iframe path used (tenant-storage download).
-->
<script setup>
import { ref, computed, watch, nextTick, onBeforeUnmount } from 'vue';
import { WsIconButton } from '../ui/index.js';
// Library imports were LOST at some point (usePDF undefined on mount,
// VuePDF unresolved → 'Invalid vnode type'): restore the @tato30/vue-pdf
// contract — usePDF for the doc lifecycle, VuePDF for page canvases.
import { VuePDF, usePDF } from '@tato30/vue-pdf';
import { GlobalWorkerOptions } from 'pdfjs-dist';
// pdfjs needs a WORKER SCRIPT URL. Left unset, @tato30/vue-pdf installs its own
// default: a `data:text/javascript;base64,…` URL (its dist: `const gZ = …`).
// Our CSP allows `worker-src 'self' blob:` — data: is NOT permitted — so the
// worker never loads, pdfjs falls back to a fake worker, that fails too, and the
// viewer sits at "Rendering…" forever with numPages = 0 (the counter reads
// "1 / 0"). `?url` makes Vite emit the worker as a real same-origin asset.
import pdfWorkerUrl from 'pdfjs-dist/build/pdf.worker.min.mjs?url';
GlobalWorkerOptions.workerSrc = pdfWorkerUrl;
// The text layer is ENABLED (:text-layer="true") so text is selectable — but
// pdfjs renders it as REAL DOM text over the canvas. Without its stylesheet the
// spans have no absolute positioning and no transparent colour, so the whole
// page text reflows as a visible block BELOW the canvas (a raw text dump).
// The library ships the rules scoped to its own .page wrapper; the subpath must
// be the exported one — '@tato30/vue-pdf/dist/style.css' is NOT in its exports
// map and fails to resolve.
import '@tato30/vue-pdf/style.css';

const props = defineProps({
  blobUrl: { type: String, default: null },
  pdfData: { type: Object, default: null },
});

const scale = ref(1);
const rotation = ref(0);

// ── page width (the 'fullscreen page' fix) ──
// The canvas gets style.width = viewport-width px from the lib; leaving the
// wrapper free-stretching made a fullscreen dock stretch pages to ~1400px.
// We OWN the layout instead: a US-Letter page is 612pt wide, so 1:1 = 612px
// ('fit width' measures the actual scroll container and scales to it).
const PAGE_PT = 612;                       // US-Letter portrait width in pt
// Rotated 90/270 the page's VISUAL width becomes its HEIGHT (792pt) — the
// lib sizes the canvas from the rotated viewport, so a 612pt column clips
// the canvas into the neighboring pages. Swap the column dims with rotation.
const columnWidth = computed(() =>
  Math.round((rotation.value % 180 === 0 ? PAGE_PT : 792) * scale.value));
// fit-width zoom: container clientWidth / 612pt (recomputed on click; the
// container may not exist during mount).
const rootEl = ref(null);
function fitWidth() {
  const w = rootEl.value ? rootEl.value.clientWidth - 32 : 0;   // -2*16px padding
  scale.value = w > 100 ? Math.round((w / PAGE_PT) * 10) / 10 : 1;
}
function zoom(delta) {
  scale.value = Math.min(4, Math.max(0.5, Math.round((scale.value + delta) * 10) / 10));
}
function rotate() { rotation.value = (rotation.value + 90) % 360; }

// ── jump-to-page ──
const pageInput = ref('1');
const jumpFocused = ref(false);            // typing → scroll spy doesn't steal the value
function jumpToPage() {
  const n = parseInt(pageInput.value, 10);
  if (!n || n < 1 || n > numPages.value || !rootEl.value) return;
  const target = rootEl.value.querySelector(`[data-page="${n}"]`);
  if (!target) return;
  // Untouched placeholder still holds an aspect-ratio box — height is good
  // enough to scroll to even before render completes.
  target.scrollIntoView({ behavior: 'smooth', block: 'start' });
}
// Scroll spy: which page's box is at/above the container's midline.
function onScroll() {
  const root = rootEl.value;
  if (!root || jumpFocused.value) return;
  const mid = root.scrollTop + root.clientHeight * 0.35;
  let best = 1;
  for (const el of root.querySelectorAll('[data-page]')) {
    if (el.offsetTop <= mid) best = Number(el.dataset.page) || best;
    else break;
  }
  pageInput.value = String(best);
}

const loadError = ref('');

// Pass a reactive source REF, not a raw value. FilePreview fetches bytes
// asynchronously after this component mounts; usePDF reloads whenever the ref
// updates. When raw Uint8Array bytes are provided, pass a fresh copy (`slice()`)
// directly so pdf.js transfers them straight to its worker without a `fetch(blob:)`
// round-trip; fall back to `blobUrl` for URL-only callers.
const src = computed(() => {
  if (props.pdfData instanceof Uint8Array && props.pdfData.byteLength > 0) {
    return { data: props.pdfData.slice() };
  }
  return props.blobUrl || '';
});
const { pdf, pages } = usePDF(src, {
  onError(err) {
    console.error('[PdfViewer] failed to load PDF:', err);
    loadError.value = err?.message || 'Could not render this PDF.';
  },
});

const numPages = computed(() => pages.value || pdf.value?.numPages || 0);
const pageList = computed(() => Array.from({ length: numPages.value }, (_, i) => i + 1));

// ── lazy page rendering ──
// A page mounts its <VuePDF> only after its placeholder entered the
// viewport (with margin, so the render starts BEFORE the user sees it).
// Placeholder height: US-Letter-ish ratio at current scale — approximate
// is fine; the real canvas replaces it on mount.
const renderedPages = ref(new Set());
const RENDER_WINDOW = 6;      // rendered pages above + below the viewport
const renderOrder = [];       // LRU: page → oldest-first; trim from the front
let observer = null;

function isRendered(p) { return renderedPages.value.has(p); }
function markRendered(p) {
  if (renderedPages.value.has(p)) return;
  const next = new Set(renderedPages.value);
  next.add(p);
  renderedPages.value = next;
  renderOrder.push(p);
  // Memory bound: a 300-page document kept EVERY page ever intersected
  // mounted (canvas + text layer each, hundreds of MB) because pages were
  // unobserved after first render and never unmounted. Evict pages far
  // outside the current window; their placeholder re-arms via re-observe.
  while (renderOrder.length > RENDER_WINDOW * 2) {
    const evict = renderOrder.shift();
    if (evict === p) { renderOrder.push(evict); break; }   // shouldn't happen
    const after = new Set(renderedPages.value);
    after.delete(evict);
    renderedPages.value = after;
    const el = rootEl.value?.querySelector(`[data-page="${evict}"]`);
    if (el) observer?.observe(el);
  }
}

function setupObserver() {
  observer?.disconnect();
  if (!rootEl.value || typeof IntersectionObserver === 'undefined') {
    // No observer support → render everything (correct, just heavier).
    pageList.value.forEach(markRendered);
    return;
  }
  observer = new IntersectionObserver((entries) => {
    for (const e of entries) {
      if (!e.isIntersecting) continue;
      const p = Number(e.target.dataset.page);
      if (p) markRendered(p);
      // Keep observing: the eviction path needs intersection events to
      // RE-render evicted pages when the user scrolls back to them.
    }
  }, { root: rootEl.value, rootMargin: '600px 0px' });
  for (const el of rootEl.value.querySelectorAll('[data-page]')) observer.observe(el);
}

// Document loaded (or switched to a new PDF) → wait for Vue to flush `[data-page]`
// placeholders before attaching IntersectionObserver.
watch([pdf, numPages], ([, n]) => {
  if (!n) return;
  loadError.value = '';
  renderedPages.value = new Set();
  renderOrder.length = 0;
  void nextTick(() => requestAnimationFrame(setupObserver));
}, { immediate: true });
onBeforeUnmount(() => observer?.disconnect());

// Reset on new file.
watch(() => [props.pdfData, props.blobUrl], () => {
  loadError.value = '';
  scale.value = 1; rotation.value = 0;
  pageInput.value = '1';
});
</script>

<template>
  <div class="pdf-root">
    <!-- Toolbar: page jump · zoom · rotate -->
    <div class="pdf-toolbar">
      <form class="pdf-jump" @submit.prevent="jumpToPage">
        <input v-model="pageInput" inputmode="numeric" @focus="jumpFocused = true" @blur="jumpFocused = false"
               class="pdf-jump-input"
               :aria-label="'Jump to page (1-' + numPages + ')'" :placeholder="'1-' + numPages" />
        <span class="pdf-jump-total">/ {{ numPages }}</span>
      </form>
      <span class="pdf-sep"></span>
      <WsIconButton icon="minus" label="Zoom out" @click="zoom(-0.2)" />
      <span class="pdf-scale">{{ Math.round(scale * 100) }}%</span>
      <WsIconButton icon="plus" label="Zoom in" @click="zoom(0.2)" />
      <WsIconButton icon="expand" label="Fit width" @click="fitWidth" />
      <WsIconButton icon="replay" label="Rotate" @click="rotate" />
    </div>
    <!-- Continuous page column: pages sized by zoom (612pt × scale), never
         stretched by the container — the 'page on fullscreen' fix. -->
    <div ref="rootEl" class="pdf-scroll ws-scroll-thin" @scroll.passive="onScroll">
      <div v-if="numPages" class="mx-auto flex flex-col items-center gap-3" :style="{ width: columnWidth + 'px', maxWidth: '100%' }">
        <div v-for="p in pageList" :key="p"
             class="pdf-page"
             :style="isRendered(p) ? { height: 'auto' } : { aspectRatio: rotation % 180 === 0 ? '8.5 / 11' : '11 / 8.5' }"
             :data-page="p">
          <VuePDF v-if="isRendered(p)" :pdf="pdf" :page="p" :scale="scale"
                  :rotation="rotation" :text-layer="true" :annotation-layer="false" />
          <div v-else class="pdf-page-num" aria-hidden="true">
            {{ p }}
          </div>
        </div>
      </div>
      <div v-else-if="loadError" class="pdf-rendering pdf-error" role="alert">{{ loadError }}</div>
      <div v-else class="pdf-rendering">Rendering…</div>
    </div>
  </div>
</template>

<style scoped>
.pdf-root { height: 100%; display: flex; flex-direction: column; background: var(--ws-surface-50); }
.pdf-toolbar {
  flex-shrink: 0; display: flex; align-items: center; justify-content: center; gap: 4px;
  padding: 6px 12px; background: var(--ws-surface);
  border-bottom: 1px solid var(--ws-border);
  font-size: var(--ws-fs-12); color: var(--ws-muted);
}
.pdf-jump { display: flex; align-items: center; gap: 4px; }
.pdf-jump-input {
  height: 28px; width: 56px; padding: 0 6px; text-align: center;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-12); font-variant-numeric: tabular-nums;
  transition: border-color var(--ws-dur-fast) ease;
}
.pdf-jump-input:focus { border-color: var(--ws-primary); outline: none; }
.pdf-jump-total { color: var(--ws-muted); font-variant-numeric: tabular-nums; }
.pdf-sep { width: 1px; height: 20px; background: var(--ws-border); margin: 0 4px; }
.pdf-scale { font-variant-numeric: tabular-nums; width: 40px; text-align: center; }
.pdf-scroll { flex: 1; overflow: auto; padding: 16px; }
.pdf-page { background: var(--ws-surface); box-shadow: var(--ws-shadow); width: 100%; position: relative; }
.pdf-page-num {
  position: absolute; inset: 0; display: flex; align-items: center; justify-content: center;
  font-size: var(--ws-fs-13); color: var(--ws-muted); user-select: none;
}
.pdf-rendering { height: 100%; display: flex; align-items: center; justify-content: center; font-size: var(--ws-fs-13); color: var(--ws-muted); }
.pdf-error { color: var(--ws-danger, #c62828); padding: 16px; text-align: center; }
</style>
