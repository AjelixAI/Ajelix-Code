// useQuestions.js — the question-card subsystem (extracted from stores/chat.js).
// Owns: pending question cards, the sessionStorage sentinel that survives a
// reload mid-question, result submission (+ one retry), answer/skip/toggle
// behavior, and the chat-scoped rehydration on chat open.
import { ref } from 'vue';
import { sessionPersisted } from '../utils/persist.js';

export function useQuestions({ apiFetch }) {
  // The persistable id of a question's chat: stamped on the sentinel so a
  // question pending in chat A does NOT reappear when the user opens chat B.
  const pendingQuestionSentinel = sessionPersisted('aj.pendingQuestion', {});
  const pendingQuestions = ref([]);

  // NOTE — "was this question already answered?" is deliberately NOT tracked
  // here. It is derived from the STREAM (utils/stream.js keeps the set of
  // toolCallIds whose tool_complete has arrived), because the answer must be
  // identical on every device: a phone attaching mid-run, a second browser, or
  // a refresh. A per-tab ledger (sessionStorage) looked tempting but is wrong
  // — it is empty on mobile, so the card would come back there while staying
  // hidden on the desktop that answered it.

  // Fast-path handler: emits a synthetic 'tool_request'-shaped payload into
  // the SSE switch so resumed-card logic stays in one place.
  async function submitProxyToolResult(requestId, result, error) {
    const post = () => apiFetch('/api/agent/tool-result', {
      method: 'POST',
      body: { requestId, result, error },
    });
    try {
      await post();
      return true;
    } catch {
      // Resilience: one retry ~800ms later (a single blip should not cost the
      // agent its whole 5-min wait). If the retry also fails, flag sendError
      // on the matching card so the user can re-submit manually. Still
      // non-throwing — callers in stream.js are fire-and-forget.
      await new Promise(r => setTimeout(r, 800));
      try {
        await post();
        return true;
      } catch {
        const entry = pendingQuestions.value.find(p => p.requestId === requestId);
        if (entry) entry.sendError = true;
        return false;
      }
    }
  }

  // Accepting a question card: one model-readable line per question —
  // "question"="label[, label] / free text" (answer format, web
  // parity agent.js:5113). Submit POSTs the result; the SSE stream delivers
  // the agent's continuation. `sendUserMessage` is injected by the store
  // (resumed cards answer via a plain user message — SanitizeToolCallPairs
  // strips the orphaned pair server-side on the next round-trip).
  async function answerQuestion(entry, sendUserMessage) {
    if (!entry || entry.submitting) return;
    const lines = entry.questions.map((q, idx) => {
      const picks = entry.selections[idx] || [];
      const custom = (entry.customText[idx] || '').trim();
      const isMulti = !!(q.multiple ?? q.Multiple);

      // SINGLE-SELECT: an option and typed text are alternatives, never both.
      // The UI already makes them exclusive; this is the backstop, because the
      // old formatter joined them ("Option C / my own text") and the model had
      // no way to tell which the user actually meant. If both survive, typed
      // text wins — it is the more specific statement of intent.
      const answer = !isMulti && custom
        ? custom
        : [picks.join(', '), custom].filter(Boolean).join(' / ');

      return `"${q.question}"="${answer || 'Unanswered'}"`;
    });
    const formatted = lines.join('\n');
    entry.submitting = true;
    if (entry.resumed) {
      // A rehydrated card for a STILL-ACTIVE run (loadHistory marked the
      // chat isStreaming → reconnect-on-open attached SSE): the agent's
      // tool call is waiting server-side — submit through the tool-result
      // POST, NOT a new user message. sendUserMessage would be silently
      // dropped by the store's isStreaming guard (answer lost, card and
      // sentinel already deleted, agent waits out the timeout). On POST
      // failure fall back to the plain user-message path — the run may
      // have ended between reload and answer.
      entry.sendError = false;
      const okLive = await submitProxyToolResult(entry.requestId, formatted, null);
      if (okLive) {
        pendingQuestions.value = pendingQuestions.value.filter(p => p.requestId !== entry.requestId);
        delete pendingQuestionSentinel.value[entry.requestId];
        return;
      }
      pendingQuestions.value = pendingQuestions.value.filter(p => p.requestId !== entry.requestId);
      // Same teardown as the live path: without deleting the sentinel, a
      // reload within the answer window rehydrated the ALREADY-ANSWERED
      // card — answering it again sent a duplicate user message.
      delete pendingQuestionSentinel.value[entry.requestId];
      await sendUserMessage(formatted);
      return;
    }
    entry.sendError = false;   // re-submit attempt clears the stale hint
    const ok = await submitProxyToolResult(entry.requestId, formatted, null);
    if (!ok) {
      // Both POST attempts failed — keep the card visible with its hint and
      // release the submitting lock so the user can fire again.
      entry.submitting = false;
      return;
    }
    pendingQuestions.value = pendingQuestions.value.filter(p => p.requestId !== entry.requestId);
    delete pendingQuestionSentinel.value[entry.requestId];   // question resolved
  }

  // Skip/dismiss: report an ERROR so the tool throws and the model reads
  // "user declined to answer" rather than an empty answer.
  async function skipQuestion(entry) {
    if (!entry || entry.submitting) return;
    entry.submitting = true;
    if (!entry.resumed) await submitProxyToolResult(entry.requestId, null, 'User dismissed the question');
    pendingQuestions.value = pendingQuestions.value.filter(p => p.requestId !== entry.requestId);
    delete pendingQuestionSentinel.value[entry.requestId];   // question resolved
  }

  // Local-only dismiss for expired cards: the server already timed out and
  // moved on, so just drop the stale card + sentinel without a pointless POST.
  function dismissQuestion(entry) {
    if (!entry) return;
    pendingQuestions.value = pendingQuestions.value.filter(p => p.requestId !== entry.requestId);
    delete pendingQuestionSentinel.value[entry.requestId];
  }

  // Resolve a shell command approval card ('approve' | 'approve_always' | null)
  // and remove it from pendingQuestions immediately once delivered so answered
  // cards never linger as disabled zombies.
  async function resolveShellApproval(entry, answer) {
    if (!entry || entry.submitting) return false;
    entry.submitting = true;
    entry.sendError = false;
    const ok = await submitProxyToolResult(
      entry.requestId,
      answer,
      answer ? null : 'User declined this command',
    );
    if (!ok) {
      entry.submitting = false;
      return false;
    }
    pendingQuestions.value = pendingQuestions.value.filter(p => p.requestId !== entry.requestId);
    delete pendingQuestionSentinel.value[entry.requestId];
    return true;
  }

  function toggleQuestionOption(entry, qIdx, label) {
    const q = entry.questions[qIdx];
    const current = entry.selections[qIdx] || [];
    const isMulti = !!(q.multiple ?? q.Multiple);
    const isOn = current.includes(label);
    if (!isMulti) {
      entry.selections[qIdx] = isOn ? [] : [label];
    } else if (isOn) {
      entry.selections[qIdx] = current.filter(x => x !== label);
    } else {
      entry.selections[qIdx] = [...current, label];
    }
  }

  // After every SSE event: snapshot any question card the reducer just
  // surfaced (sessionStorage per requestId — a reload mid-question rehydrates
  // it instead of the agent waiting out its timeout blind). windowStart rides
  // the snapshot so a rehydrated card shows the SAME remaining budget the
  // server kept ticking — never a fresh window after a reload.
  function trackSentinels(chatId) {
    for (const q of pendingQuestions.value) {
      if (!pendingQuestionSentinel.value[q.requestId]) {
        pendingQuestionSentinel.value[q.requestId] = {
          requestId: q.requestId,
          chatId,   // scope: only ITS chat rehydrates this card
          tool: q.tool || 'question',
          args: { questions: q.questions },
          windowStart: q.windowStart,
        };
      }
    }
  }

  // Chat open: re-show suspended cards belonging to THIS chat (resumed path —
  // the original SSE channel is dead; answers go out as plain user messages).
  // A snapshot whose answering window already expired is dead on arrival —
  // the agent timed out while the page was closed, so the card is dropped
  // (and its sentinel pruned) instead of promising a submit that would 410.
  const ANSWER_WINDOW_MS = 5 * 60 * 1000;
  function rehydrate(chatId) {
    for (const snap of Object.values(pendingQuestionSentinel.value)) {
      if (snap.chatId && snap.chatId !== chatId) continue;
      const args = snap.args || {};
      const questions = Array.isArray(args.questions) ? args.questions : [];
      if (!questions.length || pendingQuestions.value.some(q => q.requestId === snap.requestId)) continue;
      const windowStart = snap.windowStart || Date.now();
      if (Date.now() - windowStart >= ANSWER_WINDOW_MS) {
        delete pendingQuestionSentinel.value[snap.requestId];
        continue;
      }
      pendingQuestions.value.push({
        requestId: snap.requestId,
        // Chat scope stamped — the store filters pending cards by chatId
        // (a card pending in chat A must not render in chat B). Live cards
        // carry it from the stream draft; the resumed path had none, so a
        // rehydrated card was visible AND answerable in every chat.
        chatId,
        questions,
        selections: questions.map(() => []),
        customText: questions.map(() => ''),
        currentIdx: 0,
        submitting: false,
        resumed: true,
        windowStart,
      });
    }
  }

  // Prune sentinels whose run is over: called with chatId when a chat loads
  // and the server reports NO active run — the agent already timed out, so
  // the snapshot can never resolve and must not resurrect a dead card.
  // LIVE cards too: a stale in-memory entry for the same chat keeps the
  // sidebar attention badge glowing and renders an unanswerable card (its
  // tool-result POST can only 410) until a reload.
  function pruneFor(chatId) {
    for (const key of Object.keys(pendingQuestionSentinel.value)) {
      const snap = pendingQuestionSentinel.value[key];
      if (snap.chatId === chatId) delete pendingQuestionSentinel.value[key];
    }
    pendingQuestions.value = pendingQuestions.value.filter(q => q.chatId !== chatId);
  }


  return {
    pendingQuestions, pendingQuestionSentinel,
    submitProxyToolResult, answerQuestion, skipQuestion, dismissQuestion, resolveShellApproval, toggleQuestionOption,
    trackSentinels, rehydrate, pruneFor,
  };
}
