<!--
  ToolGroup — the "Tool Call Group" card (port of the old ChatMessageRow's
  tcg-* block; engine now lives in useToolGroupState.js).

  Anatomy (reference .group/.step):
    card border r10 shadow · head 40px (status · summary · chevron) ·
    2px progress (track surface-100, fill primary, .3s) ·
    steps px-14 hairline-separated · row min-h38 (status · verb · chip ·
    meta · spacer · duration · chevron) · body indent 26px.

  States: streaming → open unless user-closed; settled → auto-collapsed
  unless user-reopened; new run resets. Rows: newest pending/executing
  auto-opens (incl. composing), completed sweep-collapse, user click pins,
  orphaned delta keys pruned, pending rows disabled. Progress bar stays
  visible at 100% when done (dashboard spec: done = primary check + filled
  track).
-->
<script setup>
import { useId } from 'vue';
import { WsIcon, WsStatusIcon, WsCollapse, WsChip } from '../ui/index.js';
import { verbFor, targetFor, metaFor, liveVerbFor, diffStats, composingMetaFor } from '../utils/toolVerbs.js';
import ToolBodyView from './ToolBodyView.vue';
import { useToolGroupState } from './useToolGroupState.js';

const props = defineProps({
  msg: { type: Object, required: true },
  streaming: { type: Boolean, default: false },
});

const gid = useId();
const tools = () => props.msg.tools || [];
const s = useToolGroupState(tools, () => props.streaming);

// Group header status: error > running spinner > primary check. When
// streaming but awaiting the next turn (no executing tool), the spinner
// still runs — a reply is forming.
const headerState = () => {
  // Group-level liveness: ANY tool executing (or the turn still open)
  // shows the spinner — the header must not read as complete while step
  // 9 of 9 is still running.
  if (s.tcgState.value === 'error') return 'error';
  if (s.tcgState.value === 'running') return 'running';
  if (props.streaming && (s.toolSpinning.value || props.msg.awaitingNextTurn)) return 'running';
  // A group containing a tool the run never finished (Stop mid-tool) must not
  // claim completion either — same lie as the per-row checkmark.
  if (tools().some(t => t.status === 'cancelled')) return 'cancelled';
  return 'done';
};
/**
 * Row glyph. 'cancelled' (a tool the run never finished — set on stop) must not
 * fall through to 'done': a checkmark would claim a result the run never got.
 * WsStatusIcon's unknown-state fallback is a hollow circle, which reads as
 * "not completed" — exactly right here.
 */
const rowState = (t) => {
  if (t.status === 'executing') return 'running';
  if (t.status === 'pending') return 'pending';
  if (t.status === 'error') return 'error';
  if (t.status === 'cancelled') return 'cancelled';
  return 'done';
};

function onLiveWheel(t, e) {
  if (e.deltaY < 0) s.releaseLivePin(t); else s.rearmLivePin(t);
}
</script>

<template>
  <div v-if="tools().length" class="tcg" :data-state="s.tcgState.value" :data-open="String(s.groupOpen.value)">
    <button class="tcg-head" type="button" :aria-expanded="String(s.groupOpen.value)" :aria-controls="gid" @click="s.onGroupToggle()">
      <WsStatusIcon :state="headerState()" :size="14" class="tcg-status" />
      <span class="tcg-summary">
        <!-- The 'working' branch keys off tcgState, not runningTool: the
             gap between two tools (or awaitingNextTurn) has no running
             tool, and the old condition fell through to 'Worked for 5s'
             WHILE the group was still working. -->
        <template v-if="s.tcgState.value === 'running'">
          <b>{{ s.runningTool.value ? liveVerbFor(s.runningTool.value) : 'Working' }}</b><template v-if="s.runningTool.value && targetFor(s.runningTool.value)"> <WsChip class="tcg-target" :title="targetFor(s.runningTool.value)">{{ targetFor(s.runningTool.value) }}</WsChip></template><span class="tcg-sub">step {{ (s.runningIndex.value >= 0 ? s.runningIndex.value : tools().length - 1) + 1 }} of {{ tools().length }}</span>
        </template>
        <template v-else>
          <template v-if="headerState() === 'cancelled'"><b>Stopped</b><span class="tcg-sub">{{ tools().length }} step{{ tools().length === 1 ? '' : 's' }}</span></template>
          <template v-else-if="s.groupTotalSecs.value"><b>Worked for {{ s.groupTotalSecs.value }}</b><span class="tcg-sub">{{ tools().length }} step{{ tools().length === 1 ? '' : 's' }}</span></template><span v-else class="tcg-sub tcg-sub--solo">{{ tools().length }} step{{ tools().length === 1 ? '' : 's' }}</span>
        </template>
      </span>
      <WsIcon name="chevron-right" :size="14" class="tcg-chev ws-chev" :data-open="String(s.groupOpen.value)" />
    </button>
    <!-- The purple progress line is REMOVED (user, twice): the group
         header spinner already communicates liveness; a gradient fill
         under the card read as an underline of the whole group. -->

    <WsCollapse :open="s.groupOpen.value" :inert="!s.groupOpen.value || undefined">
      <div class="tcg-steps" :id="gid">
        <div v-for="(t, i) in tools()" :key="s.toolKey(t) || i" class="tcg-step" :data-status="t.status" :data-open="String(s.isRowOpen(t))">
          <button class="tcg-row" type="button" :aria-expanded="String(s.isRowOpen(t))"
                  :aria-controls="gid + '-body-' + i"
                  :disabled="t.status === 'pending'" @click="s.onRowToggle(t)">
            <WsStatusIcon :state="rowState(t)" :size="14" class="tcg-status" />
            <span class="tcg-verb">{{ verbFor(t) }}</span>
            <WsChip v-if="targetFor(t)" class="tcg-target" :title="targetFor(t)">{{ targetFor(t) }}</WsChip>
            <!-- A file step leads with its diff: that is the fact a dev reads
                 the transcript for. +added / −removed, not body size. -->
            <span v-if="diffStats(t)" class="tcg-diff" :title="diffStats(t).created ? 'new file' : 'lines changed'">
              <span class="tcg-add">+{{ diffStats(t).added }}</span><span v-if="diffStats(t).removed" class="tcg-del">−{{ diffStats(t).removed }}</span>
            </span>
            <span v-else-if="metaFor(t)" class="tcg-meta">{{ metaFor(t) }}</span>
            <span v-else-if="t.status === 'executing'" class="tcg-meta">running…</span>
            <span class="tcg-spacer"></span>
            <span v-if="t.status === 'pending'" class="tcg-meta tabular-nums">{{ composingMetaFor(t) }}</span>
            <span v-else-if="t.status === 'cancelled'" class="tcg-meta">stopped</span>
            <span v-if="s.toolDuration(t)" class="tcg-dur">{{ s.toolDuration(t) }}</span>
            <WsIcon v-if="t.status !== 'pending' && s.toolHasDetail(t)" name="chevron-right" :size="14" class="tcg-chev ws-chev" :data-open="String(s.isRowOpen(t))" />
            <span v-else class="tcg-chev-spacer" aria-hidden="true"></span>
          </button>
          <WsCollapse v-if="s.toolHasDetail(t)" :open="s.isRowOpen(t)" :inert="!s.isRowOpen(t) || undefined">
            <div class="tcg-body" :id="gid + '-body-' + i">
              <ToolBodyView v-if="s.isLiveToolDetail(t, props.streaming)"
                            :tool="t" :ref="el => s.setLivePre(t, el?.bodyEl ?? null)"
                            :text="s.liveToolView(t)?.text || ''" :lang="s.liveToolView(t)?.lang || ''"
                            :file="s.liveToolView(t)?.file || ''" :live="true"
                            :status-word="t.status === 'pending' ? 'writing' : 'running'"
                            @wheel.passive="e => onLiveWheel(t, e)"
                            @touchmove.passive="s.releaseLivePin(t)" />
              <ToolBodyView v-else-if="t.name === 'bash'"
                            :tool="t"
                            :cmd="s.rawArgsOf(t)"
                            :out="t.result != null ? s.rawResultOf(t) : ''" />
              <ToolBodyView v-else
                            :tool="t"
                            :text="s.staticTextOf(t)"
                            :lang="s.staticLangOf(t)"
                            :file="s.staticFileOf(t)" />
            </div>
          </WsCollapse>
        </div>
      </div>
    </WsCollapse>
  </div>
</template>

<style scoped>
.tcg {
  background: var(--ws-surface); border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg); overflow: hidden;
  box-shadow: var(--ws-shadow);
}
.tcg-head {
  display: flex; align-items: center; gap: 10px; width: 100%; min-height: var(--ws-row-h-head);
  padding: 9px 14px; background: none; border: 0; text-align: left;
  cursor: pointer; font-size: var(--ws-fs-14); color: var(--ws-muted); font-family: inherit;
  transition: background var(--ws-dur-fast) ease;
}
.tcg-head:hover { background: var(--ws-surface-50); }
.tcg-head:active { transform: scale(.995); }
.tcg-head:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; border-radius: var(--ws-radius-sm); }
.tcg-head .tcg-status { color: var(--ws-muted); }
.tcg[data-state="running"] .tcg-head .tcg-status { color: var(--ws-primary); }
.tcg[data-state="error"] .tcg-head .tcg-status { color: var(--ws-error); }
.tcg-summary { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--ws-muted); display: flex; align-items: baseline; gap: 8px; }
.tcg-summary b { font-weight: 500; color: var(--ws-ink); font-size: var(--ws-fs-14); }
/* Trailing segment ('step 3 of 5' / '6 steps') = the 12px meta tier —
   it previously ran inline with the verb at 13px and read as straggler
   text (user: 'falls a bit out'). A middle dot ::before keeps the
   Google-tool-row rhythm. */
.tcg-sub { flex: none; font-size: var(--ws-fs-12); color: var(--ws-muted); }
/* Settled WITHOUT a verb (no timing, e.g. after reload): the count is the
   whole line — it reads at the row tier, not the micro tier. */
.tcg-sub--solo { font-size: var(--ws-fs-14); color: var(--ws-ink); font-weight: 500; }
.tcg-sub--solo::before { content: none; }
.tcg-sub::before { content: '·'; margin-right: 8px; color: var(--ws-faint); }
.tcg-chev { flex: none; color: var(--ws-muted); }
.tcg-steps { padding: 0; }  /* hover wash spans full card width; inset lives in the row */
.tcg-step + .tcg-step { border-top: 1px solid var(--ws-border); }
.tcg-row {
  display: flex; align-items: center; gap: 10px; width: 100%; min-height: var(--ws-row-h);
  padding: 8px 14px; background: none; border: 0; text-align: left; cursor: pointer;
  font: inherit; font-size: var(--ws-fs-14); color: var(--ws-muted); border-radius: 0; font-family: inherit;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.tcg-row:hover:not(:disabled) { background: var(--ws-surface-50); color: var(--ws-ink); }
.tcg-row:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 2px; border-radius: var(--ws-radius-sm); }
.tcg-row:disabled { opacity: .6; cursor: default; }
.tcg-row:disabled .tcg-chev { visibility: hidden; }
/* done/running/error rows read ink (dashboard spec); pending stays muted */
.tcg-step[data-status="running"] .tcg-row,
.tcg-step[data-status="done"] .tcg-row,
.tcg-step[data-status="error"] .tcg-row { color: var(--ws-ink); }
.tcg-verb { flex: none; font-weight: 500; white-space: nowrap; color: inherit; }
.tcg-meta { flex: none; font: 400 var(--ws-fs-12) var(--ws-font-mono); color: var(--ws-muted); }
.tcg-spacer { flex: 1; }
.tcg-dur { flex: none; font-size: var(--ws-fs-12); font-variant-numeric: tabular-nums; color: var(--ws-muted); }
.tcg-chev-spacer { flex: none; width: 14px; height: 14px; }
/* body: 2px 2px 14px 26px indent, 13px muted (reference .body) */
.tcg-body { padding: 2px 14px 14px 38px; font-size: var(--ws-fs-13); color: var(--ws-muted); }
/* Diff chips: monospace so the digits line up column-wise down a long group,
   and green/red carry the add/delete meaning the way a diff does. */
.tcg-diff { display: inline-flex; gap: 4px; font-family: var(--ws-font-mono, ui-monospace, monospace); font-size: 12px; font-variant-numeric: tabular-nums; }
.tcg-add { color: var(--ws-ok, #2ea043); }
.tcg-del { color: var(--ws-danger, #d1242f); }
</style>
