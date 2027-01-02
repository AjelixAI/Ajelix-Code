<script setup>
import { ref, computed, nextTick, watch, onMounted, onBeforeUnmount, useTemplateRef } from 'vue';
import WsIcon from '../ui/WsIcon.vue';
import ProgressBar from '../ui/WsProgressBar.vue';
import { useChatStore } from '../stores/chat.js';
import ChatComposer from './ChatComposer.vue';
import ShellApprovalCard from './ShellApprovalCard.vue';
import QuestionCard from './QuestionCard.vue';
import { formatGeneratingLabel } from '../utils/tools.js';
import { parsePlaybookTag } from '../utils/playbookTags.js';
import ChatMessageRow from './ChatMessageRow.vue';

import UiSpinner from './UiSpinner.vue';

const playbookTagOf = parsePlaybookTag;

defineEmits(['zoom']);
const pendingComposer = useTemplateRef('pendingComposer');
function focusComposer() {
  const c = pendingComposer.value;
  if (c && c.focusComposer) c.focusComposer();
}
defineExpose({ focusComposer });

const chat = useChatStore();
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
  // Branch walk: main thread + the selected edit's
  // fork; edit variants surface via the version arrows on their user row,
  // never as extra top-level messages.
  const rows = chat.displayMessages.map(m => {
    // Version display: the original row's SLOT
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

// ── Live DOM sliding window ──
// Keeps at most `windowSize` (default 20) most-recent turns mounted in the DOM
// even during multi-day continuous sessions. Scrolling near the top expands the
// window smoothly (+12 rows at a time, preserving scroll position) before paging
// older server history.
const INITIAL_WINDOW = 20;
const WINDOW_STEP = 12;
const windowSize = ref(INITIAL_WINDOW);
const hiddenRowCount = computed(() => Math.max(0, displayRows.value.length - windowSize.value));
const visibleRows = computed(() => {
  const all = displayRows.value;
  if (all.length <= windowSize.value) return all;
  return all.slice(all.length - windowSize.value);
});
async function revealEarlierRows() {
  if (hiddenRowCount.value <= 0) return false;
  const c = scroller.value;
  const prevHeight = c ? c.scrollHeight : 0;
  if (c) c.style.overflowAnchor = 'none';
  windowSize.value += WINDOW_STEP;
  await nextTick();
  if (c) {
    c.scrollTop += (c.scrollHeight - prevHeight);
    lastScrollTop = c.scrollTop;
    c.style.overflowAnchor = '';
  }
  return true;
}

// ── Follow the bottom, in one rule ──
//
// `stick` = "the user wants to be at the bottom". Two things set it:
//   • the direction they scrolled (up releases, back-to-bottom re-arms)
//   • an explicit send, which is a request to see the new turn
// Content growth then pins to the bottom while it holds. There is no timer:
// ResizeObserver reports growth as an event, which is what a timer was
// approximating by polling.
const stick = ref(true);
const AT_BOTTOM_PX = 30;
let lastScrollTop = 0;
let userReleasedAt = 0;
let programmaticScrollUntil = 0;
function markUserReleased() {
  stick.value = false;
  userReleasedAt = performance.now();
}
function pinScrollTopToBottom(c) {
  programmaticScrollUntil = performance.now() + 120;
  c.scrollTop = c.scrollHeight - c.clientHeight;
  lastScrollTop = c.scrollTop;
}
function onScroll() {
  const c = scroller.value;
  if (!c) return;
  const now = performance.now();
  const dist = c.scrollHeight - c.scrollTop - c.clientHeight;
  const movedUp = c.scrollTop < lastScrollTop - 1;
  const movedDown = c.scrollTop > lastScrollTop + 1;
  lastScrollTop = c.scrollTop;
  // Direction, not distance, is intent: any upward nudge releases immediately,
  // and programmatic pin scroll events or post-release inertia must NEVER
  // silently re-arm `stick` and yank the user back to the bottom.
  if (movedUp) {
    markUserReleased();
  } else if (
    movedDown &&
    dist <= AT_BOTTOM_PX &&
    now > programmaticScrollUntil &&
    now - userReleasedAt > 300
  ) {
    stick.value = true;
    // Reclaim expanded older rows once the user returns to the bottom so DOM
    // stays bounded even after scrolling far up into multi-day history.
    if (windowSize.value > INITIAL_WINDOW) {
      windowSize.value = INITIAL_WINDOW;
      nextTick(() => {
        if (stick.value && scroller.value) {
          pinScrollTopToBottom(scroller.value);
        }
      });
    }
  }
  // Older-history preload: only when the user actually scrolled up near the top.
  if (!stick.value && c.scrollTop < 400) preloadOlder();
}
function onScrollerPointerDown(e) {
  const c = scroller.value;
  if (!c) return;
  // Clicking/dragging the native scrollbar track or thumb on the right edge
  // immediately disengages auto-pin so it never fights the user mid-stream.
  const rect = c.getBoundingClientRect();
  if (e.clientX >= rect.right - 20) {
    markUserReleased();
  }
}
// ── user-intent detection (input events, immune to programmatic scrolls) ──
// A wheel/key tick is acted on IMMEDIATELY rather than waiting for the scroll
// event it will produce: releasing before the pin can react is what keeps an
// upward gesture from being yanked back.
function onUserIntent(e) {
  const c = scroller.value;
  if (!c) return;
  const up = e.type === 'wheel' ? e.deltaY < 0
    : e.type === 'touchmove' ? undefined   // direction unknown; only release when moving up — handled by delta sampling below
    : ['ArrowUp', 'PageUp', 'Home'].includes(e.key);
  if (up) {
    markUserReleased();
  } else if (e.type === 'wheel' && e.deltaY > 0 || e.type === 'keydown' && ['ArrowDown', 'PageDown', 'End'].includes(e.key)) {
    // scrolling down: re-arm only once actually at the bottom
    if (c.scrollHeight - c.scrollTop - c.clientHeight <= AT_BOTTOM_PX) stick.value = true;
  } else if (e.type === 'touchmove') {
    // touch: compare against the touchstart position (recorded in onTouchStart).
    // scrollTop DECREASES when the finger drags toward older content — that
    // is the release gesture. The old `scrollTop > touchStartTop + 4` branch
    // fired when scrolling TOWARD the bottom (drag up), which is a no-op
    // release, and left the true gesture unhandled: the per-frame pin
    // overwrote the up-scroll every frame → yank-back to the live row.
    if (touchStartTop != null && c.scrollTop < touchStartTop - 4) markUserReleased();
    else if (touchStartTop != null && c.scrollTop > touchStartTop + 4) {
      // dragged toward the bottom: re-arm once actually there
      if (c.scrollHeight - c.scrollTop - c.clientHeight <= AT_BOTTOM_PX) stick.value = true;
    }
  }
}
let touchStartTop = null;
let touchStartY = null;
let touchStartX = null;
function onTouchStart(e) {
  const c = scroller.value;
  touchStartTop = c ? c.scrollTop : null;
  touchStartY = e.touches?.[0]?.clientY ?? null;
  touchStartX = e.touches?.[0]?.clientX ?? null;
}

// stream-markdown's table wrapper stops wheel/touch propagation, so the
// conversation never receives the gesture. Capture it HERE, before the library,
// and scroll the conversation directly for VERTICAL intent. Horizontal intent
// stays with the table (wide tables still pan horizontally).
function scrollByUserDelta(delta) {
  const c = scroller.value;
  if (!c || !delta) return;
  if (delta < 0) stick.value = false;
  const next = c.scrollTop + delta;
  if (delta > 0 && c.scrollHeight - next - c.clientHeight <= AT_BOTTOM_PX) stick.value = true;
  c.scrollTop = next;
}
function onTableWheel(e) {
  if (!e.target.closest?.('[data-stream-markdown="table-inner-wrapper"]')) return;
  if (Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return;
  e.preventDefault();
  scrollByUserDelta(e.deltaY);
}
function onTableTouchMove(e) {
  if (!e.target.closest?.('[data-stream-markdown="table-inner-wrapper"]')) return;
  const touch = e.touches?.[0];
  if (!touch || touchStartY == null || touchStartX == null) return;
  const dy = touchStartY - touch.clientY;
  const dx = touchStartX - touch.clientX;
  touchStartY = touch.clientY;
  touchStartX = touch.clientX;
  if (Math.abs(dx) > Math.abs(dy)) return;
  e.preventDefault();
  scrollByUserDelta(dy);
}
function scrollToBottom() {
  const c = scroller.value;
  if (!c || !stick.value) return;
  pinScrollTopToBottom(c);
}
// Manual jump (FAB): force the pin back on — the next scroll event keeps it
// consistent — then scroll immediately, bypassing the stick gate.
function jumpToBottom() {
  stick.value = true;
  if (windowSize.value > INITIAL_WINDOW) {
    windowSize.value = INITIAL_WINDOW;
    nextTick(() => {
      if (scroller.value) pinScrollTopToBottom(scroller.value);
    });
    return;
  }
  const c = scroller.value;
  if (c) pinScrollTopToBottom(c);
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
  // A tool that is waiting on background work says so, instead of the generic
  // "Running 1 action" that gives no hint why nothing is moving.
  if ((p.tools || []).some(t => t.status === 'executing' && (t.name === 'wait_for_jobs' || t.name === 'job'))) {
    return 'Waiting for background jobs...';
  }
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

// ── Fixed-height status bar + calm 2.5s thought summary + floating panel ──
// Layout stability invariant: the composer's top status bar NEVER changes height
// during a run. When actively thinking, a clean markdown-stripped 1-line summary
// crossfades gently at most once every 2.5s; clicking "Thinking" opens a floating
// overlay docked above the composer with zero layout shift.
const hasStreamReasoning = computed(() =>
  chat.isStreaming && (chat.streamReasoning || '').trim().length >= 16
);
const isActivelyThinking = computed(() => {
  const p = chat.currentPlaceholder;
  if (!hasStreamReasoning.value || !p) return false;
  const hasRunningTool = (p.tools || []).some(t => t.status === 'executing' || t.status === 'pending');
  if (hasRunningTool || p.generatingTool) return false;
  if ((chat.streamContent || '').length > 0 && !p.awaitingNextTurn) return false;
  return true;
});

function extractCleanThought(raw) {
  const cleaned = String(raw || '')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/[*_~]+/g, '')
    .replace(/\s+/g, ' ')
    .trim();
  if (cleaned.length < 18) return '';
  const tail = cleaned.length > 260 ? cleaned.slice(-260) : cleaned;
  // Prefer the latest complete sentence so the summary reads cleanly.
  const sentences = tail.split(/(?<=[.!?])\s+/)
    .map(s => s.replace(/^[-#*\d.)\s]+/, '').trim())
    .filter(s => s.length >= 18);
  let pick = '';
  if (sentences.length >= 2) {
    const last = sentences[sentences.length - 1];
    pick = /[.!?]$/.test(last) ? last : sentences[sentences.length - 2];
  } else if (sentences.length === 1) {
    pick = sentences[0];
  } else {
    pick = tail.replace(/^[-#*\d.)\s]+/, '').trim();
  }
  if (pick.length > 92) pick = pick.slice(0, 91).replace(/\s+\S*$/, '') + '…';
  return pick;
}

const thoughtSummary = ref('');
const thoughtFading = ref(false);
let lastThoughtAt = 0;
let thoughtTimer = null;
let thoughtFadeTimer = null;

function commitThoughtSummary() {
  thoughtTimer = null;
  lastThoughtAt = Date.now();
  const next = extractCleanThought(chat.streamReasoning);
  if (!next || next === thoughtSummary.value) return;
  if (!thoughtSummary.value) {
    thoughtSummary.value = next;
    return;
  }
  thoughtFading.value = true;
  if (thoughtFadeTimer) clearTimeout(thoughtFadeTimer);
  thoughtFadeTimer = setTimeout(() => {
    thoughtSummary.value = next;
    thoughtFading.value = false;
    thoughtFadeTimer = null;
  }, 150);
}

watch(() => chat.streamReasoning, (val) => {
  if (!val) {
    thoughtSummary.value = '';
    thoughtFading.value = false;
    if (thoughtTimer) { clearTimeout(thoughtTimer); thoughtTimer = null; }
    if (thoughtFadeTimer) { clearTimeout(thoughtFadeTimer); thoughtFadeTimer = null; }
    return;
  }
  if (!thoughtSummary.value) {
    commitThoughtSummary();
    return;
  }
  const elapsed = Date.now() - lastThoughtAt;
  if (elapsed >= 2500) {
    commitThoughtSummary();
  } else if (!thoughtTimer) {
    thoughtTimer = setTimeout(commitThoughtSummary, 2500 - elapsed);
  }
});

// Floating overlay panel for full live reasoning (position: absolute above composer).
const floatingThoughtOpen = ref(false);
const floatingThoughtEl = ref(null);
let floatingThoughtStick = true;
function onFloatingThoughtScroll(e) {
  const el = e.target;
  const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
  if (dist > 36) floatingThoughtStick = false;
  if (dist <= 24) floatingThoughtStick = true;
}
function pinFloatingThought() {
  const el = floatingThoughtEl.value;
  if (!el || !floatingThoughtStick) return;
  el.scrollTop = el.scrollHeight;
}
function toggleFloatingThought() {
  floatingThoughtOpen.value = !floatingThoughtOpen.value;
  if (floatingThoughtOpen.value) {
    floatingThoughtStick = true;
    nextTick(pinFloatingThought);
  }
}
watch(() => chat.isStreaming, (live) => {
  if (!live) floatingThoughtOpen.value = false;
});
watch(() => chat.streamReasoning, () => {
  if (floatingThoughtOpen.value) nextTick(pinFloatingThought);
});
function onFloatingEsc(e) {
  if (e.key === 'Escape' && floatingThoughtOpen.value) floatingThoughtOpen.value = false;
}
onMounted(() => window.addEventListener('keydown', onFloatingEsc));
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onFloatingEsc);
  if (thoughtTimer) clearTimeout(thoughtTimer);
  if (thoughtFadeTimer) clearTimeout(thoughtFadeTimer);
});

// Older-page preload with scroll-position preservation: prepending shifts
// content down by the page height, so after DOM paint we compensate by
// advancing scrollTop by the delta (classic endless-scroll adjustment) —
// the reading position stays visually anchored.
let preloading = false;
async function preloadOlder() {
  if (preloading) return;
  if (hiddenRowCount.value > 0) {
    preloading = true;
    await revealEarlierRows();
    preloading = false;
    return;
  }
  if (!chat.hasMoreAtStart) return;
  preloading = true;
  const c = scroller.value;
  const prevHeight = c ? c.scrollHeight : 0;
  if (c) c.style.overflowAnchor = 'none';
  await chat.loadOlder();
  windowSize.value += WINDOW_STEP;
  await nextTick();
  if (c) {
    c.scrollTop += (c.scrollHeight - prevHeight);
    lastScrollTop = c.scrollTop;
    c.style.overflowAnchor = '';
  }
  preloading = false;
}
// ── Follow content growth ──
//
// One mechanism, no timing: a ResizeObserver on the rows container fires
// whenever the document grows — streamed tokens, a finalized row, a page of
// older history, Shiki highlighting a block, KaTeX typesetting, an image
// decoding. If the user wants the bottom (stick), we go to the bottom.
//
// This replaced a 16ms interval that polled for the same signal, plus a
// settle window that guessed how long deferred renderers would keep expanding
// the document. The guess was the bug: on a long chat hydration outlived the
// window, the pin expired mid-document, and opening the chat stranded the
// viewport on an old turn (2026-11-09). An event cannot outlive its guess.
let contentObserver = null;
const contentEl = ref(null);
let resizeRaf = 0;
function onContentResize() {
  if (!stick.value) return;
  if (typeof requestAnimationFrame === 'undefined') {
    const c = scroller.value;
    if (c) pinScrollTopToBottom(c);
    return;
  }
  if (resizeRaf) return;
  resizeRaf = requestAnimationFrame(() => {
    resizeRaf = 0;
    if (!stick.value) return;
    const c = scroller.value;
    if (c) pinScrollTopToBottom(c);
  });
}
onMounted(() => {
  if (typeof ResizeObserver === 'undefined') return;   // happy-dom / older engines
  contentObserver = new ResizeObserver(onContentResize);
  if (contentEl.value) contentObserver.observe(contentEl.value);
});
onBeforeUnmount(() => {
  if (resizeRaf && typeof cancelAnimationFrame !== 'undefined') cancelAnimationFrame(resizeRaf);
  resizeRaf = 0;
  contentObserver?.disconnect();
  contentObserver = null;
});
// Chat switch: stick described the PREVIOUS chat, so a run starting in the new
// one did not pin and the FAB showed while already at the bottom.
const dismissedInterruptedKey = ref(null);
watch(() => chat.chatId, () => { stick.value = true; lastScrollTop = 0; windowSize.value = INITIAL_WINDOW; dismissedInterruptedKey.value = null; });
const interruptedKey = computed(() => {
  const last = displayRows.value[displayRows.value.length - 1]?.m;
  if (!last) return null;
  return `${chat.chatId || ''}:${last.id || ''}:${chat.activeRunState || ''}`;
});
const showInterruptedBanner = computed(() => {
  if (chat.isStreaming || chat.loadingHistory) return false;
  if (!displayRows.value.length) return false;
  if (dismissedInterruptedKey.value === interruptedKey.value) return false;
  // Only show when a run unexpectedly failed (e.g. crash/network error), never when
  // the user manually clicked Stop (activeRunState === 'Cancelled').
  if (chat.activeRunState === 'Cancelled') return false;
  return chat.activeRunState === 'Failed';
});
function continueInterruptedRun() {
  dismissedInterruptedKey.value = interruptedKey.value;
  chat.sendMessage('Continue where you left off. Check the current workspace state and finish the remaining work.');
}
function dismissInterruptedBanner() {
  dismissedInterruptedKey.value = interruptedKey.value;
}
// A SEND is explicit intent to see the new turn: re-arm before the row lands,
// or a user reading older turns never sees their own message or the reply.
watch(() => chat.messages.length, (now, before) => {
  if (now > before && chat.messages[now - 1]?.role === 'user') stick.value = true;
});

onMounted(() => nextTick(scrollToBottom));
</script>

<template>
  <div class="relative flex-1 flex flex-col min-h-0 overflow-hidden">
    <!-- RESTORED: hairline indeterminate bar on chat-switch. Absolutely
         positioned overlay — zero layout shift, unlike the in-flow variant. -->
    <div v-if="chat.loadingHistory" class="chat-load-wrap" aria-hidden="true">
      <ProgressBar mode="indeterminate" :show-value="false" class="chat-load-bar" />
    </div>

    <!-- Messages scroller.
         Relative wrapper is the positioning frame for the jump-to-latest FAB;
         the scroller stays a plain overflow box (an abs-positioned child of
         the scroll container itself would scroll away with the content). -->
    <div class="relative flex-1 min-h-0">
      <div ref="scroller" class="chat-scroller absolute inset-0 overflow-y-auto" @pointerdown.passive="onScrollerPointerDown" @scroll.passive="onScroll" @wheel.passive="onUserIntent" @wheel.capture="onTableWheel" @touchstart.passive="onTouchStart" @touchmove.passive="onUserIntent" @touchmove.capture="onTableTouchMove" @keydown="onUserIntent">
        <div ref="contentEl" class="max-w-2xl mx-auto py-6 px-4 conversation-rows">
          <div v-if="hiddenRowCount > 0" class="flex justify-center pb-3">
            <button type="button" class="earlier-pill" @click="revealEarlierRows">
              Show earlier messages ({{ hiddenRowCount }} hidden)
            </button>
          </div>
          <template v-for="row in visibleRows" :key="row.id">
            <ChatMessageRow
              v-memo="[row.m, chat.isStreaming && chat.currentPlaceholder === row.m]"
              :msg="row.m"
              :live-streaming="chat.isStreaming && chat.currentPlaceholder === row.m"
              @zoom="lightboxSrc = $event" />
          </template>
        </div>
      </div>
            <!-- Jump-to-latest FAB: bare arrow while NOT streaming; while the agent
           runs and the user has scrolled away, the LIVE ACTIVITY DOCK replaces
           it — current status + progress + jump-to-live in one affordance. -->
      <button v-show="!stick" type="button"
              class="absolute bottom-4 right-4 w-9 h-9 rounded-full bg-white dark:bg-[#1f2024] border border-gray-200 dark:border-[#2e2f36] shadow-md text-gray-600 dark:text-gray-200 hover:text-gray-900 dark:hover:text-white hover:bg-gray-50 dark:hover:bg-[#2a2b32] flex items-center justify-center transition-colors press-dip focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#715cf7]"
              aria-label="Jump to latest" @click="jumpToBottom">
        <WsIcon name="chevron-down" :size="14" />
      </button>
    </div>

    <!-- Proxy-tool approval / question card: show ONE active card at a time
         (with a "1 of N" badge when parallel commands queue up) inside a
         height-bounded container so the transcript and composer never break. -->
    <div v-if="chat.pendingQuestionsForActive.length"
         class="flex-shrink-0 px-5 pb-2 max-w-2xl mx-auto w-full max-h-[45vh] overflow-y-auto">
      <ShellApprovalCard
        v-if="chat.pendingQuestionsForActive[0].kind === 'shell_approval'"
        :key="chat.pendingQuestionsForActive[0].requestId"
        :entry="chat.pendingQuestionsForActive[0]"
        :queue-count="chat.pendingQuestionsForActive.length"
      />
      <QuestionCard
        v-else
        :key="chat.pendingQuestionsForActive[0].requestId"
        :entry="chat.pendingQuestionsForActive[0]"
      />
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
            <p class="text-[15px] text-gray-700 dark:text-gray-200 whitespace-pre-wrap leading-relaxed">{{ q.text }}</p>
          </div>
          <button class="msg-action mt-1 flex items-center gap-1 text-[12px] text-gray-500 dark:text-gray-400 hover:text-red-500 transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#715cf7]"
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
    <div class="flex-shrink-0 px-6 pt-3 pb-4 composer-safe border-t" style="border-color: var(--ws-hairline); background: var(--ws-surface)">
      <div class="max-w-2xl mx-auto relative">
        <!-- FLOATING THINKING OVERLAY: docked directly above the composer via
             position:absolute so opening/closing it NEVER shifts the composer
             or chat scroll by even 1px. -->
        <Transition name="thought-popover">
          <div v-if="floatingThoughtOpen && hasStreamReasoning"
               class="composer-thought-pop" role="region" aria-label="Live thinking process">
            <div class="composer-thought-pop-head">
              <span class="composer-thought-pop-label">Thinking</span>
              <button type="button" class="composer-thought-pop-close"
                      aria-label="Close thinking panel" @click="floatingThoughtOpen = false">
                <WsIcon name="times" :size="12" />
              </button>
            </div>
            <div ref="floatingThoughtEl"
                 class="composer-thought-pop-body ws-scroll-thin"
                 @scroll.passive="onFloatingThoughtScroll">{{ chat.streamReasoning }}</div>
          </div>
        </Transition>

        <ChatComposer ref="pendingComposer" :disabled="chat.compacting">
          <template #status>
            <!-- FIXED-HEIGHT LIVE STATUS BAR (34px): never resizes during a run.
                 Shows crisp state + calm 2.5s crossfaded 1-line thought summary
                 when thinking + button to open the floating thinking panel. -->
            <div v-if="chat.compacting"
                 class="w-full h-[34px] flex items-center gap-2 px-4 bg-main-50/60 dark:bg-[#1f2024] border-b border-gray-100 dark:border-[#27282d]"
                 role="status">
              <UiSpinner :size="12" class="text-main-500 flex-shrink-0" />
              <span class="text-[12px] font-medium text-gray-600 dark:text-gray-300 truncate">Compacting conversation context…</span>
            </div>
            <div v-else-if="showLiveLine"
                 class="w-full h-[34px] flex items-center gap-2 px-4 bg-main-50/60 dark:bg-[#1f2024] border-b border-gray-100 dark:border-[#27282d]">
              <button type="button" @click="jumpToBottom"
                      class="flex items-center gap-2 flex-1 min-w-0 text-left cursor-pointer group/live"
                      aria-label="Jump to the agent's live activity">
                <span class="w-4 h-4 flex items-center justify-center flex-shrink-0" aria-hidden="true">
                  <UiSpinner :size="12" />
                </span>
                <span class="text-[12px] font-medium text-gray-700 dark:text-gray-200 flex-shrink-0">
                  {{ isActivelyThinking && thoughtSummary ? 'Thinking' : liveStatus }}
                </span>
                <span v-if="isActivelyThinking && thoughtSummary"
                      class="composer-thought-summary text-[12px] truncate flex-1 min-w-0"
                      :class="{ 'is-fading': thoughtFading }">
                  · {{ thoughtSummary }}
                </span>
              </button>
              <button v-if="hasStreamReasoning" type="button"
                      @click.stop="toggleFloatingThought"
                      class="composer-think-pill flex items-center gap-1 text-[11px] font-medium flex-shrink-0 cursor-pointer"
                      :class="{ 'is-open': floatingThoughtOpen }"
                      :aria-expanded="String(floatingThoughtOpen)"
                      title="Inspect full live thinking">
                <span>{{ floatingThoughtOpen ? 'Hide' : (isActivelyThinking ? 'Details' : 'Thinking') }}</span>
                <WsIcon name="chevron-right" :size="10" class="composer-think-chev" :data-open="String(floatingThoughtOpen)" />
              </button>
            </div>
            <div v-else-if="showInterruptedBanner"
                 class="w-full flex items-center gap-2.5 px-4 py-2 bg-amber-50/70 dark:bg-amber-950/30 border-b border-amber-200/60 dark:border-amber-500/20"
                 role="status">
              <span class="text-[12px] text-amber-800 dark:text-amber-200 truncate flex-1">
                Previous run stopped before finishing.
              </span>
              <button type="button"
                      class="px-2.5 py-1 rounded-md text-[12px] font-medium bg-[#715cf7] text-white hover:bg-[#5e48e8] transition-colors cursor-pointer flex-shrink-0"
                      @click="continueInterruptedRun">
                Continue
              </button>
              <button type="button"
                      class="p-1 text-amber-700/70 dark:text-amber-300/70 hover:text-amber-900 dark:hover:text-amber-100 transition-colors cursor-pointer flex-shrink-0"
                      aria-label="Dismiss interrupted notice"
                      @click="dismissInterruptedBanner">
                <WsIcon name="times" :size="12" />
              </button>
            </div>
          </template>
        </ChatComposer>
      </div>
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
  /* Keep native Chromium/WebView2 scroll-anchoring enabled so scrolling up past
     `content-visibility: auto` history rows stays visually anchored when unmeasured
     turns expand from their intrinsic estimate to their real height. Explicit
     prepend operations temporarily suppress overflow-anchor while compensating
     scrollTop manually. */
  .chat-scroller {
    overflow-anchor: auto;
  }

  /* ── Row rhythm ────────────────────────────────────────────────────────────
     Rows are siblings inside `.conversation-rows`. Spacing is a function of
     what the row IS, not one flat value, because two different relationships
     live in this list:

       turn boundary  (… → user)  the loudest break: a new request begins
       within a turn  (user → assistant → tool → assistant)
                                  one continuous answer; tight, so it reads as
                                  a single unit rather than a list of items

     A uniform gap made every row look equally unrelated — a tool row sat as
     far from its own assistant prose as from the next question. These rules
     replace a `space-y-6` that never applied: it sat on the column, whose only
     direct child is the wrapper, so it matched nothing and every row rendered
     flush against the next. */
  .conversation-rows > .msg-row + .msg-row { margin-top: .75rem; }

  /* A user message opens a turn: clear air above it. */
  .conversation-rows > .row-user + .msg-row { margin-top: 2rem; }

  /* The reply that answers a user message belongs to it: close. */
  .conversation-rows > .row-user + .row-assistant { margin-top: .875rem; }

  /* Consecutive assistant/tool rows are one answer's interior. */
  .conversation-rows > .row-assistant + .row-assistant { margin-top: .5rem; }

  /* Separated, but tighter than a full turn break when a tool row precedes
     the next question. */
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

  /* Sliding-window "Show earlier messages" pill */
  .earlier-pill {
    padding: 4px 12px; border-radius: 999px;
    border: 1px solid var(--ws-border);
    background: var(--ws-surface);
    color: var(--ws-muted);
    font-size: var(--ws-fs-12, 12px); font-weight: 500;
    cursor: pointer;
    transition: color 140ms ease, background 140ms ease, border-color 140ms ease;
  }
  .earlier-pill:hover { color: var(--ws-ink); background: var(--ws-surface-100); }

  /* Fixed-height composer status bar + floating thinking overlay (zero layout shift). */
  .composer-thought-summary {
    color: var(--ws-muted);
    transition: opacity 150ms ease;
  }
  .composer-thought-summary.is-fading { opacity: .2; }
  .composer-think-pill {
    background: none; border: 1px solid transparent;
    padding: 2px 7px; border-radius: var(--ws-radius-md, 6px);
    color: var(--ws-muted);
    transition: color 140ms ease, background 140ms ease, border-color 140ms ease;
  }
  .composer-think-pill:hover, .composer-think-pill.is-open {
    color: var(--ws-ink);
    background: var(--ws-surface-100);
    border-color: var(--ws-border);
  }
  .composer-think-chev {
    transform: rotate(-90deg);
    transition: transform 160ms ease;
  }
  .composer-think-chev[data-open="true"] { transform: rotate(90deg); }

  .composer-thought-pop {
    position: absolute; left: 0; right: 0; bottom: calc(100% + 8px); z-index: 40;
    background: var(--ws-surface);
    border: 1px solid var(--ws-border);
    border-radius: var(--ws-radius-xl, 12px);
    box-shadow: var(--ws-shadow-menu);
    padding: 10px 14px 12px 14px;
  }
  .composer-thought-pop-head {
    display: flex; align-items: center; justify-content: space-between;
    margin-bottom: 8px;
  }
  .composer-thought-pop-label {
    font: 500 var(--ws-fs-12, 12px)/1 var(--ws-font-ui, inherit);
    letter-spacing: .08em; text-transform: uppercase;
    color: transparent;
    background: linear-gradient(90deg, var(--ws-faint) 0%, var(--ws-muted) 50%, var(--ws-faint) 100%);
    background-size: 200% 100%;
    -webkit-background-clip: text; background-clip: text;
    animation: composerThinkShimmer 1.6s linear infinite;
  }
  @keyframes composerThinkShimmer {
    from { background-position: 200% 0; }
    to { background-position: -200% 0; }
  }
  .composer-thought-pop-close {
    background: none; border: 0; padding: 3px; border-radius: var(--ws-radius-sm, 4px);
    color: var(--ws-muted); cursor: pointer; display: grid; place-items: center;
    transition: color 140ms ease, background 140ms ease;
  }
  .composer-thought-pop-close:hover { color: var(--ws-ink); background: var(--ws-surface-100); }
  .composer-thought-pop-body {
    border-left: 1.5px solid var(--ws-border);
    padding-left: 12px;
    font-size: var(--ws-fs-12, 12px);
    line-height: 1.6;
    color: var(--ws-muted);
    white-space: pre-wrap;
    word-break: break-word;
    max-height: 240px;
    overflow-y: auto;
  }
  .thought-popover-enter-active, .thought-popover-leave-active {
    transition: opacity 160ms ease, transform 160ms ease;
  }
  .thought-popover-enter-from, .thought-popover-leave-to {
    opacity: 0; transform: translateY(4px);
  }
  @media (prefers-reduced-motion: reduce) {
    .composer-thought-summary, .composer-thought-pop-label,
    .thought-popover-enter-active, .thought-popover-leave-active { animation: none; transition: none; }
  }
</style>
