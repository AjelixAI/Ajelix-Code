// utils/stream.js — the SSE consume path as a PURE reducer, extracted from the
// chat store so the state-machine invariants are unit-testable:
//
//  1.  Live tokens accumulate in `streamContent`/`streamReasoning` buffers —
//      NOT in the messages array — so per-chunk reactivity dirties only the
//      streaming row (history rows skip re-render).
//  2.  message_complete carries the server's checkpoint but NOT the final
//      text: the run's content continues streaming across iterations and the
//      'done' event owns finalize (clearing buffers at message_complete would
//      TRUNCATE multi-iteration turns and blank iteration-1 rows).
//  3.  Every finalize path (complete / cancel / error / [DONE]) must flush
//      pending buffer text into the message first, then clear the buffers —
//      no stale text may leak into the NEXT turn's stream.
//  4.  message_start (multi-iteration turns) flushes nothing itself; it syncs
//      the server id onto the last optimistic user row (ID sync WITHOUT
//      re-keying: the row key stays, so the user bubble does NOT remount).
//  5.  tool_call_delta (model composing) creates a 'pending' slot surfaced
//      immediately; tool_executing upgrades it in place (one card per call);
//      tool_complete marks it done.
//
// The reducer mutates the provided `draft` (plain refs). The store passes its
// real refs; tests pass fresh ones. Returns 'finalize' when the stream is
// over (raw === '[DONE]') so the caller can run transport-level teardown.
//
// Wire contract: RunEvents.cs (Ajelix_Cloud_Agent) → Redis stream → Cloud API
// SSE endpoint forwards `event: {type}` VERBATIM — the client must subscribe
// to every RunEvents constant it wants to handle (see chat.js openEventStream).

/** Tools whose completion creates/updates a file in project storage. Shared
 *  with ChatMessageRow's changed-files chips — one source of truth. */
export const WRITE_TOOLS = new Set(['write_file', 'edit_file', 'create_file', 'str_replace_editor', 'bash']);

import { ref } from 'vue';

export function createStreamDraft(overrides = {}) {
  return {
    chatId: ref(null),
    messages: ref([]),
    currentPlaceholder: ref(null),
    streamContent: ref(''),
    streamReasoning: ref(''),
    error: ref(null),
    todos: ref([]),
    chats: ref([]),
    activeTopic: ref('New conversation'),
    model: ref(''),
    pendingQuestions: ref([]),
    // Tool calls whose tool_complete has arrived in THIS draft's transcript.
    // A replayed tool_request consults it, so an answered question never
    // re-raises its card. Derived from the stream (not from local storage), so
    // every device reaches the same answer.
    completedToolCalls: ref(new Set()),
    ...overrides,
  };
}

/** Invariant 3: move pending buffer text into the target message, then clear. */
export function flushBuffers(draft, target) {
  if (!target) target = draft.currentPlaceholder.value || null;
  if (!target) return;
  if (draft.streamContent.value) { target.content += draft.streamContent.value; draft.streamContent.value = ''; }
  if (draft.streamReasoning.value) { target.reasoning += draft.streamReasoning.value; draft.streamReasoning.value = ''; }
}

/** The placeholder message for the active stream (kept OUTSIDE `messages` per
 *  invariant 1 — appended only on finalize; rendered separately by the shell). */
export function startStreamPlaceholder(draft, { branchId = null, answerTo = null } = {}) {
  draft.currentPlaceholder.value = {
    id: crypto.randomUUID(),
    role: 'assistant',
    content: '',
    reasoning: '',
    isStreaming: true,
    tools: [],
    createdAt: Date.now(),
    model: draft.model.value,
    files: [],
    // The run's branch: the finalized row must stay inside the fork the
    // user is looking at (walkDisplay emits rows by branchId). Without it
    // the reply vanishes from the fork view at finalize and the NEXT plain
    // send's walkTip resolves to a null-branch row — landing the follow-up
    // on the main thread ("appears on the other branch").
    branchId,
    // Tree-model edge: the user row this run answers (transient — finalize
    // converts it to parentMessageId and strips it).
    answerTo,
  };
}

/** Invariant 3 terminal: flush, seal, push into messages, detach.
 *  A placeholder with NOTHING to show (no text, reasoning, or tool cards) is
 *  dropped instead of pushed — that is the reconnect race where the run
 *  finalized between the history fetch and the SSE open, so the replay's
 *  [DONE] arrives with nothing left to rebuild. Also covers Stop before the
 *  first token: an empty assistant bubble is noise, not information. */
export function finalizePlaceholder(draft) {
  const p = draft.currentPlaceholder.value;
  if (!p) return;
  flushBuffers(draft, p);
  p.isStreaming = false;
  p.createdAt = Date.now();
  // Tree-model edge: parent = the run's user row. The row's identity at
  // this point is its SERVER id (message_start adoption records it as
  // `serverId`); stamping the persisted id keeps the live tree consistent
  // with the RELOADED tree (restored rows edge under server ids) — version
  // picks, which carry persisted ids after the adoption remap, resolve in
  // both. Falls back to the row's .id pre-adoption (enqueue failure path).
  if (p.answerTo) {
    p.parentMessageId = p.answerTo.serverId || p.answerTo.id;
    delete p.answerTo;
  }
  delete p.generatingTool;
  // Settle tools the run never finished. A cancelled run leaves its last tool
  // in 'executing' (or a composing slot in 'pending'), and the group derives
  // 'running' from exactly that status — so the header spinner and "Asking
  // you · step 5 of 5" kept animating forever after Stop (reported
  // 2026-11-09). 'cancelled' is its own status so the row can say why instead
  // of claiming a success it never had.
  if (Array.isArray(p.tools)) {
    for (const t of p.tools) {
      if (t && (t.status === 'executing' || t.status === 'pending')) t.status = 'cancelled';
    }
  }
  // Transient stream-state flags must NOT survive finalization: a row that
  // keeps isStalled/isRetrying/retryInfo/awaitingNextTurn renders 'Still
  // working…' forever once it lands in history (ChatMessageRow has no
  // isStreaming guard on those badges).
  delete p.isStalled;
  delete p.isRetrying;
  delete p.retryInfo;
  delete p.awaitingNextTurn;
  if (p.content || p.reasoning || (p.tools && p.tools.length)) {
    draft.messages.value.push(p);
  }
  draft.currentPlaceholder.value = null;
}

// Server-pushed topic (SSE 'topic' event after the first exchange): update the
// header AND the sidebar entry so neither stays on the "New conversation" stub.
// Shared with the store's exported applyTopic so both paths stay one implementation.
export function applyTopicToDraft(draft, topic) {
  if (!topic) return;
  draft.activeTopic.value = topic;
  const entry = draft.chats.value.find(c => (c.id || c.Id) === draft.chatId.value);
  if (entry) {
    const key = entry.topic !== undefined ? 'topic' : 'Topic';
    entry[key] = topic;
  }
}

/**
 * One SSE event → one state transition. `effects` may supply
 * `submitProxyToolResult(requestId, result, error)` for the tool_request case.
 */
export function handleStreamEvent(draft, eventType, raw, effects = {}) {
  if (raw === '[DONE]') return 'finalize';
  let parsed;
  try { parsed = JSON.parse(raw); } catch { parsed = { content: raw }; }
  const submitProxyToolResult = effects.submitProxyToolResult || (async () => {});

  switch (eventType) {
    case 'user_message': {
      // An echo of a send (normal or steered). The steered message is NOT part
      // of this run: the run ends and the server starts it as its own run,
      // which renders the user row through the normal history path. So there is
      // nothing to append here — appending is what produced duplicates and put
      // the row after the answer it belonged before.
      break;
    }
    case 'message_start': {
      // Cloud semantics (verified against the platform's own SPA): one RUN = ONE
      // visible assistant row. message_start fires per ITERATION (after tool calls),
      // and the SAME row continues. Create the placeholder only when none exists;
      // otherwise keep it — the invariants below govern finalize (done/cancel/error).
      if (parsed.userMessageId) {
        // ID sync WITHOUT re-keying: record the server id on the optimistic
        // user row as serverId (retry/branch actions use it) but leave
        // `id` untouched — the row key never changes, so the user bubble
        // does NOT remount when the run starts (the start-of-stream flash).
        //
        // Adoption targets the run's OWN row: (1) the row already carrying
        // this server id (reconnect replay — restored rows hold server ids
        // as .id), else (2) the NEWEST user row without a serverId (the
        // live optimistic send — web filters the same way, agent.js
        // `role === 'user' && !m.isStreaming`).
        //
        // Priority 2 is gated on a STORE-CREATED placeholder: on a live send
        // the placeholder exists before the first SSE event, so the newest
        // un-adopted row IS this run's optimistic row. A replay (no
        // placeholder yet) must adopt ONLY on the exact-id match — a stale
        // event from a superseded run would otherwise stamp a foreign
        // userMessageId onto an unrelated row, and finalize would
        // permanently parent the reply to a turn it never answered.
        // Never fall back to "last user row": with every row already
        // adopted (paged-out replay) that would stamp a foreign id onto an
        // unrelated row.
        const liveSend = !!draft.currentPlaceholder.value;
        const users = [...draft.messages.value].reverse().filter(m => m.role === 'user');
        const pending = users.find(m => (m.serverId || m.id) === parsed.userMessageId)
          || (liveSend ? users.find(m => !m.serverId) : null);
        if (pending && (pending.serverId || pending.id) !== parsed.userMessageId) {
          pending.serverId = parsed.userMessageId;
          // Version picks:
          // entries keyed/valued by the row's LOCAL uuid follow it to the
          // server id, or they dangle after a reload (rows then carry
          // server ids) and the slot's version selection silently resets.
          const sv = draft.selectedVersions?.value;
          if (sv) {
            const remapped = {};
            for (const [k, v] of Object.entries(sv)) {
              remapped[k === pending.id ? parsed.userMessageId : k] =
                v === pending.id ? parsed.userMessageId : v;
            }
            draft.selectedVersions.value = remapped;
          }
          // Tree-model edge: a placeholder parented to this user row keeps
          // pointing at the SAME object — its serverId is now set, so
          // finalize stamps the persisted id.
        }
      }
      if (!draft.currentPlaceholder.value) {
        // Reconnect/replay path (no store-created placeholder): the run's
        // user row was restored by loadHistory — parent the placeholder to
        // it so the finalized reply carries parentMessageId. Without this
        // edge the reducer-created reply finalizes parentless and the walk
        // NEVER emits a parentless run row — the reply vanishes from the
        // conversation the moment the replay finalizes, and only
        // reappears after a reload.
        const users = [...draft.messages.value].reverse().filter(m => m.role === 'user');
        const runUser = parsed.userMessageId
          ? users.find(m => (m.serverId || m.id) === parsed.userMessageId)
          : users[0];
        startStreamPlaceholder(draft, { answerTo: runUser || null });
      }
      if (draft.currentPlaceholder.value) draft.currentPlaceholder.value.isRetrying = false;   // retry resolved
      // ITERATION SEAM: the run renders as ONE row, but the provider's text is
      // per-iteration — each tool turn ends a sentence ("Setting up the plan:")
      // and the NEXT iteration's prose follows. The reload path (history.js
      // mergeTurns) joins the per-iteration rows with '\n\n', so settled
      // messages read as separate paragraphs; the live path concatenated the
      // raw deltas with NO separator, gluing iteration 2 straight onto "plan:"
      // ("plan:One issue to check"). The turn boundary already arrived
      // (turn_complete) before the next message_start — one \n\n here restores
      // the live view to match the persisted join, and multi-\n\n from the
      // model's own text can't double up: markdown collapses them.
      const ph0 = draft.currentPlaceholder.value;
      if (ph0 && (draft.streamContent.value || ph0.content)) {
        if (draft.streamContent.value && !draft.streamContent.value.endsWith('\n')) draft.streamContent.value += '\n\n';
        else if (!draft.streamContent.value && ph0.content && !ph0.content.endsWith('\n')) ph0.content += '\n\n';
      }
      break;
    }
    case 'content':
      // invariant 1: buffer only — the streaming row reads it live.
      // Defensive: a resume that skipped message_start (older cursor position)
      // must not buffer into the void — materialize the placeholder on first
      // content. startStreamPlaceholder is idempotent-on-present (checked).
      if (!draft.currentPlaceholder.value) startStreamPlaceholder(draft);
      if (parsed.content) draft.streamContent.value += parsed.content;
      break;
    case 'reasoning':
      if (!draft.currentPlaceholder.value) startStreamPlaceholder(draft);
      if (parsed.reasoning) draft.streamReasoning.value += parsed.reasoning;
      break;
    case 'tool_call_delta':
      // The model is composing a tool call — surface it immediately as a pending
      // slot so "the AI is writing the tool" is visible. Keyed by
      // the wire `index`; the name fills in as it streams.
      if (!draft.currentPlaceholder.value) startStreamPlaceholder(draft);
      if (draft.currentPlaceholder.value) {
        const key = parsed.index != null ? 'delta-' + parsed.index : 'delta';
        let slot = draft.currentPlaceholder.value.tools.find(x => x.id === key);
        if (!slot) {
          slot = { id: key, name: parsed.tool || 'tool', arguments: null, status: 'pending', codePreview: null };
          draft.currentPlaceholder.value.tools.push(slot);
        } else if (parsed.tool && parsed.tool !== 'tool') {
          slot.name = parsed.tool;
        }
        if (parsed.argumentsSoFar) slot.arguments = parsed.argumentsSoFar;
        // web status-label parity: "Writing tool <name>" while composing.
        draft.currentPlaceholder.value.generatingTool = parsed.tool || draft.currentPlaceholder.value.generatingTool;
        draft.currentPlaceholder.value.awaitingNextTurn = false;
      }
      break;
    case 'tool_executing':
      if (!draft.currentPlaceholder.value) startStreamPlaceholder(draft);
      // Wire shape (verified by raw SSE capture): { toolCallId, tool, arguments }.
      // 1) Deduplicate by toolCallId: a mid-run stream replay/reconnect can
      //    re-emit tool_executing for a call already on this placeholder —
      //    update metadata in place without appending a second identical card.
      // 2) Otherwise upgrade the matching tool_call_delta 'pending' slot in
      //    place so the row shows ONE card per call, not two.
      if (draft.currentPlaceholder.value && parsed.tool) {
        const existing = parsed.toolCallId
          ? draft.currentPlaceholder.value.tools.find(x => x.id === parsed.toolCallId)
          : null;
        if (existing) {
          existing.name = parsed.tool;
          if (parsed.arguments != null) existing.arguments = parsed.arguments;
          else if (parsed.args != null && existing.arguments == null) existing.arguments = parsed.args;
          if (existing.status === 'pending') {
            existing.status = 'executing';
            existing.startedAt = existing.startedAt || Date.now();
          }
          draft.currentPlaceholder.value.generatingTool = null;
          break;
        }
        // Deltas arrive in wire order and so do executions — upgrade the
        // OLDEST pending slot whose name is known-and-matching, or (name
        // still generic from a bare delta) the first pending slot. The old
        // name-or-generic match could upgrade the wrong slot when TWO calls
        // with the same name compose concurrently.
        const pending = draft.currentPlaceholder.value.tools.find(
          x => x.status === 'pending' && x.name === parsed.tool)
          || draft.currentPlaceholder.value.tools.find(
          x => x.status === 'pending' && x.name === 'tool');
        if (pending) {
          pending.id = parsed.toolCallId || pending.id;
          pending.name = parsed.tool;
          pending.status = 'executing';
          pending.arguments = parsed.arguments ?? pending.arguments;
          draft.currentPlaceholder.value.generatingTool = null;   // delta slot upgraded
          pending.startedAt = Date.now();
        } else {
          draft.currentPlaceholder.value.tools.push({
            id: parsed.toolCallId || crypto.randomUUID(),
            name: parsed.tool,
            arguments: parsed.arguments ?? parsed.args ?? null,
            status: 'executing',
            codePreview: parsed.preview ?? null,
            startedAt: Date.now(),
          });
          draft.currentPlaceholder.value.generatingTool = null;
        }
      }
      break;
    case 'tool_complete':
      // Record the call as resolved BEFORE anything else. This is the durable
      // signal that closes a question card: a replayed tool_request for the
      // same toolCallId is an answered question, on any device.
      if (parsed.toolCallId) draft.completedToolCalls.value.add(parsed.toolCallId);
      // Close the card for this call if one is showing. On the LIVE path
      // useQuestions removes it after the POST succeeds, but a REPLAY never
      // posts anything — the completion is simply in the transcript. Without
      // this the card stayed up on reconnect until the run ended.
      if (parsed.toolCallId) {
        draft.pendingQuestions.value = draft.pendingQuestions.value
          .filter(q => q.toolCallId !== parsed.toolCallId);
      }
      if (draft.currentPlaceholder.value && parsed.toolCallId) {
        const t = draft.currentPlaceholder.value.tools.find(x => x.id === parsed.toolCallId);
        if (t) {
          t.status = 'completed';
          t.result = parsed.result ?? null;
          // Structured result facts (added/removed for a file write). Kept on
          // the tool so the row can show a diff instead of a body size.
          if (parsed.metadata && typeof parsed.metadata === 'object') {
            t.metadata = parsed.metadata;
          }
          t.finishedAt = Date.now();
          // Generated images render INLINE at their chronological position,
          // not in one end-of-turn strip: stamp the prose length AT
          // completion — everything the model wrote before the tool ran
          // precedes the image in the bubble. 0 = image-first (prose after).
          // Stamp EVERY tool, not just generate_image. The prose length at
          // completion is exactly what "say this, then do that" needs: a
          // transcript can then render text and steps in the order they
          // happened instead of one prose blob followed by one collapsed card.
          t.imageInsertAfter = draft.streamContent.value.length;
        }
      }
      {
        const toolName = String(parsed.tool || parsed.toolName || parsed.name || '').toLowerCase();
        // The playbook tool writes into the user-scope playbook library —
        // treat its completion like a file write so open panels (playbooks,
        // workspace) refresh even without the playbooks_changed SSE event
        // (older backends / pre-restart API pods).
        if (toolName === 'playbook' && effects.onFileWritten) void effects.onFileWritten(parsed);
        if (toolName === 'knowledgebase' && effects.onFileWritten) void effects.onFileWritten(parsed);
        if (WRITE_TOOLS.has(toolName) && effects.onFileWritten) void effects.onFileWritten(parsed);
      }
      break;
    case 'message_complete':
      // Per-iteration server-side checkpoint. The platform's own SPA ignores it:
      // the run's content continues streaming across iterations and 'done' carries
      // the finalize. Clearing buffers here would TRUNCATE a multi-iteration turn
      // (iteration 2+ tokens would append to a row already finalized) and blank
      // iteration-1 rows (the 'empty rows' + 'only last message' symptom).
      if (parsed.model && draft.currentPlaceholder.value) draft.currentPlaceholder.value.model = parsed.model;
      if (parsed.agentName && draft.currentPlaceholder.value) draft.currentPlaceholder.value.agentName = parsed.agentName;
      break;
    case 'error': {
      const msg = parsed?.message || 'Something went wrong.';
      draft.error.value = msg;
      if (draft.currentPlaceholder.value && !draft.currentPlaceholder.value.content) {
        draft.currentPlaceholder.value.content = msg;
      }
      break;   // 'error' is followed by 'done' — finalize happens there
    }
    case 'run_timeout':
      // Distinct from a user cancel: show the honest reason (the message
      // rides the event payload), preserve the partial; 'done' finalizes.
      {
        const msg = parsed?.message || 'Run stopped: exceeded the time limit.';
        draft.error.value = msg;
      }
      break;
    case 'cancelled':
      // Preserve the partial; the 'done' event finalizes.
      break;
    case 'stream_reset': {
      // Mid-stream provider failure (SDK AgentLoop emits this before retrying):
      // everything streamed so far is INVALID — the retry restarts the text.
      // Match web's stream_reset wipe (agent.js:4809): clear the buffers and
      // the partial row content/tool cards, keep the row streaming so the
      // retry's tokens append to a clean slate instead of gluing onto the
      // stale partial.
      draft.streamContent.value = '';
      draft.streamReasoning.value = '';
      const ph = draft.currentPlaceholder.value;
      if (ph) {
        ph.content = '';
        ph.reasoning = '';
        ph.tools = [];
        ph.generatingTool = null;
        ph.awaitingNextTurn = false;
      }
      break;
    }
    case 'topic':
      applyTopicToDraft(draft, parsed?.topic);
      break;
    case 'playbooks_changed': {
      // Agent saved/deleted a playbook (playbook tool mode=save/delete) —
      // broadcast so open panels can refresh live. Payload: { action, name }.
      if (typeof window !== 'undefined') window.dispatchEvent(new CustomEvent('aj:playbooks-changed', { detail: parsed }));
      break;
    }
    case 'todo_updated': {
      // web parity: the tool emits the full normalized list each write.
      if (Array.isArray(parsed?.todos)) draft.todos.value = parsed.todos;
      break;
    }
    case 'turn_complete': {
      // { iteration, hasMoreTurns } — while hasMoreTurns the LLM is being
      // re-invoked for the next iteration: web 'Thinking about results...'
      // state (spinner stays on the tool card too).
      if (draft.currentPlaceholder.value) {
        draft.currentPlaceholder.value.awaitingNextTurn = !!parsed.hasMoreTurns;
        draft.currentPlaceholder.value.generatingTool = null;
      }
      break;
    }
    case 'loop_complete':
      if (draft.currentPlaceholder.value) {
        draft.currentPlaceholder.value.awaitingNextTurn = false;
        draft.currentPlaceholder.value.generatingTool = null;
      }
      break;
    case 'retrying': {
      // web retry label: attempt counts when provided.
      if (draft.currentPlaceholder.value) {
        draft.currentPlaceholder.value.isRetrying = true;
        const attempt = parsed?.attempt ?? parsed?.Attempt;
        const max = parsed?.maxAttempts ?? parsed?.MaxAttempts;
        if (attempt != null) draft.currentPlaceholder.value.retryInfo = { attempt, maxAttempts: max ?? null };
      }
      break;
    }
    case 'heartbeat':
      // Server liveness proof (Batch A backend): resets the stall clock via
      // the stall-aware wrapper but is deliberately NOT progress — the
      // stalled-vs-dead distinction stays meaningful. { ts } informational.
      break;
    case 'tool_request': {
      // Proxy tool dialog. Only `question` is interactive;
      // ANY other proxy tool is auto-rejected so the suspended loop resumes
      // instead of hanging on a UI we don't render.
      if (!parsed || !parsed.requestId) break;
      // A REPLAY re-sends every tool_request from the run head (the event is a
      // persisted boundary). The card must not come back for a question that
      // was already answered — and "already answered" is answered by the
      // STREAM, not by anything local: the same tool call always emits
      // tool_complete{toolCallId} once it returns (AgentLoop emits
      // ToolCallComplete for proxy tools too), and that event is in the same
      // replayed transcript. Correlating on toolCallId is therefore identical
      // on every device — a phone attaching mid-run, a second browser, a
      // refresh — with no per-tab state to diverge.
      const callId = parsed.toolCallId || parsed.ToolCallId;
      if (callId && draft.completedToolCalls?.value?.has(callId)) break;
      const toolName = parsed.tool || parsed.Tool;
      // Shell approval rides the SAME suspension as `question` — one approval
      // surface, one card list. A shell command can reach anywhere the user
      // can, so it cannot be contained by path rules; it is gated by explicit
      // consent instead. Rejected-by-default for anything else: an unknown
      // proxy tool must not resume the loop with invented success.
      if (toolName === 'shell_approval') {
        const approvalArgs = parsed.args || parsed.Args || {};
        draft.pendingQuestions.value.push({
          requestId: parsed.requestId,
          toolCallId: callId || null,
          chatId: draft.chatId.value,
          kind: 'shell_approval',
          command: typeof approvalArgs.command === 'string' ? approvalArgs.command : '',
          windowStart: Date.now(),
          submitting: false,
        });
        break;
      }
      if (toolName !== 'question') {
        void submitProxyToolResult(parsed.requestId, null,
          `Tool '${toolName}' is not supported by this client`);
        break;
      }
      const args = parsed.args || parsed.Args || {};
      const questions = Array.isArray(args.questions) ? args.questions
        : Array.isArray(args.Questions) ? args.Questions : [];
      if (!questions.length) {
        void submitProxyToolResult(parsed.requestId, null, 'Empty question payload');
        break;
      }
      // Pre-build per-question UI state. selections is an ARRAY OF ARRAYS —
      // each question may be multi-select. Single-select replaces on toggle
      // (see toggleQuestionOption).
      draft.pendingQuestions.value.push({
        requestId: parsed.requestId,
        // The tool call this card belongs to. tool_complete carries the same
        // id, which is how a replay knows the question was answered.
        toolCallId: callId || null,
        // Chat ownership: parallel runs mean a background chat's question
        // card must render ONLY in its own chat (the conversation filters
        // by the viewed chat id).
        chatId: draft.chatId.value,
        questions,
        selections: questions.map(() => []),
        customText: questions.map(() => ''),
        // One question at a time, always. There is no "render them all at once"
        // mode: the card shows a single question and its own options, so the
        // pager must exist for EVERY count. The old `paginated: length > 2`
        // gate hid the pager for 2-question cards while still rendering one at
        // a time — question 2 was unreachable and silently submitted as
        // "Unanswered" (found live 2026-10-26).
        currentIdx: 0,
        submitting: false,
        resumed: false,
        // Answering-window start: stamped at tool_request arrival (server
        // owns the 5-minute budget), not at first render — a late-mounted
        // card must not undercount the remaining time.
        windowStart: Date.now(),
      });
      break;
    }
    default: {
      // Unknown types tolerated (RunEvents contract: ADD never rename).
      break;
    }
  }
  return null;
}
