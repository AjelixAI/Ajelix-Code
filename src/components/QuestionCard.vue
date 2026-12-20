<script setup>
import { computed, useId, ref, watch, nextTick, onMounted, onBeforeUnmount } from 'vue';
import { useChatStore } from '../stores/chat.js';
import UiSpinner from './UiSpinner.vue';
import { WsIcon, WsButton, WsIconButton } from '../ui';

// Question-tool card:
// clarifying questions: ONE question per card, options + free text, Skip/Answer.
// One active entry per proxy tool request; the store owns submission.

const props = defineProps({
  entry: { type: Object, required: true },
});

const chat = useChatStore();

// a11y: stable id per card — the question text labels the option group (qid below).
// ── Answering window (timeout fix, item #8) ──
// The server owns a 5-minute budget (QuestionTool.Timeout); the client used
// to be blind — expiry surfaced only as a sendError. One ticking countdown
// makes the budget visible; under a minute the card tints amber. The window
// start is stamped ONCE when the entry is created (tool_request arrival or
// rehydrate, see stream.js / useQuestions.js) — never here — so a late
// render undercounts nothing and a rehydrated card inherits the remaining
// budget the server kept ticking. On expiry the card marks itself dead and
// disables input (submission would just 4xx/410 server-side — the run
// already moved on).
const ANSWER_WINDOW_MS = 5 * 60 * 1000;
const EXPIRE_SOON_MS = 60 * 1000;
const windowStart = props.entry.windowStart || Date.now();
const nowTick = ref(Date.now());
let tickTimer = null;
onMounted(() => {
  // The countdown exists only while the answer window is live — after expiry
  // the label freezes at 0s and nothing re-renders, so keeping the 1s
  // interval ticking would churn forever (long chats accumulate dead cards).
  tickTimer = setInterval(() => {
    nowTick.value = Date.now();
    if (windowStart + ANSWER_WINDOW_MS - nowTick.value <= 0) { clearInterval(tickTimer); tickTimer = null; }
  }, 1000);
});
onBeforeUnmount(() => { if (tickTimer) { clearInterval(tickTimer); tickTimer = null; } });
const msLeft = computed(() => windowStart + ANSWER_WINDOW_MS - nowTick.value);
const expired = computed(() => msLeft.value <= 0);
const expiringSoon = computed(() => !expired.value && msLeft.value <= EXPIRE_SOON_MS);
const timeLeftLabel = computed(() => {
  const s = Math.max(0, Math.ceil(msLeft.value / 1000));
  return s >= 60 ? `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}` : `${s}s`;
});
const qid = useId();

const qIdx = computed(() => props.entry.currentIdx || 0);
const currentQuestion = computed(() => props.entry.questions[qIdx.value] || null);
const options = computed(() => {
  const q = currentQuestion.value;
  const list = q?.options || q?.Options || [];
  return Array.isArray(list) ? list : [];
});
const multiple = computed(() => !!(currentQuestion.value?.multiple ?? currentQuestion.value?.Multiple));
const allowCustom = computed(() => {
  const v = currentQuestion.value?.custom ?? currentQuestion.value?.Custom;
  return v === undefined ? true : !!v;
});
const selections = computed(() => props.entry.selections[qIdx.value] || []);
const customText = computed(() => props.entry.customText[qIdx.value] || '');

// "Type your own" is a CHOICE with an on-demand editor, not an additional
// always-visible field. Opening it selects the custom answer immediately;
// picking another option closes and clears it in single-select mode.
const customOpen = ref(false);
watch(qIdx, () => { customOpen.value = false; });

function pick(label) {
  chat.toggleQuestionOption(props.entry, qIdx.value, label);
  if (!multiple.value) {
    // eslint-disable-next-line vue/no-mutating-props -- store-owned entry, designed contract
    props.entry.customText[qIdx.value] = '';
    customOpen.value = false;
  }
}

function openCustom() {
  customOpen.value = true;
  if (!multiple.value) {
    // Selecting the custom choice supersedes the normal option immediately.
    // eslint-disable-next-line vue/no-mutating-props -- store-owned entry, designed contract
    props.entry.selections[qIdx.value] = [];
  }
  nextTick(() => {
    document.getElementById(`qc-${props.entry.requestId}-${qIdx.value}`)?.focus();
  });
}

function onCustomInput(e) {
  // eslint-disable-next-line vue/no-mutating-props -- web parity: entry is a STORE-owned object (pendingQuestions) passed by reference; mutating it en route is the designed contract.
  props.entry.customText[qIdx.value] = e.target.value;
  if (!multiple.value && e.target.value.trim()) {
    // A typed answer supersedes any ticked option in single-select.
    // eslint-disable-next-line vue/no-mutating-props -- store-owned entry, designed contract
    props.entry.selections[qIdx.value] = [];
  }
}

// ── Navigation: Skip or Answer, nothing else ──────────────────────────────
// The card renders ONE question at a time. The old footer also offered arrow
// buttons that did the same thing as the primary button, plus a live
// "Submit answer" on every step — a 4-question card had three ways to move and
// no clear finish line. Two actions per step now:
//
//   Skip   → record this question as unanswered, advance (submits on the last)
//   Answer → advance carrying the answer; on the LAST question it submits all
//
// Back stays available after moving forward (to correct an earlier answer).
const isLast = computed(() => qIdx.value >= props.entry.questions.length - 1);
const canAnswer = (idx) => {
  const picks = props.entry.selections[idx] || [];
  return picks.length > 0 || (props.entry.customText[idx] || '').trim().length > 0;
};
const answeredHere = computed(() => canAnswer(qIdx.value));

function back() {
  // eslint-disable-next-line vue/no-mutating-props -- web parity: entry is a STORE-owned object (pendingQuestions) passed by reference; mutating it en route is the designed contract.
  if (props.entry.currentIdx > 0) props.entry.currentIdx--;
}

/** Answer the current question and move on (submits on the last one). */
function answer() {
  if (!answeredHere.value) return;
  if (isLast.value) { chat.answerQuestion(props.entry); return; }
  // eslint-disable-next-line vue/no-mutating-props -- store-owned entry, designed contract
  props.entry.currentIdx++;
}

/** Skip the current question and move on (submits on the last one). */
function skipThis() {
  // Clear partial input so the formatter stamps "Unanswered" instead of sending
  // a half-typed answer the user meant to abandon.
  // eslint-disable-next-line vue/no-mutating-props -- store-owned entry, designed contract
  props.entry.selections[qIdx.value] = [];
  // eslint-disable-next-line vue/no-mutating-props -- store-owned entry, designed contract
  props.entry.customText[qIdx.value] = '';
  if (isLast.value) { chat.answerQuestion(props.entry); return; }
  // eslint-disable-next-line vue/no-mutating-props -- store-owned entry, designed contract
  props.entry.currentIdx++;
}
</script>

<template>
  <div class="question-card"
       :class="expired ? 'question-card--expired' : (expiringSoon ? 'question-card--soon' : '')">
    <!-- header: q1/3 + countdown + question text -->
    <div class="qc-head">
      <div class="qc-topline">
        <span class="qc-kicker">
          {{ props.entry.questions.length > 1 ? `Question ${qIdx + 1} of ${props.entry.questions.length}` : 'Question' }}
        </span>
        <div class="qc-topline-right">
          <span v-if="!expired" class="qc-countdown" :class="expiringSoon ? 'qc-countdown--soon' : ''" role="timer">
            <WsIcon name="clock" :size="12" aria-hidden="true" />
            {{ timeLeftLabel }} to answer
          </span>
          <span v-if="multiple && !expired" class="qc-hint">pick any</span>
          <WsIconButton
            icon="times"
            :size="12"
            small
            :label="expired ? 'Dismiss expired question' : 'Dismiss question'"
            class="qc-dismiss"
            @click="expired ? chat.dismissQuestion(props.entry) : chat.skipQuestion(props.entry)"
          />
        </div>
      </div>
      <div v-if="expired" class="qc-expired-row">
        <p class="qc-expired-note">This question expired — the agent moved on. Dismiss this card and answer in the chat if it's still relevant.</p>
        <WsButton variant="secondary" size="sm" class="qc-dismiss-btn" @click="chat.dismissQuestion(props.entry)">Dismiss</WsButton>
      </div>
      <template v-else>
      <p v-if="currentQuestion?.header || currentQuestion?.Header" class="qc-header">{{ currentQuestion.header || currentQuestion.Header }}</p>
      <p :id="qid" class="qc-question">{{ currentQuestion?.question || currentQuestion?.Question }}</p>
      </template>
    </div>

    <!-- option chips (label + description); question text labels the group.
         Reference .opt rows: border r6, hover-50, data-on → primary border
         + tinted bg + filled dot. -->
    <div v-if="!expired" role="group" :aria-labelledby="qid" class="qc-opts">
      <button v-for="opt in options" :key="opt.label || opt.Label" type="button"
              class="q-opt"
              :data-on="selections.includes(opt.label || opt.Label) ? 'true' : 'false'"
              :aria-pressed="selections.includes(opt.label || opt.Label) ? 'true' : 'false'"
              @click="pick(opt.label || opt.Label)">
        <span class="q-opt-radio" aria-hidden="true"></span>
        <span class="q-opt-body">
          <span class="q-opt-label">{{ opt.label || opt.Label }}</span>
          <span v-if="opt.description || opt.Description" class="q-opt-desc">{{ opt.description || opt.Description }}</span>
        </span>
      </button>
    </div>

    <!-- Own answer = an OPTION ROW. The editor is hidden until this choice is
         selected, then opens inside the same row and receives focus. -->
    <div v-if="allowCustom && !expired" class="qc-custom q-opt"
         :data-on="customOpen || customText.trim() ? 'true' : 'false'">
      <button type="button" class="qc-custom-choice"
              :aria-expanded="customOpen ? 'true' : 'false'"
              @click="openCustom">
        <span class="q-opt-radio" aria-hidden="true"></span>
        <span class="q-opt-label">{{ multiple ? 'Or add your own answer' : 'Or write your own answer' }}</span>
      </button>
      <textarea v-if="customOpen"
                :id="'qc-' + props.entry.requestId + '-' + qIdx"
                rows="2"
                :value="customText"
                :placeholder="multiple ? 'Adds to the options you picked…' : 'Your answer — replaces any option you picked'"
                aria-label="Your own answer"
                class="qc-custom-input"
                @input="onCustomInput"></textarea>
    </div>

    <!-- Footer: exactly two actions per step.
         Skip records the question as unanswered and advances; Answer advances
         carrying the answer. On the LAST question both finish the card, and the
         primary button says so ("Submit answers") so the finish line is
         explicit. Back appears only once the user has moved forward. -->
    <div v-if="!expired" class="qc-footer">
      <div class="qc-pager">
        <WsIconButton v-if="qIdx > 0" icon="chevron-left" label="Previous question" @click="back" />
        <span v-if="props.entry.questions.length > 1" class="qc-pager-count">
          {{ qIdx + 1 }} / {{ props.entry.questions.length }}
        </span>
      </div>
      <div class="qc-footer-spacer"></div>

      <div class="qc-footer-actions">
        <WsButton variant="secondary" size="sm"
                  :disabled="props.entry.submitting" @click="skipThis">
          {{ isLast ? 'Skip & finish' : 'Skip' }}
        </WsButton>
        <WsButton variant="primary" size="sm"
                  :disabled="props.entry.submitting || !answeredHere"
                  @click="answer">
          <UiSpinner v-if="props.entry.submitting" :size="12" inverse />
          <template v-if="props.entry.submitting">Sending…</template>
          <template v-else-if="isLast">
            {{ props.entry.questions.length > 1 ? 'Submit answers' : 'Submit answer' }}
          </template>
          <template v-else>Answer</template>
        </WsButton>
      </div>
    </div>
    <!-- sendError (store flags it when both /tool-result POSTs fail): quiet
         one-liner under the actions. v-show, not v-if — keyed row must not
         re-render branches when the flag flips. -->
    <p v-show="props.entry.sendError" class="qc-send-error">Couldn't reach the server — check your connection and submit again.</p>
  </div>
</template>

<style scoped>
/* Surface card: r10, hairline, whisper shadow (the tool-group card family).
   Answering-window states ride the border only — never a tint flood. */
.question-card {
  background: var(--ws-surface);
  border: 1px solid var(--ws-primary);
  border-radius: var(--ws-radius-lg);
  box-shadow: var(--ws-shadow);
  overflow: hidden;
}
.question-card--soon { border-color: var(--ws-error); }
.question-card--expired { border-color: var(--ws-border); }
.qc-expired-row { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
.qc-dismiss-btn { flex: none; }

.qc-head { padding: 12px 16px 8px; border-bottom: 1px solid var(--ws-border); }
.qc-topline { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin-bottom: 4px; }
.qc-topline-right { display: inline-flex; align-items: center; gap: 8px; margin-left: auto; }
.qc-kicker {
  font-size: var(--ws-fs-11); font-weight: 500;
  text-transform: uppercase; letter-spacing: .05em;
  color: var(--ws-primary);
}
.qc-countdown {
  display: inline-flex; align-items: center; gap: 4px;
  font-family: var(--ws-font-mono);
  font-size: var(--ws-fs-12);
  color: var(--ws-muted);
  font-variant-numeric: tabular-nums;
  flex: none;
}
.qc-countdown--soon { color: var(--ws-error); }
.qc-hint { font-size: var(--ws-fs-11); color: var(--ws-muted); flex: none; }
.qc-expired-note { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-muted); }
.qc-dismiss { margin-left: auto; }
.qc-header { margin: 0 0 2px; font-size: var(--ws-fs-11); color: var(--ws-muted); }
.qc-question { margin: 0; font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); line-height: 1.4; }

/* Option rows — the reference .opt pattern: hairline r6, hover wash-50,
   data-on → primary border + tinted bg + filled radio dot. */
.qc-opts { display: flex; flex-direction: column; gap: 6px; padding: 12px 16px; }
.q-opt {
  display: flex; gap: 10px; align-items: flex-start;
  width: 100%; text-align: left;
  padding: 8px 10px;
  background: none; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  cursor: pointer;
  font-family: inherit;
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.q-opt:hover { background: var(--ws-surface-50); }
.q-opt[data-on="true"] { border-color: var(--ws-primary); background: var(--ws-surface-50); }
/* radio: 14px ring; the selected dot is a 6px primary fill */
.q-opt-radio {
  flex: none; width: 14px; height: 14px; margin-top: 2px;
  border: 1.5px solid var(--ws-muted); border-radius: 50%;
  display: grid; place-items: center;
  background: var(--ws-surface);
  transition: border-color var(--ws-dur-fast) ease;
}
.q-opt[data-on="true"] .q-opt-radio { border-color: var(--ws-primary); }
.q-opt[data-on="true"] .q-opt-radio::after {
  content: ""; width: 6px; height: 6px; border-radius: 50%; background: var(--ws-primary);
}
.q-opt-body { min-width: 0; }
.q-opt-label { display: block; font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); }
.q-opt-desc { display: block; font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 1.4; }
/* touch: rows keep a ≥44px target */
@media (hover: none) {
  .q-opt { padding: 11px 10px; }
}

/* Own answer — the SAME option row, with the editor nested only when open. */
.qc-custom { display: block; margin: 0 16px 12px; }
.qc-custom-choice {
  display: flex; align-items: center; gap: 8px; width: 100%;
  padding: 0; border: 0; background: none; text-align: left;
  cursor: pointer; font-family: inherit; font-size: var(--ws-fs-13); color: var(--ws-ink);
}
/* Same filled-dot treatment as .q-opt[data-on], so "own answer" reads as one of
   the choices rather than a separate input. */
.qc-custom[data-on='true'] .q-opt-radio { border-color: var(--ws-primary); }
.qc-custom[data-on='true'] .q-opt-radio::after {
  content: ""; width: 6px; height: 6px; border-radius: 50%; background: var(--ws-primary);
}
.qc-custom-input {
  display: block; width: 100%; margin-top: 8px; box-sizing: border-box;
  background: var(--ws-surface);
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  padding: 7px 10px;
  font: inherit; font-size: var(--ws-fs-13); color: var(--ws-ink);
  resize: vertical; min-height: 56px;
}
.qc-custom-input::placeholder { color: var(--ws-muted); }
.qc-custom-input:focus { outline: none; border-color: var(--ws-primary); }

/* footer: pagination left, Skip/Submit right — reference band grammar */
.qc-footer { display: flex; align-items: center; gap: 8px; padding: 4px 16px 12px; }
.qc-pager { display: flex; align-items: center; gap: 6px; }
.qc-pager-count { font-size: var(--ws-fs-11); color: var(--ws-muted); font-variant-numeric: tabular-nums; }
.qc-footer-spacer { flex: 1; }
.qc-footer-actions { display: flex; align-items: center; gap: 8px; }
.qc-next { width: 28px; padding: 0; }
.qc-send-error {
  margin: 0; padding: 0 16px 10px;
  font-size: var(--ws-fs-11); color: var(--ws-error);
}
</style>
