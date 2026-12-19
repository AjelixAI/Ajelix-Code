<!--
  MessageRow — the row dispatcher (replaces components/ChatMessageRow.vue;
  component name kept as 'ChatMessageRow' so tests and the conversation's
  by-path import keep working via the 3-line shim).

  Single root: branch content lives INSIDE the keyed row div. Multi-root
  fragment components inside keyed v-for loops shift dynamic-child
  positions when v-if/v-else branches flip, which mispatches the block
  tree (the remount-at-finalize bug class).

  Splits: UserRow (bubble/playbook/edit/versions), AssistantRow (thinking/
  tools/prose/images/actions), each self-contained. Shared parsing:
  contentText (live → chat.streamContent), displayText (<source> stripped).
  Public contract preserved: props {msg, liveStreaming}, emit zoom.
-->
<script setup>
import { computed } from 'vue';
import { useChatStore } from '../stores/chat.js';
import AssistantRow from './AssistantRow.vue';
import ProseBody from './ProseBody.vue';
import UserRow from './UserRow.vue';
import { WsIcon } from '../ui/index.js';

defineOptions({ name: 'ChatMessageRow' });

const props = defineProps({
  msg: { type: Object, required: true },
  // Primitive, store-derived streaming flag — passed by the conversation so
  // the child effect re-runs on the finalize transition even though the msg
  // object identity does not change.
  liveStreaming: { type: Boolean, default: false },
});
const emit = defineEmits(['zoom']);
const chat = useChatStore();

const isUser = computed(() => props.msg.role === 'user');
// A turn the SYSTEM started (a background job finished and woke the chat).
// It carries a user-role message so the model sees a normal turn, but nothing
// here was typed by the user, so it must not render as their bubble.
const isNotice = computed(() => isUser.value && props.msg.name === 'JobNotice');
// Live row = the store's placeholder (identity compare keeps history rows out).
const streaming = computed(() => props.liveStreaming && chat.currentPlaceholder === props.msg);

// Live buffers read from the store (reactive) — painted at FULL arrival
// speed. Smoothness comes from frame-aligned coalescing in ProseBody (one
// markdown render per animation frame, always the latest text), not from a
// typewriter backlog: pacing the text would trade lag for calm, and the
// user explicitly wants zero-latency + zero dropped frames. An unset prop
// read broke reactivity once — the placeholder object renders from these
// directly.
const contentText = computed(() => {
  if (streaming.value) return chat.streamContent;
  const c = props.msg.content;
  if (typeof c === 'string') return c;
  return (c || []).filter(p => p?.type === 'text').map(p => p.text).join('\n');
});

const CHECKPOINT_LABELS = {
  SESSION_INTENT: 'Session intent',
  CURRENT_STATE: 'Current state',
  FILES_MODIFIED: 'Files modified',
  FILES_EXAMINED: 'Files examined',
  KEY_DECISIONS: 'Key decisions',
  PENDING_TASKS: 'Pending tasks',
  ERRORS_RESOLVED: 'Errors resolved',
  TECHNICAL_DETAILS: 'Technical details',
  ARCHIVED_OBSERVATIONS: 'Archived observations',
};

const formattedCheckpoint = computed(() => {
  if (!props.msg.isCheckpoint) return '';
  return contentText.value
    .replace(/^\s*\[CONVERSATION SUMMARY\]\s*/i, '')
    .replace(/^===([A-Z0-9_]+)===\s*$/gm, (_, key) => {
      const label = CHECKPOINT_LABELS[key] || key.replace(/_/g, ' ').toLowerCase().replace(/^\w/, c => c.toUpperCase());
      return `\n#### ${label}\n`;
    })
    .trim();
});
</script>

<template>
  <div class="msg-row" :class="[isNotice ? 'row-notice' : isUser ? 'row-user' : 'row-assistant', { 'row-live': streaming }]">
    <div v-if="isNotice" class="notice-row" role="note">
      <span class="notice-dot" aria-hidden="true"></span>
      <span class="notice-text">{{ contentText }}</span>
    </div>
    <UserRow v-else-if="isUser" :msg="msg" :streaming="streaming" :content-text="contentText" @zoom="emit('zoom', $event)" />
    <!-- A compaction checkpoint is a marker in the timeline, not a reply.
         Rendering it through AssistantRow presented tool-call chrome and the
         archive index as if the model had written them. -->
    <div v-else-if="msg.isCheckpoint" class="checkpoint-row" role="note">
      <details class="checkpoint">
        <summary class="checkpoint-toggle">
          <span class="checkpoint-rule" aria-hidden="true"></span>
          <span class="checkpoint-pill">
            <WsIcon name="history" :size="12" />
            <span>Context compacted</span>
            <WsIcon name="chevron-down" :size="12" class="checkpoint-chev" />
          </span>
          <span class="checkpoint-rule" aria-hidden="true"></span>
        </summary>
        <div class="checkpoint-body">
          <ProseBody :markdown="formattedCheckpoint" :live="false" />
        </div>
      </details>
    </div>
    <AssistantRow v-else :msg="msg" :streaming="streaming" :content-text="contentText" @zoom="emit('zoom', $event)" />
  </div>
</template>

<style scoped>
.msg-row { display: flex; width: 100%; animation: rowIn var(--ws-dur-base) var(--ws-ease-out); }
/* Native off-screen layout/paint skipping for finalized history rows: WebView2
   skips layout, style recalc, and paint for rows outside the viewport while
   remembering each row's measured height via contain-intrinsic-size: auto. */
.msg-row:not(.row-live) {
  content-visibility: auto;
  contain: layout style paint;
  contain-intrinsic-size: auto 240px;
}
.row-user { justify-content: flex-end; }
@keyframes rowIn {
  from { opacity: 0; transform: translateY(3px); }
  to { opacity: 1; transform: translateY(0); }
}
@media (prefers-reduced-motion: reduce) { .msg-row { animation: none; } }
.checkpoint-row {
  width: 100%; padding: 8px 14px; margin: 6px 0;
}
.checkpoint { width: 100%; }
.checkpoint-toggle {
  list-style: none; cursor: pointer; user-select: none;
  display: flex; align-items: center; gap: 10px;
}
.checkpoint-toggle::-webkit-details-marker { display: none; }
.checkpoint-rule { flex: 1; height: 1px; background: var(--ws-border); }
.checkpoint-pill {
  display: inline-flex; align-items: center; gap: 6px;
  padding: 3px 10px; border-radius: 999px;
  border: 1px solid var(--ws-border);
  background: var(--ws-surface-1, var(--ws-surface));
  color: var(--ws-muted); font-size: var(--ws-fs-12); font-weight: 500;
  transition: color var(--ws-dur-fast) ease, border-color var(--ws-dur-fast) ease;
}
.checkpoint-toggle:hover .checkpoint-pill { color: var(--ws-ink); background: var(--ws-surface-50); }
.checkpoint-chev { transition: transform var(--ws-dur-fast) ease; }
.checkpoint[open] .checkpoint-chev { transform: rotate(180deg); }
.checkpoint-body {
  margin-top: 10px; padding: 12px 14px;
  border-radius: var(--ws-radius-lg, 10px);
  border: 1px solid var(--ws-border);
  background: var(--ws-surface-1, var(--ws-surface));
  max-height: 360px; overflow-y: auto;
  font-size: var(--ws-fs-12); color: var(--ws-muted);
}
</style>

<!-- UNSCOPED: the delegation-target chip styles. FilePill/ArtifactChip (via
     smConfig, untouched) render .file-pill-inline / .artifact-chip INSIDE
     generated markdown markup — scoped selectors can't reach library-owned
     vnodes, and the old ChatMessageRow was the only stylesheet for these
     classes (verified: no *.css rule defines them). Ported tokenized; the
     test hooks (.file-pill-inline[data-file-path], .artifact-chip[data-lc])
     are the classes themselves. -->
<style>
.prose .file-pill-inline {
  display: inline-flex; align-items: center; gap: .4rem;
  margin: 0 .08em; padding: .1rem .55rem .1rem .3rem;
  vertical-align: baseline;
  background: var(--ws-surface);
  border: 1px solid var(--ws-border); border-radius: 6px;
  font-size: .92em; color: var(--ws-muted); cursor: pointer;
  transition: border-color var(--ws-dur-fast) ease, box-shadow var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.prose .file-pill-inline::before {
  content: '';
  width: 16px; height: 16px; flex-shrink: 0;
  background-color: var(--pill-accent, var(--ws-primary));
  /* tile = filled page + fold punch (mask keeps only page shape) */
  -webkit-mask: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'%3E%3Cpath fill='black' d='M14.5 2H6.5a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2V7.9z'/%3E%3C/svg%3E") center/14px no-repeat;
  mask: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'%3E%3Cpath fill='black' d='M14.5 2H6.5a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2V7.9z'/%3E%3C/svg%3E") center/14px no-repeat;
}
/* fold notch punched IN accent color (reads as material fold) */
.prose .file-pill-inline::after {
  content: '';
  width: 7px; height: 7px; flex-shrink: 0;
  background-color: var(--pill-accent, var(--ws-primary));
  opacity: .8;
  -webkit-mask: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'%3E%3Cpath fill='black' d='M14.5 2v3.9a2 2 0 0 0 2 2H19.5z'/%3E%3C/svg%3E") center/contain no-repeat;
  mask: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'%3E%3Cpath fill='black' d='M14.5 2v3.9a2 2 0 0 0 2 2H19.5z'/%3E%3C/svg%3E") center/contain no-repeat;
  position: absolute;
  margin-left: -7.5px;
  margin-top: 0.5px;
  transform: translateY(-4.5px);
}
/* per-kind white art inside the badge (selected by data-kind) */
.prose .file-pill-inline[data-kind] .kind-art {
  width: 14px; height: 14px; flex-shrink: 0;
  margin-left: -15.5px;
  position: relative; z-index: 1;
  pointer-events: none;
}
.prose .file-pill-inline:hover {
  border-color: color-mix(in srgb, var(--pill-accent, var(--ws-primary)) 45%, transparent);
  box-shadow: 0 2px 10px color-mix(in srgb, var(--pill-accent, var(--ws-primary)) 18%, transparent);
  background: color-mix(in srgb, var(--pill-accent, var(--ws-primary)) 6%, var(--ws-surface));
}
.prose .file-pill-inline:hover::after { opacity: 1; }
.prose .file-pill-inline:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 1px; }

/* ── Artifact chips (hoisted code blocks ≥5 lines → code-chip parity) ── */
.artifact-chip {
  display: inline-flex; align-items: center; gap: .65rem;
  width: 100%;  /* full prose-column width (the 30rem cap stranded the
                   chip mid-column with dead space beside it) */
  margin: .45rem 0; padding: .55rem .7rem;
  background: var(--ws-surface); border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
  box-shadow: var(--ws-shadow-1);
  cursor: pointer; user-select: none;
  transition: border-color var(--ws-dur-fast) ease, box-shadow var(--ws-dur-fast) ease, transform var(--ws-dur-fast) ease;
  /* stable 2-line body reserve: title row + meta row never collapse */
  --chip-lines: 2;
}
.artifact-chip:hover { border-color: color-mix(in srgb, var(--ws-primary) 40%, transparent); box-shadow: 0 3px 12px color-mix(in srgb, var(--ws-primary) 12%, transparent); }
.artifact-chip .art-glyph {
  width: 2.25rem; height: 2.25rem; flex-shrink: 0;
  padding: .45rem; background: var(--ws-primary-light); color: var(--ws-primary); border-radius: var(--ws-radius-md);
  box-sizing: border-box; display: block; align-self: center;
}
.artifact-chip .art-body { display: flex; flex-direction: column; gap: .1rem; min-width: 0; flex: 1; }
.artifact-chip .art-title { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; line-height: 1.3; min-height: 1.06em; }
.artifact-chip .art-meta { font-size: var(--ws-fs-11); color: var(--ws-muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; line-height: 1.3; min-height: 1.06em; }
.artifact-chip .art-snippet {
  font-family: var(--ws-font-mono);
  font-size: var(--ws-fs-11); color: var(--ws-muted);
  white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 18rem;
}
.artifact-chip .art-preview {
  display: inline-flex; align-items: center; gap: .25rem; flex-shrink: 0;
  padding: .25rem .6rem; border-radius: var(--ws-radius-md);
  border: 1px solid var(--ws-border); background: var(--ws-surface);
  font-size: var(--ws-fs-11); font-weight: 500; color: var(--ws-muted);
  transition: border-color var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.artifact-chip:hover .art-preview { border-color: var(--ws-border); color: var(--ws-ink); }
.prose .artifact-chip { display: inline-flex; }

.notice-row {
  display: flex;
  align-items: baseline;
  gap: 8px;
  margin: 6px 0;
  padding-left: 2px;
  font-size: 12px;
  color: var(--text-3, #8a8f98);
}
.notice-dot {
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: currentColor;
  flex: none;
  opacity: 0.7;
}
.notice-text { white-space: pre-wrap; }
</style>