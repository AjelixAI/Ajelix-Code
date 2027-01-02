<!--
  ToolStep — ONE step of an agent turn, rendered in place in the transcript.

  This is the "dev focused" row: the verb, the target, the diff, the duration,
  and a line of output, all visible without opening anything. The old design
  hid every step inside one collapsed group, so the transcript showed that work
  happened but never what it was.

  Detail is a disclosure, not a modal: click the row to expand the same
  ToolBodyView the grouped card used. Collapsed rows keep the diff and a short
  output preview, which is enough to skim a 40-step turn.
-->
<script setup>
import { computed, ref } from 'vue';
import { WsStatusIcon, WsIcon, WsChip } from '../ui/index.js';
import { verbFor, targetFor, metaFor, diffStats, composingMetaFor } from '../utils/toolVerbs.js';
import ToolBodyView from './ToolBodyView.vue';

const props = defineProps({
  tool: { type: Object, required: true },
  streaming: { type: Boolean, default: false },
});

const open = ref(false);

const state = computed(() => {
  const s = props.tool.status;
  if (s === 'executing') return 'running';
  if (s === 'pending') return 'pending';
  if (s === 'error') return 'error';
  if (s === 'cancelled') return 'cancelled';
  return 'done';
});

const diff = computed(() => diffStats(props.tool));

const duration = computed(() => {
  const t = props.tool;
  if (!t.finishedAt || !t.startedAt) return '';
  const ms = t.finishedAt - t.startedAt;
  if (!Number.isFinite(ms) || ms < 0) return '';
  return ms < 1000 ? `${ms}ms` : `${(ms / 1000).toFixed(1)}s`;
});

/**
 * ONE line of the result, on the collapsed row.
 *
 * Three lines was tried and reverted: it made every row 2-4x taller (a bash
 * row is 38px, a wrapped preview pushed it past 100px) and squeezed the
 * command chip into a ragged narrow column, so a turn of seven commands stopped
 * being skimmable. The full output belongs in the expanded body, which is one
 * click away; the row's job is to say WHAT ran and whether it worked.
 */
const preview = computed(() => {
  const r = props.tool.result;
  if (r == null || props.tool.status !== 'completed') return '';
  // Inspect only the leading slice instead of splitting an entire 32 KB tool
  // output into thousands of strings just to show one truncated line.
  const head = String(r).slice(0, 512);
  const lines = head.split('\n').map((l) => l.trim()).filter(Boolean);
  const first = lines.find((l) => !/^exit_code:\s*-?\d+$/i.test(l)) || lines[0] || '';
  return first.length > 120 ? first.slice(0, 120) + '…' : first;
});

const hasDetail = computed(() => {
  const t = props.tool;
  if (t.status === 'pending') return false;
  return Boolean(t.arguments || t.result != null);
});

function toggle() {
  if (hasDetail.value) open.value = !open.value;
}
function onKey(e) {
  if (e.key === 'Enter' || e.key === ' ') {
    e.preventDefault();
    toggle();
  }
}
</script>

<template>
  <div class="step" :data-status="tool.status" :data-open="String(open)">
    <div class="step-row" role="button" tabindex="0" :aria-expanded="String(open)"
         @click="toggle" @keydown="onKey">
      <WsStatusIcon :state="state" :size="14" class="step-status" />
      <span class="step-verb">{{ verbFor(tool) }}</span>
      <WsChip v-if="targetFor(tool)" class="step-target" :title="targetFor(tool)">{{ targetFor(tool) }}</WsChip>

      <!-- Diff first: for a file step it is the fact worth reading. -->
      <span v-if="diff" class="step-diff" :title="diff.created ? 'new file' : 'lines changed'">
        <span class="step-add">+{{ diff.added }}</span>
        <span v-if="diff.removed" class="step-del">−{{ diff.removed }}</span>
      </span>
      <span v-else-if="metaFor(tool)" class="step-meta">{{ metaFor(tool) }}</span>

      <span class="step-spacer" />
      <span v-if="preview" class="step-preview" :title="preview">{{ preview }}</span>
      <span v-if="tool.status === 'pending'" class="step-meta tabular-nums">{{ composingMetaFor(tool) }}</span>
      <span v-else-if="tool.status === 'executing'" class="step-meta">running…</span>
      <span v-else-if="tool.status === 'cancelled'" class="step-meta">stopped</span>
      <span v-if="duration" class="step-dur">{{ duration }}</span>
      <WsIcon v-if="hasDetail" name="chevron-right" :size="14" class="step-chev ws-chev" :data-open="String(open)" />
    </div>

    <div v-if="open && hasDetail" class="step-body">
      <ToolBodyView v-if="tool.name === 'bash'"
                    :tool="tool"
                    :cmd="typeof tool.arguments === 'string' ? tool.arguments : ''"
                    :out="tool.result != null ? String(tool.result) : ''" />
      <ToolBodyView v-else :tool="tool"
                    :text="typeof tool.result === 'string' ? tool.result : ''"
                    :file="targetFor(tool)" />
    </div>
  </div>
</template>

<style scoped>
/* Anatomy is INHERITED from the grouped card (ToolGroup's .tcg-row), not
   reinvented: 14px rows on --ws-row-h, 8px/14px padding, 10px gaps, ink text
   when done. A step in the transcript must look like a step in the group it
   replaced, or the redesign reads as a different product. */
/* Rows inside one card are hairline-separated, exactly like .tcg-step. */
.step + .step { border-top: 1px solid var(--ws-border); }
.step-row {
  display: flex; align-items: center; gap: 10px; width: 100%;
  min-height: var(--ws-row-h); padding: 8px 14px;
  /* No wrapping, ever: a row is one line of chrome. Content that does not fit
     truncates (chip, preview) instead of growing the row. */
  flex-wrap: nowrap; white-space: nowrap;
  font-size: var(--ws-fs-14); color: var(--ws-muted);
  cursor: pointer; border-radius: 0;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.step-row:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.step-row:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; border-radius: var(--ws-radius-sm); }
.step-status { flex: none; color: var(--ws-muted); }
.step[data-status="running"] .step-status { color: var(--ws-primary); }
.step[data-status="error"] .step-status { color: var(--ws-error); }
/* done/running/error rows read ink; pending stays muted (same rule as .tcg). */
.step[data-status="executing"] .step-row,
.step[data-status="completed"] .step-row,
.step[data-status="error"] .step-row { color: var(--ws-ink); }
.step-verb { flex: none; font-weight: 500; white-space: nowrap; color: inherit; }
/* The row must never overflow its card: the trailing status is the part a user
   reads, so shrinkable parts give way first. */
.step-row { min-width: 0; }
/* The target chip must be able to SHRINK. With `flex: none` it claimed its full
   text width first, leaving the preview a sliver and wrapping the row; a long
   command (netstat … | findstr …) then made every row taller and ragged. It is
   now shrinkable with a floor, so the command truncates instead of reflowing. */
.step-target {
  flex: 0 1 auto; min-width: 60px; max-width: 320px;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.step-meta { flex: none; font: 400 var(--ws-fs-12) var(--ws-font-mono); color: var(--ws-muted); }
/* Diff chips: same tier and treatment as .tcg-meta, so a file row's numbers sit
   in the same column as the other rows' meta. */
.step-diff {
  display: inline-flex; gap: 4px; flex: none;
  font: 400 var(--ws-fs-12) var(--ws-font-mono); font-variant-numeric: tabular-nums;
}
.step-add { color: var(--ws-ok, #2ea043); }
.step-del { color: var(--ws-danger, #d1242f); }
/* min-width:0 is REQUIRED. A flex item defaults to min-width:auto, so it
   refuses to shrink below its content and pushes the trailing siblings
   (`running…`, duration, chevron) past the card edge — the clipped right side
   in the reported screenshot. */
.step-spacer { flex: 1; min-width: 0; }
/* Exactly one line, ellipsised. `min-width:0` lets it shrink; the fixed
   single line means a long output can NEVER make the row taller. */
.step-preview {
  max-width: 40%; min-width: 0;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  color: var(--ws-muted); font: 400 var(--ws-fs-12) var(--ws-font-mono);
}
.step-dur { flex: none; font-size: var(--ws-fs-12); font-variant-numeric: tabular-nums; color: var(--ws-muted); }
.step-chev { flex: none; color: var(--ws-muted); }
/* body: 2px 14px 14px 38px, 13px muted — the grouped card's .tcg-body exactly. */
.step-body { padding: 2px 14px 14px 38px; font-size: var(--ws-fs-13); color: var(--ws-muted); }
@media (max-width: 900px) {
  .step-preview { display: none; }
}
</style>
