<script setup>
import { ref, computed, nextTick, watch, onMounted, onBeforeUnmount, useTemplateRef } from 'vue';
import WsIcon from '../ui/WsIcon.vue';
import ProgressBar from 'primevue/progressbar';
import { useChatStore } from '../stores/chat.js';
import { useSessionStore } from '../stores/session.js';
import ChatComposer from './ChatComposer.vue';
import QuestionCard from './QuestionCard.vue';
import { formatGeneratingLabel } from '../utils/tools.js';
import { parsePlaybookTag } from '../utils/playbookTags.js';
import ChatMessageRow from './ChatMessageRow.vue';

import UiSpinner from './UiSpinner.vue';

const playbookTagOf = parsePlaybookTag;

const emit = defineEmits(['zoom']);
const pendingComposer = useTemplateRef('pendingComposer');
function focusComposer() {
  const c = pendingComposer.value;
  if (c && c.focusComposer) c.focusComposer();
}
defineExpose({ focusComposer });

const chat = useChatStore();
const session = useSessionStore();
// Image lightbox: ChatMessageRow emits zoom(dataUrl); keep one teleport at
// the conversation level. Esc closes it — the document listener stays armed
// (no-op while closed) so no watch/cleanup juggling is needed.
const lightboxSrc = ref(null);
function onLightboxKeydown(e) {
  if (e.key === 'Escape' && lightboxSrc.value) lightboxSrc.value = null;
}
onMounted(() => document.addEventListener('keydown', onLightboxKeydown));
onBeforeUnmount(() => document.removeEventListener('keydown', onLightboxKeydown));

const scroller = useTemplateRef('scroller');

const displayRows = computed(() => {
  // Branch walk (B2C displayMessages): main thread + the selected edit's
  // fork; edit variants surface via the version arrows on their user row,
  // never as extra top-level messages.
  const rows = chat.displayMessages.map(m => {
    // Version display (B2C getCurrentMessageVersion): the original row's SLOT
    // renders the SELECTED version's content. Key stays the original id →
    // the row patches in place when the arrows swing (no remount flash).
    if (m.role === 'user') {
      const v = chat.currentVersion(m);
      if (v && v !== m) m = { ...v, displayOf: m.id };
    }
    return { kind: 'message', id: (m.displayOf || m.id), m };
  });
  if (chat.currentPlaceholder) {
    // The live row IS a message-shaped entry rendering the placeholder object.
    // Key = the placeholder's own id; finalize pushes the SAME object into
    // messages, so the key is unchanged and the single <ChatMessageRow>
    // element patches in place — no branch switch, no remount flash.
    rows.push({ kind: 'message', id: chat.currentPlaceholder.id, m: chat.currentPlaceholder });
  }
  return rows;
});

// auto-scroll: stick to bottom while content grows; release upward scroll (B2C behavior)
const stick = ref(true);
function onScroll() {
  const c = scroller.value;
  if (!c) return;
  const dist = c.scrollHeight - c.scrollTop - c.clientHeight;
  // stick RE-ENGINES only through user input (wheel/touch/keys below) or
  // the explicit FAB. A scroll EVENT cannot decide here: under a per-frame
  // pin the user's scroll-up is overwritten before its event fires, so an
  // event-driven gate either misses the release (pin wins the race) or
  // re-enables stick on the pin's own events.
  if (dist <= 30 && userScrolledUp.value) stick.value = true;   // user scrolled back down
  if (dist <= 30 && !userScrolledUp.value && !chat.isStreaming) stick.value = true;
  // Older-history preload: approaching the top pages in ancestors before the
  // browser hits the boundary (800px cushion = faster than scroll-jump).
  if (c.scrollTop < 800) preloadOlder();
}
// ── user-intent detection (input events, immune to programmatic scrolls) ──
// The per-frame pin assigns scrollTop every frame; a wheel tick upward MUST
// release the pin instantly or the view yanks back (worse than any hop).
// wheel/touchmove/keydown are the ground truth — the pin cannot synthesize
// them. userScrolledUp tracks "away from bottom" until the user is at the
// bottom again (wheel down / touch / Home/End keys).
const userScrolledUp = ref(false);
function onUserIntent(e) {
  const c = scroller.value;
  if (!c) return;
  const up = e.type === 'wheel' ? e.deltaY < 0
    : e.type === 'touchmove' ? undefined   // direction unknown; only release when moving up — handled by delta sampling below
    : ['ArrowUp', 'PageUp', 'Home'].includes(e.key);
  if (up) {
    userScrolledUp.value = true;
    stick.value = false;
  } else if (e.type === 'wheel' && e.deltaY > 0 || e.type === 'keydown' && ['ArrowDown', 'PageDown', 'End'].includes(e.key)) {
    // scrolling down: re-arm stick when reaching the bottom (onScroll decides)
    const dist = c.scrollHeight - c.scrollTop - c.clientHeight;
    if (dist <= 30) { userScrolledUp.value = false; stick.value = true; }
  } else if (e.type === 'touchmove') {
    // touch: compare against the touchstart position (recorded in onTouchStart).
    // scrollTop DECREASES when the finger drags toward older content — that
    // is the release gesture. The old `scrollTop > touchStartTop + 4` branch
    // fired when scrolling TOWARD the bottom (drag up), which is a no-op
    // release, and left the true gesture unhandled: the per-frame pin
    // overwrote the up-scroll every frame → yank-back to the live row.
    if (touchStartTop != null && c.scrollTop < touchStartTop - 4) { userScrolledUp.value = true; stick.value = false; }
    else if (touchStartTop != null && c.scrollTop > touchStartTop + 4) {
      // dragged toward the bottom: re-arm when reaching it (onScroll decides,
      // same contract as wheel-down).
      const dist = c.scrollHeight - c.scrollTop - c.clientHeight;
      if (dist <= 30) { userScrolledUp.value = false; stick.value = true; }
    }
  }
}
let touchStartTop = null;
function onTouchStart() {
  const c = scroller.value;
  touchStartTop = c ? c.scrollTop : null;
}
function scrollToBottom() {
  const c = scroller.value;
  if (!c || !stick.value) return;
  c.scrollTop = c.scrollHeight;
  // B2C-alike: the pin only runs when the user is already at the bottom
  // (stick gate is bottom-relative now); token growth extends downward, so
  // the view stays anchored instead of the pre-fix tug-of-war mid-scroll.
}
// Manual jump (FAB): force the pin back on — the next scroll event keeps it
// consistent — then scroll immediately, bypassing the stick gate.
function jumpToBottom() {
  userScrolledUp.value = false;
  stick.value = true;
  const c = scroller.value;
  if (c) c.scrollTop = c.scrollHeight;
}

// ── Live activity dock (visible ONLY when streaming + scrolled away) ──
// The user's complaint: mid-run, scrolling up loses ALL visibility into what
// the agent is doing (reasoning, tool calls, message content live at the
// bottom). The dock is the answer: the current status + progress summary
// float above the composer; one click jumps to the live row.
const liveStatus = computed(() => {
  const p = chat.currentPlaceholder;
  if (!chat.isStreaming || !p) return null;
  if (p.isStalled) return 'Still working — model is taking a moment...';
  if (p.isRetrying) return `Retrying${p.retryInfo ? ` (${p.retryInfo.attempt}/${p.retryInfo.maxAttempts})` : ''}...`;
  if (p.generatingTool) {
    const label = formatGeneratingLabel(p.generatingTool).replace(/\.\.\.$/, '');
    return `${label}${p.generatingFileName ? ` — ${p.generatingFileName.split('/').pop()}` : ''}...`;
  }
  if (p.awaitingNextTurn) return 'Thinking about results...';
  const exec = (p.tools || []).filter(t => t.status === 'executing').length;
  const done = (p.tools || []).filter(t => t.status === 'completed').length;
  if (exec) return `Running ${exec} action${exec > 1 ? 's' : ''}...`;
  if (done) return `${done} action${done > 1 ? 's' : ''} completed — next step...`;
  if (chat.streamContent?.length) return 'Writing response...';
  if (chat.streamReasoning?.length) return 'Thinking...';
  return 'Working...';
});
const showLiveLine = computed(() => liveStatus.value !== null);

// Older-page preload with scroll-position preservation: prepending shifts
// content down by the page height, so after DOM paint we compensate by
// advancing scrollTop by the delta (classic endless-scroll adjustment) —
// the reading position stays visually anchored.
let preloading = false;
async function preloadOlder() {
  if (preloading || !chat.hasMoreAtStart) return;
  preloading = true;
  const c = scroller.value;
  const prevHeight = c ? c.scrollHeight : 0;
  await chat.loadOlder();
  await nextTick();
  if (c) c.scrollTop += (c.scrollHeight - prevHeight);
  preloading = false;
}
// ── ONE scroll pump ──
// Replaces the previous TWO uncoordinated machines: a hand-built rAF loop
// with a Symbol-token starvation fallback (its own comments recorded a
// shipped stale-token bug), and loadPin — a second setTimeout(…,16) pump
// for history loads plus a 20-iteration settle loop. Both wrote scrollTop
// every 16ms and could run concurrently (switch to a chat that immediately
// streams → loadingHistory AND isStreaming overlap).
//
// The unified pump: a single 16ms interval that runs while
// `isStreaming || loadingHistory || settleFrames > 0`. Timer mode is
// uniform — no tokens, no starvation detector, no rafDead; rAF's only real
// advantage here was frame alignment, and the cost of a misaligned pin on
// a scroll container is nothing. `stick` gates the write: when the user
// has scrolled away, the loop idles without touching the DOM.
// The settle window (deferred Shiki/KaTeX hydration after history load)
// survives: loadingHistory's false edge arms settleFrames.
let pumpTimer = null;
let settleFrames = 0;
function pumpTick() {
  const c = scroller.value;
  if (!c) return;
  if (stick.value) c.scrollTop = c.scrollHeight - c.clientHeight;
  if (settleFrames > 0) { settleFrames--; syncPump(); }
}
function pumpNeeded() {
  return (chat.isStreaming || chat.loadingHistory || settleFrames > 0);
}
function syncPump() {
  const need = pumpNeeded();
  if (need && pumpTimer == null) pumpTimer = setInterval(pumpTick, 16);
  else if (!need && pumpTimer != null) { clearInterval(pumpTimer); pumpTimer = null; }
}
watch(() => [chat.isStreaming, chat.loadingHistory], syncPump, { immediate: true });
watch(() => chat.loadingHistory, (loading, wasLoading) => {
  // Deferred renderers hydrate AFTER the loading flag clears and still
  // expand content — keep pinning ~20 frames (≈320ms) past the edge.
  if (wasLoading && !loading) { settleFrames = 20; syncPump(); }
});
onBeforeUnmount(() => { if (pumpTimer != null) clearInterval(pumpTimer); });
watch(() => chat.chatId, () => {
  // Chat switch: the view force-scrolls to the bottom (the pump), but
  // stick still described the PREVIOUS chat — a run starting in the new
  // chat didn't pin and the FAB showed while already at the bottom.
  stick.value = true;
});
// Discrete structure changes (finalized rows, tool cards, page loads) snap.
watch(() => chat.messages.length, () => nextTick(scrollToBottom));
// Sending or steering is explicit intent to see the new turn, even after
// reading older messages. Re-arm as the supplied user row is appended.
watch(() => chat.messages.length, (now, before) => {
  if (now > before && chat.messages[now - 1]?.role === 'user') {
    userScrolledUp.value = false;
    stick.value = true;
  }
});
onMounted(() => nextTick(scrollToBottom));
</script>

<template>
  <div class="relative flex-1 flex flex-col min-h-0 overflow-hidden">
    <!-- RESTORED: hairline indeterminate bar on chat-switch. Absolutely
         positioned overlay — zero layout shift, unlike the in-flow variant. -->
    <div v-if="chat.loadingHistory" class="chat-load-wrap" aria-hidden="true">
      <ProgressBar mode="indeterminate" :show-value="false" class="chat-load-bar" pt:bar:class="chat-load-bar-fill" />
    </div>

    <!-- Messages scroller (B2C exact: max-w-2xl centered ribbon, py-6).
         Relative wrapper is the positioning frame for the jump-to-latest FAB;
         the scroller stays a plain overflow box (an abs-positioned child of
         the scroll container itself would scroll away with the content). -->
    <div class="relative flex-1 min-h-0">
      <div ref="scroller" class="absolute inset-0 overflow-y-auto" @scroll.passive="onScroll" @wheel.passive="onUserIntent" @touchstart.passive="onTouchStart" @touchmove.passive="onUserIntent" @keydown="onUserIntent">
        <div class="max-w-2xl mx-auto py-6 px-4 conversation-rows">
          <template v-for="row in displayRows" :key="row.id">
            <ChatMessageRow :msg="row.m" :live-streaming="chat.isStreaming" @zoom="lightboxSrc = $event" />
          </template>
        </div>
      </div>
            <!-- Jump-to-latest FAB: bare arrow while NOT streaming; while the agent
           runs and the user has scrolled away, the LIVE ACTIVITY DOCK replaces
           it — current status + progress + jump-to-live in one affordance. -->
      <button v-show="!stick" type="button"
              class="absolute bottom-4 right-4 w-9 h-9 rounded-full bg-white border border-gray-200 shadow-md text-gray-600 hover:text-gray-900 hover:bg-gray-50 flex items-center justify-center transition-colors press-dip focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#715cf7]"
              aria-label="Jump to latest" @click="jumpToBottom">
        <WsIcon name="chevron-up" :size="14" />
      </button>
    </div>

    <!-- Proxy-tool question cards (B2C parity): docked above composer so the
         model's pending question is the next thing the user answers -->
    <div v-if="chat.pendingQuestionsForActive.length" class="flex-shrink-0 px-5 pb-2 max-w-2xl mx-auto w-full space-y-2">
      <QuestionCard v-for="entry in chat.pendingQuestionsForActive" :key="entry.requestId" :entry="entry" />
    </div>

    <!-- Queued follow-ups (typed while the agent streams): staged as
         pending USER bubbles — the same right-aligned gray-100 bubble
         language as sent messages, so the queue reads as "my next
         messages", not as chips bolted onto the composer. "Don't send"
         un-stages; the queue auto-drains FIFO when the run completes. -->
    <div v-if="chat.queuedMessages.length" class="flex-shrink-0 max-w-2xl mx-auto w-full px-4 pt-1 pb-1 flex flex-col items-end gap-1.5" aria-label="Queued messages">
      <TransitionGroup name="queued">
        <div v-for="q in chat.queuedMessages" :key="q.id"
             class="queued-item group relative max-w-[85%] flex flex-col items-end">
          <!-- Playbook directives queue as chips too (same grammar as sent rows). -->
          <div v-if="playbookTagOf(q.text)" class="playbook-chip press-dip opacity-70">
            <WsIcon name="list" class="pb-glyph" :size="14" />
            <div class="pb-body">
              <span class="pb-title">{{ playbookTagOf(q.text).kind === 'play' ? playbookTagOf(q.text).name : 'Save as playbook' }}</span>
              <span class="pb-meta">{{ playbookTagOf(q.text).kind === 'play' ? 'Queued — will run step by step' : 'Queued — your workflow will be saved for replay' }}</span>
            </div>
          </div>
          <div v-else class="user-bubble rounded-2xl rounded-tr-sm opacity-70">
            <p class="text-[15px] text-gray-700 whitespace-pre-wrap leading-relaxed">{{ q.text }}</p>
          </div>
          <button class="msg-action mt-1 flex items-center gap-1 text-[12px] text-gray-500 hover:text-red-500 transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#715cf7]"
                  :aria-label="'Remove queued message'" title="Remove from queue"
                  @click="chat.removeQueued(q.id)">
            <WsIcon name="times" :size="12" />
            <span>don't send</span>
          </button>
          <span class="sr-only">Queued — will send when the current reply finishes</span>
        </div>
      </TransitionGroup>
    </div>

    <!-- Composer: mockup .input-footer — hairline-topped band, centered -->
    <div class="flex-shrink-0 px-6 pt-3 pb-5 composer-safe border-t" style="border-color: var(--ws-hairline); background: var(--ws-surface)">
      <div class="max-w-2xl mx-auto">
        <ChatComposer ref="pendingComposer">
          <template #status>
            <!-- LIVE STATUS LINE: fused into the composer card via the named
                 slot — the agent's current action is always visible where the
                 user already is. Click = jump to the live row. -->
            <button v-if="showLiveLine" type="button" @click="jumpToBottom"
                    class="w-full flex items-center gap-2.5 px-4 pt-2.5 pb-1 text-left cursor-pointer bg-main-50/60 border-b border-gray-100 group/live"
                    aria-label="Jump to the agent's live activity">
              <span class="w-4 h-4 flex items-center justify-center flex-shrink-0" aria-hidden="true">
                <UiSpinner :size="12" />
              </span>
              <span class="text-[12px] text-gray-600 truncate flex-1">{{ liveStatus }}</span>
              <span class="text-[12px] text-main-600 opacity-0 group-hover/live:opacity-100 transition-opacity flex-shrink-0">view live</span>
            </button>
          </template>
        </ChatComposer>
      </div>
      <p class="text-center text-[12px] text-gray-500 mt-1.5">AI can make mistakes. Verify important information.</p>
    </div>

    <!-- Singleton image lightbox (rows emit 'zoom') -->
    <teleport to="body">
      <Transition name="lightbox">
        <div v-if="lightboxSrc" role="dialog" aria-label="Image preview"
             class="fixed inset-0 z-[9999] bg-black/80 flex items-center justify-center cursor-zoom-out p-8" @click="lightboxSrc = null">
          <img :src="lightboxSrc" class="max-w-full max-h-full rounded-lg shadow-2xl" alt="preview" />
        </div>
      </Transition>
    </teleport>
  </div>
</template>

<style>
  /* Rows are direct children, so turn boundaries and answer interiors can
     have distinct rhythm instead of one ineffective wrapper-level gap. */
  .conversation-rows > .msg-row + .msg-row { margin-top: .75rem; }
  .conversation-rows > .row-user + .msg-row { margin-top: 2rem; }
  .conversation-rows > .row-user + .row-assistant { margin-top: .875rem; }
  .conversation-rows > .row-assistant + .row-assistant { margin-top: .5rem; }
  .conversation-rows > .row-assistant + .row-user { margin-top: 1.75rem; }

  /* RESTORED chat-switch loading bar: hairline overlay at the column top.
     Absolute → no layout shift; purple fill via token. */
  .chat-load-wrap { position: absolute; top: 0; left: 0; right: 0; z-index: 20; pointer-events: none; }
  .chat-load-bar { height: 2px; border: 0; background: transparent; overflow: hidden; }
  .chat-load-bar-fill, .chat-load-bar .p-progressbar-value { background: var(--p-primary-color, #715cf7); }


  /* Image lightbox: fade + gentle zoom (native Vue Transition) */
  .lightbox-enter-active, .lightbox-leave-active { transition: opacity .18s ease; }
  .lightbox-enter-active img, .lightbox-leave-active img { transition: transform .18s cubic-bezier(0.25, 0.8, 0.25, 1); }
  .lightbox-enter-from, .lightbox-leave-to { opacity: 0; }
  .lightbox-enter-from img { transform: scale(.96); }
  .lightbox-leave-to img { transform: scale(.98); }
  @media (prefers-reduced-motion: reduce) { .lightbox-enter-active, .lightbox-leave-active { transition: none; } }

  /* Queued follow-up bubbles: rise-in on stage, fade on un-stage — the
     same timing family as the lightbox/message transitions. */
  .queued-enter-active, .queued-leave-active { transition: opacity .18s ease, transform .18s ease; }
  .queued-enter-from { opacity: 0; transform: translateY(4px); }
  .queued-leave-to { opacity: 0; transform: scale(.97); }
  @media (prefers-reduced-motion: reduce) { .queued-enter-active, .queued-leave-active { transition: none; } }
</style>
