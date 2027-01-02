import { defineStore } from 'pinia';
import { useQuestions } from '../composables/useQuestions.js';
import { useArtifacts } from '../composables/useArtifacts.js';
import { useAttachments } from '../composables/useAttachments.js';
import { pick } from '../utils/format.js';
import { ref, computed, watch, markRaw } from 'vue';
import { api as apiFetch, ApiUnauthorized, friendlyError, liveAgents as liveAgentsCommand } from '../utils/api.js';
import { artifactOf } from '../utils/markdown.js';
import * as history from '../utils/history.js';
import { buildEditRequestTag } from '../utils/editRequestTag.js';
import * as stream from '../utils/stream.js';
import { persisted, keyedPersisted } from '../utils/persist.js';

/**
 * Chat store — the SSE consume path, ported 1:1 from the battle-tested
 * agent.js semantics. The invariants that took real debugging
 * sessions to establish MUST be preserved:
 *
 *  1.  Live tokens accumulate in `streamContent`/`streamReasoning` buffers —
 *      NOT in the messages array — so per-chunk reactivity dirties only the
 *      streaming row (history rows skip re-render).
 *  2.  message_complete carries a per-iteration checkpoint only — the run's
 *      content continues streaming across iterations and 'done' owns finalize.
 *  3.  Every finalize path (complete / cancel / error / [DONE]) must flush
 *      pending buffer text into the message first, then clear the buffers —
 *      no stale text may leak into the NEXT turn's stream.
 *  4.  message_start (multi-iteration turns) syncs the server id onto the
 *      optimistic user row WITHOUT re-keying (no remount flash); it never
 *      clears buffers mid-run.
 *  5.  Rendering defaults: images on SENDING a user message become multipart
 *      content immediately (bubble shows them live AND persists on reload).
 *
 * The state machine itself lives in utils/stream.js (pure, tested); this
 * store wires it to the transport (EventSource, stall clock) and persistence.
 */

// ── Per-chat stream sessions (parallel runs) ──
// Switching chats is a VIEW operation: each chat carries its own SSE
// connection, placeholder, buffers and rows; a background run keeps
// streaming and finalizing into ITS session regardless of what the user is
// looking at (Gemini-style parallel conversations). The store's public refs
// (messages / currentPlaceholder / streamContent / ...) are the ACTIVE
// session's state — swapSessions copies a session's refs in/out on switch,
// so every existing consumer (conversation, composer, panels) is untouched.
// Sessions are self-cleaning: each EventSource closes on its own 'done'.
const sessions = new Map();   // chatId → session

export const useChatStore = defineStore('chat', () => {
  // ── state ──
  const chatId = ref(null);
  const projectId = ref(null);
  const activeProject = ref(null);   // { id, name, isDefault }
  const projects = ref([]);
  const agents = ref([]);            // custom agent definitions (agent-definitions/me)
  const activeAgent = ref(null);     // name used at enqueue
  // The agent a new chat starts on when the user has not chosen one, and the
  // wire fallback when no selection resolved. ONE default: the platform's
  // official "general-agent", which TenantResourceProvisioner copies into every
  // tenant. (There used to be a second, internal 'workspace' agent; it was a
  // duplicate with the same name and tools and has been removed.)
  const DEFAULT_AGENT_KEY = 'general-agent';
  const messages = ref([]);
  // No hardcoded model id. 'ajelix-flash-vision' was a stale default that no
  // catalog carries any more, so every new chat asked for a model the org does
  // not have and the run failed with "Model 'x' is not available on any
  // configured provider". Empty until loadModelCatalog() resolves a real one —
  // the server then falls back to the agent's model or the org's model.fallback.
  const model = ref('');
  // Per-chat model override (never mutates the saved agent definition).
  const modelOverride = ref(null);
  const CHAT_MODELS_KEY = 'aj.chatModels';
  const chatModelOverrides = new Map();
  try {
    const raw = JSON.parse(localStorage.getItem(CHAT_MODELS_KEY) || '{}');
    if (raw && typeof raw === 'object') {
      for (const [cid, mid] of Object.entries(raw)) {
        if (cid && typeof mid === 'string' && mid.trim()) chatModelOverrides.set(cid, mid.trim());
      }
    }
  } catch { /* ignore storage errors */ }
  function persistChatModelOverrides() {
    try {
      const entries = [...chatModelOverrides.entries()].slice(-100);
      localStorage.setItem(CHAT_MODELS_KEY, JSON.stringify(Object.fromEntries(entries)));
    } catch { /* ignore storage errors */ }
  }
  function defaultModelForActiveAgent() {
    const a = agents.value.find((x) => x.key === activeAgent.value);
    if (a?.model) return a.model;
    const first = (modelCatalog.value || []).find(
      (m) => String(m?.category || '').trim().toLowerCase() === 'agentic' || (!m?.official && !m?.category),
    ) || modelCatalog.value?.[0];
    return first?.id || '';
  }
  function setModelOverride(nextModelId) {
    const clean = nextModelId ? String(nextModelId).trim() : null;
    modelOverride.value = clean;
    model.value = clean || defaultModelForActiveAgent();
    if (chatId.value) {
      if (clean) chatModelOverrides.set(chatId.value, clean);
      else chatModelOverrides.delete(chatId.value);
      persistChatModelOverrides();
    }
    const row = (modelCatalog.value || []).find((m) => m.id === model.value);
    if (row && !row.effortSwitchable) reasoningEffort.value = null;
  }
  function applyModelForChat(id) {
    const saved = id ? (chatModelOverrides.get(id) ?? null) : null;
    modelOverride.value = saved;
    const target = saved || defaultModelForActiveAgent();
    if (target) model.value = target;
    const row = (modelCatalog.value || []).find((m) => m.id === model.value);
    if (row && !row.effortSwitchable) reasoningEffort.value = null;
  }
  const isStreaming = ref(false);
  const streamContent = ref('');
  const streamReasoning = ref('');
  const attScope = computed(() => activeProject.value?.id ? encodeURIComponent('project:' + activeProject.value.id) : 'user');
  const attachments = useAttachments({ onError: (m) => { error.value = m; }, scope: attScope });
  const pendingFiles = attachments.pendingFiles;
  const error = ref(null);
  const chats = ref([]);
  const loadingHistory = ref(false);
  const compacting = ref(false);
  const chatsLoading = ref(false);
  const chatsError = ref('');
  // Authoritative run identity/state, keyed by chat. Terminal state is
  // absorbing for the SAME run; a different runId starts a new record.
  // A null runId is the rolling-deploy legacy fallback driven by isActive.
  const chatRuns = ref({});
  // Latest provider-measured prompt/cache usage per chat (from `turn_complete`),
  // driving the live context-window meter in the composer.
  const chatContextUsage = ref({});
  const TERMINAL_RUN_STATES = new Set(['Completed', 'Failed', 'Cancelled']);
  const RUN_STATES = new Set(['Running', ...TERMINAL_RUN_STATES]);
  const sameRun = (a, b) => String(a ?? '') === String(b ?? '');
  function recordRun(id, runId, state) {
    if (!id || !RUN_STATES.has(state)) return false;
    const previous = chatRuns.value[id];
    if (previous && runId != null && sameRun(previous.runId, runId)
      && TERMINAL_RUN_STATES.has(previous.state)) return false;
    chatRuns.value = { ...chatRuns.value, [id]: { runId: runId ?? null, state } };
    return true;
  }
  function runSnapshot(row) {
    const run = pick(row, 'run');
    if (!run) return null;
    const runId = pick(run, 'runId');
    const state = pick(run, 'state');
    return runId && RUN_STATES.has(state) ? { runId, state } : null;
  }
  function reconcileRunSnapshot(id, row, { legacyAbsentIsActive = false } = {}) {
    const snapshot = runSnapshot(row);
    if (snapshot) {
      recordRun(id, snapshot.runId, snapshot.state);
      return chatRuns.value[id];
    }
    const current = chatRuns.value[id];
    // isActive is only a legacy fallback. It must never override a real
    // run-scoped record (including a terminal record with a live source).
    if (!current || current.runId == null) {
      const active = pick(row, 'isActive') === true;
      if (active || legacyAbsentIsActive || pick(row, 'isActive') === false) {
        recordRun(id, null, active ? 'Running' : 'Completed');
      }
    }
    return null;
  }
  const runningChatIds = computed(() => new Set(
    Object.entries(chatRuns.value)
      .filter(([, run]) => run.state === 'Running')
      .map(([id]) => id),
  ));

  // ── Durable per-chat follow-up FIFO ──
  // Queued text survives reloads and chat switches. The queue item's UUID is
  // also its eventual clientRequestId, so a crash between acceptance and local
  // dequeue cannot produce a second provider run or durable user row.
  const QUEUE_STORAGE_KEY = 'aj.steerQueues';
  const queuedMessages = ref([]);   // active chat: [{ id, text }]
  const queueOwnerId = ref(null);
  const MAX_QUEUED = 10;
  function readQueues() {
    try {
      const value = JSON.parse(localStorage.getItem(QUEUE_STORAGE_KEY) || '{}');
      return value && typeof value === 'object' && !Array.isArray(value) ? value : {};
    } catch { return {}; }
  }
  function persistQueue() {
    const owner = queueOwnerId.value;
    if (!owner) return;
    const queues = readQueues();
    if (queuedMessages.value.length) queues[owner] = queuedMessages.value.map(({ id, text }) => ({ id, text }));
    else delete queues[owner];
    try { localStorage.setItem(QUEUE_STORAGE_KEY, JSON.stringify(queues)); } catch { /* in-memory queue remains usable */ }
  }
  function activateQueueFor(id) {
    if (queueOwnerId.value === id) return;
    const previousOwner = queueOwnerId.value;
    const previousLength = queuedMessages.value.length;
    queueOwnerId.value = id;
    const rows = id ? readQueues()[id] : [];
    queuedMessages.value = Array.isArray(rows)
      ? rows.filter(item => item && typeof item.id === 'string' && typeof item.text === 'string').slice(0, MAX_QUEUED)
      : [];
    if (previousOwner && previousOwner !== id && previousLength === 0) syncSteerFlag(previousOwner, false);
    if (id) syncSteerFlag(id, queuedMessages.value.length > 0);
  }
  function queueFollowUp(text) {
    const t = (text || '').trim();
    activateQueueFor(chatId.value);
    if (!t || queuedMessages.value.length >= MAX_QUEUED) return null;
    const item = { id: crypto.randomUUID(), text: t };
    queuedMessages.value = [...queuedMessages.value, item];
    persistQueue();
    return item;
  }

  // Stop flags are independent per chat. Switching views does NOT clear an
  // old chat's flag: its run must still stop so its durable FIFO can advance.
  const steerFlag = new Map();
  const steerSyncChains = new Map();
  function syncSteerFlag(id, pending) {
    if (!id || steerFlag.get(id) === pending || (!steerFlag.has(id) && !pending)) return;
    steerFlag.set(id, pending);
    const previous = steerSyncChains.get(id) || Promise.resolve();
    const task = previous.then(() => apiFetch(`/api/agent/${id}/steer`, {
      method: 'PUT', body: { pending },
    })).catch(() => { /* ordinary sends also clear/re-arm their run's stop flag */ });
    steerSyncChains.set(id, task);
  }
  watch(() => queuedMessages.value.length, (len) => {
    if (queueOwnerId.value) syncSteerFlag(queueOwnerId.value, len > 0);
  }, { flush: 'post' });
  function removeQueued(id) {
    queuedMessages.value = queuedMessages.value.filter(q => q.id !== id);
    persistQueue();
  }
  // FIFO drain through the NORMAL send path. The native flag only stops the
  // run; delivery is this — the same call a manual send makes. `draining`
  // prevents concurrent terminal events from sending the same item twice.
  let draining = false;
  async function drainQueue() {
    if (draining || isStreaming.value || !queuedMessages.value.length || !chatId.value) return;
    draining = true;
    try {
      const next = queuedMessages.value[0];
      // Tell the server whether MORE steers are still waiting behind this one,
      // so the run it starts stops at its first boundary and the next message
      // goes out too. Without it only the first queued message ever interrupts.
      const more = queuedMessages.value.length > 1;
      const ok = await sendMessage(next.text, { steerAfter: more, clientRequestId: next.id });
      if (ok) removeQueued(next.id);
      else if (error.value) {
        // Transient failure: retry once the run row settles. Bounded — the
        // retry only re-runs while a queue item is pending and nothing streams.
        error.value = null;
        setTimeout(() => { void drainQueue(); }, 700);
      }
    } catch { /* sendMessage surfaced it; the item stays queued */ }
    finally { draining = false; }
  }

  // ── Message branching ──
  // selectedVersions[userMessageId] = the version id the user picked; edits
  // create sibling rows { parentMessageId, version } — never
  // top-level messages. displayMessages walks branches; the version arrows
  // in ChatMessageRow swing between siblings.
  const branchPicks = keyedPersisted('aj.branches.');
  const selectedVersions = branchPicks.state;   // hydrated per chat by restoreSelectedVersions
  const restoreSelectedVersions = (cid) => branchPicks.use(cid);
  const selectVersion = (parentId, versionId) => {
    selectedVersions.value = { ...selectedVersions.value, [parentId]: versionId };
  };
  // The persistable id of a message row: the SERVER-issued id (recorded on
  // the optimistic row as `serverId` at message_start) — the only id that
  // survives a reload. Fork parents and version selections must use it.
  function persistedMessageId(msg) {
    return history.persistedMessageId(msg);
  }
  function goToVersion(msg, delta) {
    const list = versionsOf(msg.id);
    const i = history.currentVersionIndex(messages.value, selectedVersions.value, msg, versionGroups.value) + delta;
    if (i >= 0 && i < list.length) {
      // Key picks by the PERSISTED id (serverId once adopted): restored rows
      // carry server ids as .id, so a local-id key would dangle after reload
      // and the version selection would silently reset. The walk lookups
      // (currentVersion/selectedEditOf/walkTipRow) resolve both id spaces.
      selectVersion(persistedMessageId(msg), list[i].id);
    }
  }

  const previewFile = ref(null);
  // Per-run reasoning effort override (null = agent/model default). Only
  // meaningful when the selected model's catalog row is effortSwitchable.
  const reasoningEffort = ref(null);
  // Run mode: 'code' (full read/write harness) or 'plan' (strict read-only
  // architecture & planning pass — runtime-enforced in Rust).
  const runMode = ref('code');
  function setRunMode(mode) {
    runMode.value = mode === 'plan' ? 'plan' : 'code';
  }
  function toggleRunMode() {
    runMode.value = runMode.value === 'plan' ? 'code' : 'plan';
  }
  // Shadow git checkpoints for the active chat (refs/ajelix/checkpoints/*).
  const checkpoints = ref([]);
  async function loadCheckpoints(id = chatId.value) {
    if (!id) { checkpoints.value = []; return []; }
    try {
      const list = await apiFetch(`/api/chats/${encodeURIComponent(id)}/checkpoints`);
      if (id === chatId.value) checkpoints.value = Array.isArray(list) ? list : [];
      return checkpoints.value;
    } catch {
      if (id === chatId.value) checkpoints.value = [];
      return [];
    }
  }
  async function rewindToCheckpoint(turnId) {
    const id = chatId.value;
    if (!id || !turnId) return null;
    const res = await apiFetch(`/api/chats/${encodeURIComponent(id)}/rewind`, {
      method: 'POST',
      body: { turnId },
    });
    window.dispatchEvent(new CustomEvent('aj:workspace-changed'));
    void loadCheckpoints(id);
    return res;
  }
  // Proxy-tool (question card) state — web parity with agent.js pendingQuestions.
  // Each entry: { requestId, questions[], selections[][], customText[], currentIdx,
  // submitting, resumed, sendError }. Rendered by QuestionCard in the conversation.
  // Live subagents, for the sidebar's third level (project > session > subagent).
  // Polled while a run is active: a subagent's progress changes on a human
  // timescale, and this costs one IPC call instead of a second event stream.
  const liveAgents = ref([]);
  let agentPollTimer = null;
  function sameLiveAgents(prev, next) {
    if (prev.length !== next.length) return false;
    for (let i = 0; i < prev.length; i++) {
      const a = prev[i];
      const b = next[i];
      if (a?.chatId !== b?.chatId || a?.name !== b?.name || a?.status !== b?.status || a?.parentChatId !== b?.parentChatId) {
        return false;
      }
    }
    return true;
  }
  async function refreshLiveAgents() {
    try {
      const next = await liveAgentsCommand();
      if (!sameLiveAgents(liveAgents.value, next || [])) {
        liveAgents.value = next || [];
      }
    } catch {
      if (liveAgents.value.length) liveAgents.value = [];
    }
  }
  /**
   * Poll while subagents may be running.
   *
   * Started on mount rather than only on the UI's own send path: a run can be
   * started by anything (a script, a deep link, a replayed turn), and a sidebar
   * that shows live subagents only for runs this window initiated would be
   * silently wrong in every other case. The poll is cheap and stops itself when
   * nothing is live, so an idle app pays almost nothing.
   */
  function startAgentPolling() {
    if (agentPollTimer) return;
    refreshLiveAgents();
    agentPollTimer = setInterval(refreshLiveAgents, 3000);
  }
  function stopAgentPolling() {
    // Refresh once so a just-finished child leaves the tree, but keep polling:
    // another run may start without this window initiating it.
    refreshLiveAgents();
  }
  const todos = ref([]);
  // Always-on, cheap poll: subagents can be spawned by any client.
  startAgentPolling();
  const activeTopic = ref('New conversation');   // current chat topic (header + row title)
  const modelCatalog = ref([]);   // [{ id, displayName }] from /api/llm/providers — names for chips/rows

  // Server-pushed topic (SSE 'topic' event after the first exchange): update the
  // header AND the sidebar entry so neither stays on the "New conversation" stub.
  // One implementation shared with the stream reducer (utils/stream.js).

  // Star toggle (PATCH /cloud/v1/chats/{id}/star) — web parity: starred group
  // pinned above the date buckets in the sidebar.
  async function toggleStar(id) {
    const entry = chats.value.find(c => (c.id || c.Id) === id);
    if (!entry) return;
    const key = entry.starred !== undefined ? 'starred' : 'Starred';
    const next = !entry[key];
    entry[key] = next;                                   // optimistic
    try { await apiFetch(`/api/chats/${id}/star`, { method: 'PATCH', body: { starred: next } }); }
    catch (e) {
      entry[key] = !next;                                // revert on failure
      if (!(e instanceof ApiUnauthorized)) error.value = 'Could not update star';
    }
  }

  // Rename (PATCH topic) — sidebar row menu. Fails revert-free: the sidebar
  // re-reads the list on next load; a silent failure keeps the old title.
  async function renameChat(id, topic) {
    const entry = chats.value.find(c => (c.id || c.Id) === id);
    if (entry) {
      const key = entry.topic !== undefined ? 'topic' : 'Topic';
      const prev = entry[key];
      entry[key] = topic;                       // optimistic
      try { await apiFetch(`/api/chats/${id}/topic`, { method: 'PATCH', body: { topic } }); }
      catch (e) { entry[key] = prev; if (!(e instanceof ApiUnauthorized)) error.value = 'Could not rename'; }
    }
  }



  // Delete (DELETE /chats/{id}) — sidebar row menu. Removing the OPEN chat
  // resets to the landing view.
  async function deleteChat(id) {
    const wasOpen = id === chatId.value;
    try { await apiFetch(`/api/chats/${id}`, { method: 'DELETE' }); }
    catch (e) {
      if (!(e instanceof ApiUnauthorized)) error.value = 'Could not delete chat';
      return;
    }
    chats.value = chats.value.filter(c => (c.id || c.Id) !== id);
    branchPicks.forget(id);   // drop the deleted chat's persisted shard (memory + localStorage)
    // Drop the session (its EventSource, if any, dies with the run's cancel).
    const sess = sessions.get(id);
    if (sess?.eventSource) sess.eventSource.close();
    sessions.delete(id);
    if (wasOpen) newChat();
  }


  // ── buffers (pure — utils/stream.js) ──
  function clearBuffers() { streamContent.value = ''; streamReasoning.value = ''; }

  // the placeholder message for the active stream (kept outside `messages` per inf 1 —
  // appended only on finalize; rendered separately by the shell).
  const currentPlaceholder = ref(null);

  // The reducer's draft = the store's OWN refs — one source of truth. The
  // ── Question cards (composable) — state + sentinel + submit/skip logic ──
  const questions = useQuestions({ apiFetch });
  const pendingQuestions = questions.pendingQuestions;
  // Chat-scoped view of the cards: parallel runs push entries tagged with
  // their chat id; only the VIEWED chat's cards render (legacy entries
  // without a tag belong to whichever chat is open — pre-refactor data).
  const pendingQuestionsForActive = computed(() =>
    pendingQuestions.value.filter(q => !q.chatId || q.chatId === chatId.value));

  // refs are declared above; every ref the reducer touches must be listed.
  const streamDraft = stream.createStreamDraft({
    chatId, messages, currentPlaceholder, streamContent, streamReasoning, error,
    todos, chats, activeTopic, model, pendingQuestions, selectedVersions,
  });

  // ── Session lifecycle ──
  // A session owns a chat's complete streaming state. INVARIANT: exactly one
  // session is ACTIVE, and the active session's draft operates on the store's
  // PUBLIC refs (messages, currentPlaceholder, ...) — every consumer reads
  // those directly, untouched. Background sessions mutate session-local refs.
  //
  //   activate(id): session refs → public refs; the session becomes draft-less
  //   stash(id):    public refs → session refs; draft → session-local refs
  //
  // Sessions self-clean: each EventSource closes on its own 'done', and the
  // session's finalize writes into its OWN refs (background runs land in
  // their chat's session.refs.messages, ready for the next activate).
  function createSession(id) {
    return {
      chatId: id,
      // Session state lives in `refs` PERMANENTLY (previously there was a
      // second copy, `values`, that stash/activate/finalize kept in sync
      // across 10 paths — two provably redundant, one already drifted).
      // refs persist after finalize (they hold the finalized arrays), so
      // reopening a chat restores its state with no snapshot step.
      refs: {
        messages: ref([]),
        currentPlaceholder: ref(null),
        streamContent: ref(''),
        streamReasoning: ref(''),
        error: ref(null),
        todos: ref([]),
      },
      draft: null,       // ACTIVE: null (public refs own the data); background: bound to refs
      eventSource: null,
      runId: null,
      lastEventId: null,
      terminalHint: null,
      finalizedRunId: null,
      finalizedLegacy: false,
      stallTimer: null,
      isStreaming: false,   // background-phase flag (active phase reads the public ref)
    };
  }

  function buildDraft(chatIdRef, msgsRef, phRef, scRef, srRef, errRef, todosRef) {
    return stream.createStreamDraft({
      chatId: chatIdRef, messages: msgsRef, currentPlaceholder: phRef,
      streamContent: scRef, streamReasoning: srRef, error: errRef,
      todos: todosRef, chats, activeTopic: ref(null),
      model, pendingQuestions, selectedVersions,
    });
  }

  function activateSession(id) {
    flushPendingTokens(id);
    const s = sessions.get(id) || createSession(id);
    sessions.set(id, s);   // register — background SSE wiring looks sessions up by id
    // Session refs → public refs: the active session IS the public refs' data.
    // messages ONLY when the session was actually STASHED (has rows): a
    // fresh session (first open of a chat) must NOT clobber the currently
    // rendered rows — loadHistory's contract keeps them visible until the
    // fresh GET lands (anti-flicker), and a blank swap broke that.
    if (s.refs.messages.value.length) messages.value = s.refs.messages.value;
    currentPlaceholder.value = s.refs.currentPlaceholder.value;
    streamContent.value = s.refs.streamContent.value;
    streamReasoning.value = s.refs.streamReasoning.value;
    error.value = s.refs.error.value;
    todos.value = s.refs.todos.value;
    // The active draft operates on the PUBLIC refs (the same shape the
    // global streamDraft had). null = "this session IS the active one" —
    // finalize derives the draft from targetChatId === chatId.value, never
    // from this field.
    s.draft = null;
    s.isStreaming = false;   // the public ref now owns the flag
    return s;
  }

  function stashActiveSession(id) {
    flushPendingTokens(id);
    const s = sessions.get(id) || createSession(id);
    sessions.set(id, s);   // register — background SSE wiring looks sessions up by id
    // Public refs → session refs: hand the live state over. The refs PERSIST
    // after finalize (finalized rows land in them), so reopening restores
    // everything without a snapshot step.
    s.refs.messages.value = messages.value;
    s.refs.currentPlaceholder.value = currentPlaceholder.value;
    s.refs.streamContent.value = streamContent.value;
    s.refs.streamReasoning.value = streamReasoning.value;
    s.refs.error.value = error.value;
    s.refs.todos.value = todos.value;
    s.isStreaming = isStreaming.value;
    // Background phase: session-local draft — the session's own EventSource
    // mutates THESE, never the public refs.
    s.draft = buildDraft(ref(id), s.refs.messages, s.refs.currentPlaceholder,
      s.refs.streamContent, s.refs.streamReasoning, s.refs.error, s.refs.todos);
    return s;
  }

  function startStreamPlaceholder(row) { stream.startStreamPlaceholder(streamDraft, { answerTo: row || null }); }

  // Workspace files changed server-side while the user watches. ONE
  // debounced signal (FilePanel force-refreshes on this event); a bash loop
  // completing dozens of writes costs ONE listing, not dozens.
  let workspaceNotifyTimer = null;
  function notifyWorkspaceChanged(type) {
    clearTimeout(workspaceNotifyTimer);
    workspaceNotifyTimer = setTimeout(() => {
      window.dispatchEvent(new CustomEvent('aj:workspace-changed', { detail: { type } }));
    }, 400);
  }

  function finalisePlaceholder() { stream.finalizePlaceholder(streamDraft); }

  // The stall clock resets on EVERY stream event — folded directly into the
  // handler (no alias/wrapper indirection).

  function parseEventPayload(raw) {
    if (typeof raw !== 'string' || raw === '[DONE]') return null;
    try {
      const parsed = JSON.parse(raw);
      return parsed && typeof parsed === 'object' ? parsed : null;
    } catch { return null; }
  }
  function compareRedisIds(a, b) {
    const left = /^(\d+)-(\d+)$/.exec(String(a));
    const right = /^(\d+)-(\d+)$/.exec(String(b));
    if (!left || !right) return null;
    const ms = BigInt(left[1]) - BigInt(right[1]);
    if (ms) return ms < 0n ? -1 : 1;
    const seq = BigInt(left[2]) - BigInt(right[2]);
    return seq < 0n ? -1 : seq > 0n ? 1 : 0;
  }
  function acceptEventSequence(session, sequence) {
    if (sequence == null || sequence === '') return true;
    const id = String(sequence);
    if (session.lastEventId) {
      const order = compareRedisIds(id, session.lastEventId);
      if (order != null && order <= 0) return false;
      if (order == null) return true;
    }
    session.lastEventId = id;
    return true;
  }

  // Session-scoped handler: events from ANY chat's EventSource mutate THAT
  // chat's session draft (public refs when it's the active one). This is the
  // core of parallel runs: a background chat's stream never touches the
  // active session's state.
  // Frame-coalesced token batching for high-speed streaming (150+ tok/s):
  // accumulates `content` and `reasoning` deltas per chat and flushes once per
  // animation frame (~60fps) instead of triggering Vue's dependency graph on
  // every 2-byte chunk. Structural events (`tool_*`, `message_*`, `done`, etc.)
  // flush pending tokens synchronously first so ordering is strictly preserved.
  const pendingTokenBatches = new Map(); // chatId -> { content: '', reasoning: '', raf: 0 }
  function applyTokenDelta(sessionChatId, content, reasoning) {
    if (!content && !reasoning) return;
    const isActive = sessionChatId === chatId.value;
    const draft = isActive ? streamDraft : sessions.get(sessionChatId)?.draft;
    if (!draft) return;
    if (!draft.currentPlaceholder.value) stream.startStreamPlaceholder(draft);
    const ph = draft.currentPlaceholder.value;
    if (ph) {
      if (ph.awaitingNextTurn) ph.awaitingNextTurn = false;
      if (ph.isRetrying) ph.isRetrying = false;
      if (content && ph.generatingTool) {
        delete ph.generatingTool;
        delete ph.generatingFileName;
      }
    }
    if (content) draft.streamContent.value += content;
    if (reasoning) draft.streamReasoning.value += reasoning;
  }
  function flushPendingTokens(sessionChatId) {
    const batch = pendingTokenBatches.get(sessionChatId);
    if (!batch) return;
    if (batch.raf && typeof cancelAnimationFrame !== 'undefined') {
      cancelAnimationFrame(batch.raf);
      batch.raf = 0;
    }
    const { content, reasoning } = batch;
    batch.content = '';
    batch.reasoning = '';
    pendingTokenBatches.delete(sessionChatId);
    applyTokenDelta(sessionChatId, content, reasoning);
  }
  function queueTokenDelta(sessionChatId, kind, text) {
    if (!text) return;
    const isActive = sessionChatId === chatId.value;
    const draft = isActive ? streamDraft : sessions.get(sessionChatId)?.draft;
    const canCoalesce = typeof requestAnimationFrame !== 'undefined'
      && (typeof import.meta === 'undefined' || import.meta.env?.MODE !== 'test');
    let batch = pendingTokenBatches.get(sessionChatId);
    // First token on an empty buffer paints immediately (0ms added to TTFT);
    // subsequent tokens arriving within the same 16ms frame coalesce into 1 rAF.
    const isFirstChunk = !batch && draft && (
      (kind === 'content' && !draft.streamContent.value) ||
      (kind === 'reasoning' && !draft.streamReasoning.value)
    );
    if (!canCoalesce || isFirstChunk) {
      applyTokenDelta(sessionChatId, kind === 'content' ? text : '', kind === 'reasoning' ? text : '');
      return;
    }
    if (!batch) {
      batch = { content: '', reasoning: '', raf: 0 };
      pendingTokenBatches.set(sessionChatId, batch);
    }
    if (kind === 'content') batch.content += text;
    else batch.reasoning += text;
    if (!batch.raf) {
      batch.raf = requestAnimationFrame(() => flushPendingTokens(sessionChatId));
    }
  }

  function handleSSEEventFor(sessionChatId, eventType, raw, src, event) {
    const sourceSession = sessions.get(sessionChatId);
    if (!sourceSession || sourceSession.eventSource !== src) return;
    const payload = parseEventPayload(raw);
    const eventRunId = pick(payload, 'runId');
    const expectedRunId = chatRuns.value[sessionChatId]?.runId ?? sourceSession.runId;
    if (eventRunId && expectedRunId && !sameRun(eventRunId, expectedRunId)) return;
    if (eventRunId && !sourceSession.runId) {
      sourceSession.runId = eventRunId;
      recordRun(sessionChatId, eventRunId, 'Running');
    }
    const isActive = sessionChatId === chatId.value;
    let draft, session;
    if (isActive) {
      draft = streamDraft;                       // public refs
    } else {
      session = sessions.get(sessionChatId);
      if (!session) return;                      // session dropped (done raced a delete)
      // Re-activated-without-stash landmine: draft === null means this
      // session IS the active one — its events route via the isActive
      // branch next tick. Dropping them here beats feeding a null draft
      // into the reducer.
      if (!session.draft) return;
      draft = session.draft;
    }
    if (!acceptEventSequence(sourceSession, event?.lastEventId)) return;
    if (eventType === 'content' || eventType === 'reasoning') {
      resetStallClockFor(sessionChatId, draft, true);
      const deltaText = eventType === 'content' ? payload?.content : payload?.reasoning;
      if (deltaText) queueTokenDelta(sessionChatId, eventType, deltaText);
      return;
    }
    // Any structural event flushes queued token deltas first so timestamps
    // and tool-call insertion offsets (`imageInsertAfter`) stay exact.
    flushPendingTokens(sessionChatId);
    if (eventType === 'cancelled') sourceSession.terminalHint = 'Cancelled';
    else if (eventType === 'error' || eventType === 'run_timeout') sourceSession.terminalHint = 'Failed';
    if (eventType === 'turn_complete' && payload) {
      const promptTokens = Number(payload.promptTokens ?? payload.prompt_tokens ?? 0);
      if (promptTokens > 0) {
        chatContextUsage.value = {
          ...chatContextUsage.value,
          [sessionChatId]: {
            promptTokens,
            cachedTokens: Number(payload.cachedTokens ?? payload.cached_tokens ?? 0),
            completionTokens: Number(payload.completionTokens ?? payload.completion_tokens ?? 0),
          },
        };
      }
    }
    resetStallClockFor(sessionChatId, draft, false);
    // Pure state machine (utils/stream.js) — the [DONE] marker routes to
    // transport teardown; every other event mutates THAT session's draft.
    const outcome = stream.handleStreamEvent(draft, eventType, raw, {
      submitProxyToolResult: questions.submitProxyToolResult,
    resolveShellApproval: questions.resolveShellApproval,
      // A write tool just finished → the file exists in project storage NOW.
      // Realtime panel refresh (the panel itself is collapsed-aware: it only
      // fetches when open; when closed it still learns the change via the
      // next open/refresh). Debounced — bash loops can complete many writes.
      onFileWritten: () => notifyWorkspaceChanged('tool-write'),
    });
    // Snapshot any question card the reducer just surfaced (sessionStorage
    // per requestId) — a reload mid-question rehydrates it instead of the
    // agent waiting out its timeout blind. Adds only NEW keys: no storage
    // write churn on steady events.
    questions.trackSentinels(sessionChatId);
    if (outcome === 'finalize') {
      return finalizeStreamFor(sessionChatId, session);
    }
  }
  const { artifactSaving, openArtifact, saveArtifactToWorkspace } = useArtifacts({
    previewFile,
    activeProject,
    error,
  });

  // ── User todos (two-way) ──
  // The agent writes todos via its tool; the USER can now add/complete their
  // own in the Tasks panel. Everything funnels through one saveTodos PUT —
  // the panel renders chat.todos, the PUT is the client-side source of truth,
  // and todo_updated SSE events reconcile (agent overwrites are respected).
  // ── Public file sharing (capability URLs) ──
  // The link lives on the CURRENT origin: the chat BFF forwards /api/pub/**
  // as-is, so /api/pub/files?t=… works for anyone without a session. The
  // scope follows the active project (same contract the file dock uses).
  async function shareFile(path, expiryDays) {
    const scopeValue = activeProject.value?.id ? 'project:' + activeProject.value.id : 'user';
    const r = await apiFetch(`/api/storage/share?scope=${encodeURIComponent(scopeValue)}`, {
      method: 'POST',
      body: { path, expiryDays: expiryDays ?? null },
    });
    // The API's absolute vanity URL (cloud-api.ajelix.com/v1/assets/…) —
    // cross-origin by design: link receivers hold no session on this app.
    const link = r.absoluteUrl;
    return { ...r, link };
  }
  async function unshareFile(path) {
    const scopeValue = activeProject.value?.id ? 'project:' + activeProject.value.id : 'user';
    return await apiFetch(`/api/storage/unshare?scope=${encodeURIComponent(scopeValue)}`, {
      method: 'POST',
      body: { path },
    });
  }

  const todosSaving = ref(false);
  async function saveTodos() {
    // No chat yet (fresh landing / after newChat)? Lazy-create one — the same
    // contract sendMessage follows. Otherwise the staged task would LOOK
    // saved while nothing was persisted (and vanish on the next chat load).
    if (!chatId.value) {
      try { chatId.value = await createChat(); }
      catch (e) {
        error.value = friendlyError(e, 'Could not create the chat. Please try again.');
        return;
      }
    }
    todosSaving.value = true;
    try {
      await apiFetch(`/api/chats/${chatId.value}/todos`, {
        method: 'PUT',
        body: { todos: todos.value.map(t => ({ id: t.id, content: t.content, status: t.status, priority: t.priority ?? 'medium' })) },
      });
      // The sidebar badge for OTHER rows reads the `/chats` snapshot, so a
      // manual toggle must refresh it too — otherwise the count the user just
      // changed stays stale everywhere but this chat's own badge.
      void loadChats();
    } catch (e) {
      if (!(e instanceof ApiUnauthorized)) error.value = 'Could not save tasks';
    } finally { todosSaving.value = false; }
  }
  function addTodo(text) {
    const content = (text || '').trim();
    if (!content) return false;
    // Dedupe is deliberate: the agent seeds todos from playbook steps and the
    // todo panel is agent-synced via todo_updated SSE — allowing same-text
    // duplicates would corrupt that sync (every duplicate a user adds would
    // vanish on the next todo_updated overwrite). Case-insensitive match.
    const dupe = todos.value.some(t => t.content.toLowerCase() === content.toLowerCase());
    if (dupe) return false;
    todos.value.push({ id: crypto.randomUUID(), content, status: 'pending', priority: 'medium', userAdded: true });
    saveTodos();
    return true;
  }
  function toggleTodo(id) {
    const t = todos.value.find(x => x.id === id);
    if (!t) return;
    // User flips pending ↔ completed; agent-owned in_progress items are left
    // alone (the run owns that state).
    if (t.status === 'pending') t.status = 'completed';
    else if (t.status === 'completed') t.status = 'pending';
    else return;
    saveTodos();
  }
  function removeTodo(id) {
    todos.value = todos.value.filter(x => x.id !== id);
    saveTodos();
  }

  // ── run-open/teardown hooks (sidebar running indicator) ──
  // openEventStream marks its chat running; done/cancel clears. The
  // loadHistory isActive flag covers the cross-tab / reopen-elsewhere case.
  function cancelStream({ serverCancel = true } = {}) {
    // Stop acts on the VIEWED chat (the composer's Stop is its affordance).
    // Background runs are stopped by opening their chat and stopping there.
    const target = chatId.value;
    // Stop must be server-enforced: flag the run (agent_runs.CancelRequested) so
    // the worker cancels the SDK run within ~700ms even if this tab dies next.
    // newChat/pure UI resets pass { serverCancel: false } and skip the POST.
    let cancelRequest = null;
    if (serverCancel && target) {
      // Stop = the run ends: drop the sidebar spinner immediately (the server
      // flips AgentRuns.State shortly after; loadChats reconciles).
      const runId = chatRuns.value[target]?.runId ?? sessions.get(target)?.runId ?? null;
      recordRun(target, runId, 'Cancelled');
      try {
        cancelRequest = fetch(`/api/agent/${target}/cancel`, { method: 'POST', keepalive: true })
          .catch(() => { /* stream teardown below still finalizes the UI */ });
      } catch { /* same — closing the stream is the guaranteed part */ }
    }
    const s = sessions.get(target);
    const cancelledRunId = chatRuns.value[target]?.runId ?? s?.runId ?? null;
    if (s) {
      if (cancelledRunId) s.finalizedRunId = cancelledRunId;
      else s.finalizedLegacy = true;
      s.needsReconnect = false;
      if (s.eventSource) { s.eventSource.close(); s.eventSource = null; }
    }
    finalizeStreamFor(target, s);
    // The backend acknowledges cancellation only after removing the run. Do
    // not start the queued follow-up during the teardown race; run-done is the
    // fallback if the request fails.
    if (serverCancel) {
      if (cancelRequest) void cancelRequest.then(() => drainQueue());
      else void drainQueue();
    }
  }
  // Finalize the ACTIVE session (public refs).
  // Finalize ANY session: the active one through the public refs, a
  // background one through its own refs — one code path, no state fork.
  function finalizeStreamFor(targetChatId, sessionOrNull) {
    flushPendingTokens(targetChatId);
    const isActive = targetChatId === chatId.value;
    // The active draft IS the public-refs draft; background sessions carry
    // their own draft + refs.
    const draft = isActive ? streamDraft : (sessionOrNull?.draft ?? null);
    if (!draft) return;
    const timer = isActive ? stallTimer : (sessionOrNull?.stallTimer ?? null);
    if (timer) clearTimeout(timer);
    if (isActive) stallTimer = null; else if (sessionOrNull) sessionOrNull.stallTimer = null;
    const ph = draft.currentPlaceholder.value;
    if (ph && ph.isStalled) ph.isStalled = false;
    stream.finalizePlaceholder(draft);
    // Commit semantics: for a BACKGROUND run the finalized rows are ALREADY
    // in the session's own refs (the draft mutated s.refs.* directly) — no
    // copy needed. For the ACTIVE run the public refs own the data, so the
    // session's refs go null (= "active, public owns").
    const s = sessions.get(targetChatId);
    if (s) {
      // Keep the session's refs meaningful in BOTH phases: for a background
      // run they already hold the finalized state (the draft mutated them
      // directly); for the active run the public refs own the final state,
      // so snapshot it back into s.refs (they previously held the stashed
      // pre-run state — stale after the run).
      if (isActive) {
        s.refs.messages.value = draft.messages.value;
        s.refs.currentPlaceholder.value = draft.currentPlaceholder.value;
        s.refs.streamContent.value = draft.streamContent.value;
        s.refs.streamReasoning.value = draft.streamReasoning.value;
        s.refs.error.value = draft.error.value;
        s.refs.todos.value = draft.todos.value;
      }
      s.isStreaming = false;
      s.draft = null;   // finalize detaches: next activate copies refs → public
      s.needsReconnect = false;
    }
    if (isActive) {
      isStreaming.value = false;
      stopAgentPolling();
      // Do NOT clear error here: the server contract sends `error` immediately
      // followed by `done` — a clear in the same flush eats the toast (the
      // failure would be silent). Only a NEW send clears the slot
      // (sendMessage does error.value = null before enqueue).
      clearBuffers();
    }
    // Run over → final workspace refresh signal. Catches bash-written files
    // (no per-write event carries a path) and any write racing the last
    // token. The panel's own debounce + fetched-cache make this cheap.
    notifyWorkspaceChanged('run-end');
  }

  // ── actions ──
  // One enqueue path for BOTH a fresh send and an edit-resend. The two
  // flows used to be ~80% copies of each other; every SSE/finalize invariant
  // had to be maintained twice and they DID drift (only one had the 401
  // teardown). Row construction stays with the callers (the shapes differ);
  // the transport + teardown contract lives here, once. Callers stash the
  // request fields on the row (`enqueueContent`/`enqueueParentId`/
  // `enqueueFiles`) — history.loadHistoryRows strips them before persist.
  async function enqueue(text, { row, agentName, steerAfter } = {}) {
    // Capture BEFORE any await: by completion time the user may have switched
    // away — both the no-chat first send AND an existing-chat send straddling
    // a switch. sendChatIdAtStart is the view at entry; the completion path
    // compares it to the CURRENT view to detect any switch (not just the
    // landing-view one, which can never observe a change by construction).
    const sendChatIdAtStart = chatId.value;
    // The agent-facing attachment note rides the WIRE content, never the row.
    // A files-only send has no text at all, so the note IS the content.
    const wireContent = row.agentFileNote
      ? (row.enqueueContent ? row.agentFileNote + '\n\n' + row.enqueueContent : row.agentFileNote)
      : row.enqueueContent;
    const body = {
      chatId: chatId.value,
      content: wireContent,
      // Send idempotency: the optimistic row's LOCAL uuid identifies the
      // logical send. A retried apiFetch (flaky network, BFF retry) carries
      // the SAME key → the server returns the existing run instead of
      // enqueueing a second one (unique (tenant, chat, clientRequestId)).
      clientRequestId: row.id,
      mode: runMode.value === 'plan' ? 'plan' : 'code',
      model: model.value,
      ...(row.enqueueParentId ? { parentMessageId: row.enqueueParentId } : {}),
      // Edit/versioning parity with the web client (agent.js _buildStreamRequest):
      // the wire carries the fork's version number so the SERVER row persists it
      // (CloudAgentRequest.Version → RunContext → AgentMessage.Version →
      // ChatMessageEntity.Version). The client walk classifies edit siblings by
      // `version != null` — a fork saved without the stamp reloads as an
      // appended continuation instead of a version slot.
      ...(row.enqueueVersion != null ? { version: row.enqueueVersion } : {}),
      files: row.enqueueFiles || [],
      ...(reasoningEffort.value ? { reasoningEffort: reasoningEffort.value } : {}),
      ...(steerAfter ? { steerAfter: true } : {}),
    };
    try {
      let resp; try {
        resp = await apiFetch(`/api/agent/${agentName}/messages`, { method: 'POST', body });
      } catch (e) {
        if (e instanceof ApiUnauthorized) {
          // redirecting to login — but the UI must not keep a phantom
          // 'Working…' row while the top-level navigation is in flight
          // (or is blocked by a popup blocker). Full teardown, same as below.
          // Route through finalizePlaceholder: it drops an EMPTY placeholder
          // (nothing streamed yet — always true pre-Response) instead of a
          // manual null, so the terminal helper owns every placeholder
          // transition and the bypass paths can't leak buffers later.
          finalisePlaceholder();
          isStreaming.value = false;
          clearBuffers();
          return false;   // not sent — the caller must not consume its input
        }
        throw e;
      }
      // VIEW-HIJACK GUARD: if the user switched to another chat while the
      // enqueue POST was in flight, do NOT repoint the view or open the
      // stream against the switched-away draft — stash the send's in-flight
      // state as the target chat's background session and let it finalize
      // there (reopening the chat shows the completed run).
      // Covers BOTH races: (a) first-send-from-landing (created a chat,
      // then the user opened another) and (b) existing-chat send whose POST
      // straddles a switch — capture the originating id at enqueue ENTRY
      // (sendChatIdAtStart) so any later view change is detected, not just
      // the no-chat one (which can never observe a switch by construction).
      // A normal send that the API read as a STEER means the previous run's row
      // had not been deleted yet. No run started, so this must report failure:
      // the FIFO retries instead of silently dropping the message.
      if (pick(resp || {}, 'status') === 'steered') {
        finalisePlaceholder();
        isStreaming.value = false;
        clearBuffers();
        messages.value = messages.value.filter(m => m !== row);
        return false;
      }
      const serverChatId = pick(resp || {}, 'chatId') || chatId.value;
      const runId = pick(resp || {}, 'runId') || pick(resp || {}, 'jobId');
      if (serverChatId) recordRun(serverChatId, runId ?? null, 'Running');
      const switchedAway = chatId.value !== null && chatId.value !== serverChatId
        && chatId.value !== sendChatIdAtStart;
      if (serverChatId && !switchedAway) {
        if (serverChatId !== chatId.value) chatId.value = serverChatId;
        openEventStream(serverChatId, runId);
      } else if (switchedAway) {
        // The optimistic row + placeholder live in the PUBLIC refs, which
        // the switch already rebound to the NEW chat's arrays — capturing
        // them into the send's session would let the background draft
        // mutate the VISIBLE chat's messages. The optimistic row is
        // transient anyway: chat A renders it from SERVER truth when
        // reopened (the user message was persisted by the enqueue).
        const bg = createSession(serverChatId);   // refs already empty; draft next
        bg.isStreaming = true;
        bg.draft = buildDraft(ref(serverChatId), bg.refs.messages, bg.refs.currentPlaceholder,
          bg.refs.streamContent, bg.refs.streamReasoning, bg.refs.error, bg.refs.todos);
        sessions.set(serverChatId, bg);
        openEventStream(serverChatId, runId);
        // The RUN is background now — the VIEW (the chat the user switched
        // to) is not streaming.
        isStreaming.value = false;
      }
    } catch (e) {
      error.value = friendlyError(e, 'Send failed — please try again.');
      finalisePlaceholder();   // drops the empty placeholder — one terminal path
      isStreaming.value = false;
      clearBuffers();
      throw e;
    }
    return true;   // accepted: the run exists server-side
  }

  /**
   * Graceful steering: queue the text, then ask the CURRENT run to finish at
   * its next safe loop boundary. `done` drains exactly ONE queued item through
   * sendMessage, which creates the durable user row and the next normal run.
   * No user row is appended here — strict user/agent alternation is preserved.
   */
  async function steer(text) {
    const t = (text || '').trim();
    if (!t) return null;
    const item = queueFollowUp(t);
    if (!item) {
      error.value = `You can queue up to ${MAX_QUEUED} messages.`;
      return null;
    }
    try {
      const resp = await apiFetch(`/api/agent/${activeAgent.value?.key || 'general-agent'}/messages`, {
        method: 'POST',
        body: {
          chatId: chatId.value,
          content: t,
          model: model.value,
          mode: activeAgent.value?.key,
          clientRequestId: item.id,
          // Declare the intent: the server must not GUESS "steer" from a live
          // run, because the finished run's row outlives the run by a moment
          // and a follow-up send would be misread as another steer.
          steer: true,
        },
      });
      const started = resp?.status !== 'steered';
      if (started) {
        // The run had already ended, so the API accepted this as an ordinary
        // new run instead of a steer. Attach to it and drop the chip.
        removeQueued(item.id);
        const id = resp?.chatId || chatId.value;
        if (id) await loadHistory(id, undefined, { clearQueue: false });
      }
      return { ...item, started };
    } catch (e) {
      removeQueued(item.id);
      error.value = friendlyError(e);
      return null;
    }
  }

  async function sendMessage(text, opts = {}) {
    // EDIT-RESEND: forks a branch from the edited
    // message instead of appending a new top-level message.
    if (opts.editOf) return sendEdit(text, opts.editOf, opts.staged);
    // Guard ORDER — and the invariant must hold THROUGH every await below:
    // isStreaming flips synchronously FIRST, so a second send racing through
    // the takeForSend await window hits the guard instead of double-enqueueing
    // (the previous layout had a real await gap between check and set — the
    // comment claimed otherwise; only the composer's local flag masked it).
    // The early-return paths below reset it.
    // `false` = nothing was sent (busy, or nothing to send), so the caller must
    // NOT treat the input as consumed. The FIFO drain depends on this: a silent
    // early return used to be indistinguishable from success and ate the
    // message outright.
    if (isStreaming.value) return false;
    isStreaming.value = true;
    startAgentPolling();
    const staged = opts.staged ?? await attachments.takeForSend();
    const hasText = !!text?.trim();
    if (!hasText && staged.length === 0) {
      isStreaming.value = false;
      return false;
    }
    error.value = null;
    const parts = [];
    if (hasText) parts.push({ type: 'text', text: text.trim() });
    const pathNotes = [];
    for (const f of staged) {
      if (f.data) {
        // image: inline base64 (vision)
        parts.push({ type: 'image_url', image_url: { url: 'data:' + f.contentType + ';base64,' + f.data } });
      } else if (f.storagePath) {
        // file: uploaded to project storage — tell the agent where it lives so
        // it reads on demand via its tools.
        //
        // RELATIVE, because every file tool resolves against the project root.
        // `/mnt/workspace/` is a container mount that does not exist on a local
        // machine; advertising it taught the model to prefix paths that the
        // tools then had to silently strip.
        pathNotes.push(`${f.storagePath} (${f.filename})`);
      }
    }
    // The agent needs the storage paths; the USER must not see them.
    //
    // These used to be pushed into `parts` as a text part — and the row renders
    // every text part, so the user's own bubble read
    //   "[Attached files — read them with your file tools]
    //    /mnt/workspace/chat-attachments/doc…pdf (doc…pdf)"
    // i.e. internal sandbox paths plus an instruction to the model, in the
    // transcript.
    //
    // `content` is now DISPLAY ONLY. The paths are attached to the row as a
    // separate field and prepended to the WIRE content at enqueue time, so the
    // agent still gets them and the bubble never shows them.
    // Branch retirement: the send NAMES its reply target explicitly — the
    // visible tip row per walkTipRow (selection chain applied), the same
    // helper the portal uses. The server no longer derives the tip from
    // any branch axis.
    // TWO id spaces, one tip: the LIVE walk (walkDisplay continuationsOf)
    // keys parentMessageId against row .id — the tip's LOCAL id. Only the
    // WIRE (enqueueParentId → CloudAgentRequest.ParentMessageId → the SDK
    // save) must carry the persisted SERVER id, so the reloaded tree links
    // identically. Conflating them (the regression behind issue 6) parented
    // the live row to 'srv-…' while the slot root lived under its local
    // uuid — the walk never emitted the follow-up turn (user row AND its
    // finalized reply invisible until a reload re-normalized the ids).
    const tipRow = history.walkTipRow(messages.value, selectedVersions.value);
    const sendReplyTo = tipRow ? persistedMessageId(tipRow) : null;
    const userMessage = {
      id: opts.clientRequestId || crypto.randomUUID(),
      role: 'user',
      ...(parts.length ? { content: parts } : { content: text }),
      // Agent-facing only — prepended to the wire `content` in enqueue().
      // Never part of `content`, so MessageRow/WsSidebar (which read text
      // parts) cannot render it.
      agentFileNote: pathNotes.length
        ? '[Attached files — read them with your file tools]\n' + pathNotes.join('\n')
        : null,
      createdAt: Date.now(),
      version: null,
      parentMessageId: tipRow ? tipRow.id : null,
      model: model.value,
      files: staged.filter(f => f.storagePath).map(f => ({
        filename: f.filename,
        storagePath: f.storagePath,
      })),
      enqueueContent: text,
      enqueueParentId: sendReplyTo,
      enqueueVersion: null,
      enqueueFiles: staged.filter(f => f.data).map(f => ({ filename: f.filename, data: f.data, contentType: f.contentType })),
    };
    messages.value.push(userMessage);

    // Cloud API contract: chats must exist before enqueue — create on demand.
    try {
      if (!chatId.value) chatId.value = await createChat();
    } catch (e) {
      error.value = friendlyError(e, 'Could not create the chat. Please try again.');
      isStreaming.value = false;
      currentPlaceholder.value = null;
      clearBuffers();   // same teardown as every other abort path — the
                        // missing copy here was the audit's inconsistency find
      // Remove the optimistic row by IDENTITY, not blind pop(): for an
      // edit-resend the last row is the branch TIP and a selectVersion slot
      // may already point at it — popping it strands the parent slot on a
      // nonexistent id (blank fork). The send didn't happen; the selection
      // it created must not survive either.
      messages.value = messages.value.filter(m => m !== userMessage);
      return false;   // no chat, no run — the input was not consumed
    }

    startStreamPlaceholder(userMessage);
    const agentName = opts.agentName || activeAgent.value || DEFAULT_AGENT_KEY;
    try {
      return await enqueue(text, { row: userMessage, agentName, steerAfter: opts.steerAfter });
    } catch {
      // enqueue already surfaced the error + tore down stream state; the
      // rethrow is only for fork-owning callers (sendEdit rolls back its
      // optimistic branch). The plain path keeps the optimistic row — it
      // becomes the visible "message sent but failed" bubble the user can retry from.
      // `false` tells the FIFO drain to KEEP the queued item rather than
      // treating a failed send as delivered.
      return false;
    }
  }

  // Edit resend: the new user row = TIP of a new branch (parentMessageId
  // points at the ORIGINAL user message; version = next).
  async function sendEdit(text, originalMsg, staged = []) {
    if (isStreaming.value || (!text?.trim() && staged.length === 0)) return;
    error.value = null;
    // Relative, like the send path: file tools resolve against the project root.
    const pathNotes = staged.filter(f => f.storagePath)
      .map(f => `${f.storagePath} (${f.filename})`);
    const agentFileNote = pathNotes.length
      ? '[Attached files — read them with your file tools]\n' + pathNotes.join('\n')
      : null;
    // Tree model: the edit is a new CHILD of the message the user edited.
    // The conversation passes the selected version clone tagged with
    // displayOf (the slot root id); fork from the ROOT, not the clone (a
    // nested fork would be invisible to the slot's arrows).
    const slotRootId = originalMsg.displayOf || originalMsg.id;
    const slotRoot = messages.value.find(m => m.id === slotRootId) || originalMsg;
    // web parity (agent.js startEdit/saveEdit): the edit row carries an
    // INCREMENTED version number — the walk classifies edit siblings by
    // `version != null` (history.js walkDisplay), so a fork without the
    // stamp renders as an appended continuation (both turns visible, arrows
    // swap only the slot text). Numbering follows the DISPLAYED version
    // (currentVersion.version + 1; original = version 1), web exact.
    const displayed = history.currentVersion(messages.value, selectedVersions.value, slotRoot);
    const nextVersion = (displayed?.version ?? 0) + 1;
    const contentParts = [];
    if (text.trim()) contentParts.push({ type: 'text', text: text.trim() });
    for (const f of staged.filter(f => f.data)) {
      contentParts.push({ type: 'image_url', image_url: { url: 'data:' + f.contentType + ';base64,' + f.data } });
    }
    const editRow = {
      id: crypto.randomUUID(),
      role: 'user',
      content: staged.filter(f => f.data).length ? contentParts : text.trim(),
      parentMessageId: slotRoot.id,
      createdAt: Date.now(),
      version: nextVersion,
      files: staged.filter(f => f.storagePath).map(f => ({
        filename: f.filename,
        storagePath: f.storagePath,
      })),
      agentFileNote,
      enqueueContent: text.trim(),
      enqueueParentId: persistedMessageId(slotRoot),
      enqueueVersion: nextVersion,
      enqueueFiles: staged.filter(f => f.data).map(f => ({
        filename: f.filename,
        data: f.data,
        contentType: f.contentType,
      })),
    };
    messages.value.push(editRow);
    selectVersion(persistedMessageId(slotRoot), editRow.id);   // persisted-id key — survives reload
    isStreaming.value = true;
    startAgentPolling();
    startStreamPlaceholder(editRow);

    try {
      return await enqueue(text, { row: editRow, agentName: activeAgent.value || DEFAULT_AGENT_KEY });
    } catch (e) {
      // Enqueue failure (network/API): roll back the optimistic fork — the
      // edit row AND its selection. Leaving them strands a version-arrow slot
      // pointing at a branch with no run (blank fork until reload).
      messages.value = messages.value.filter(m => m !== editRow);
      const list = versionsOf(slotRoot.id);
      const fallback = list[0];
      if (fallback) selectVersion(persistedMessageId(slotRoot), fallback.id); else delete selectedVersions.value[persistedMessageId(slotRoot)];
      isStreaming.value = false;
      finalisePlaceholder();   // drops the empty placeholder — one terminal path
      error.value = friendlyError(e, 'Send failed — please try again.');
    }
  }

  // Stall watchdog: providers can buffer reasoning silently for
  // tens of seconds; if NO SSE activity for 12s, the live row shows 'Still
  // working…' instead of looking frozen. ANY event resets the clock.
  //
  // NOT while a tool is executing: a build, a test run or `wait_for_jobs`
  // legitimately emits nothing for minutes, and "model is taking a moment" was
  // then a lie that blamed the model for work the harness was doing.
  // Per-session stall clocks: each running chat has its own timer; the
  // active one lives on the store (resetStallClock), background ones on the
  // session (resetStallClockFor with a session draft).
  const hasRunningTool = (ph) => !!ph?.tools?.some(t => t.status === 'executing');
  let stallTimer = null;
  let lastStallResetAt = 0;
  function resetStallClock(throttled = false) {
    if (!activeEventSource()) { clearTimeout(stallTimer); stallTimer = null; return; }
    const now = Date.now();
    if (throttled && stallTimer && now - lastStallResetAt < 1000) return;
    lastStallResetAt = now;
    clearTimeout(stallTimer);
    if (!currentPlaceholder.value) return;
    if (currentPlaceholder.value.isStalled) currentPlaceholder.value.isStalled = false;
    stallTimer = setTimeout(() => {
      const ph = currentPlaceholder.value;
      if (ph && isStreaming.value && !hasRunningTool(ph)) ph.isStalled = true;
    }, 12000);
  }
  function resetStallClockFor(sessionChatId, draft, throttled = false) {
    const s = sessions.get(sessionChatId);
    const isOwnActive = sessionChatId === chatId.value;
    if (!isOwnActive) {
      // background session: its own timer
      if (s) {
        const now = Date.now();
        if (throttled && s.stallTimer && now - (s.lastStallResetAt || 0) < 1000) return;
        s.lastStallResetAt = now;
        if (s.stallTimer) clearTimeout(s.stallTimer);
        const ph = draft.currentPlaceholder.value;
        if (ph && ph.isStalled) ph.isStalled = false;
        if (ph) s.stallTimer = setTimeout(() => {
          const p2 = draft.currentPlaceholder.value;
          if (p2 && p2.isStreaming && !hasRunningTool(p2)) p2.isStalled = true;
        }, 12000);
      }
      return;
    }
    resetStallClock(throttled);
  }

  // The ACTIVE chat's EventSource (transport bookkeeping for the stall
  // clock + cancel-path teardown). Background sessions keep theirs on the
  // session record — parallel runs, one connection each.
  /**
   * Reattach streams that died while the app was idle or offline.
   *
   * `needsReconnect` was set on transport failure and then NEVER READ — the
   * "resume" path was dead code. Coming back to the app after a token expired
   * therefore left the chat stuck: the run was still alive server-side, the
   * view showed an error, and only a full app reload recovered it.
   *
   * This is called on focus and on visibility change, so returning to the app
   * resumes the run in place. Nothing reloads.
   */
  function resumeDeadStreams() {
    let resumed = false;
    for (const [id, session] of sessions) {
      if (!session?.needsReconnect || session.eventSource) continue;
      const state = chatRuns.value[id]?.state;
      // Only a run that is still Running has anything to reattach to; a
      // terminal snapshot needs a history refresh, not a stream.
      if (state && state !== 'Running') { session.needsReconnect = false; continue; }
      session.needsReconnect = false;
      openEventStream(id, session.runId ?? (chatRuns.value[id]?.runId ?? null));
      resumed = true;
    }
    // The ACTIVE chat also refreshes its history so any rows that landed while
    // the socket was closed appear without a reload.
    if (resumed && chatId.value) {
      void loadHistory(chatId.value, activeTopic.value, { clearQueue: false });
    }
    return resumed;
  }

  /**
   * Attach to a run this window did not start.
   *
   * The backend can begin a turn on its own: a background job finishes and
   * wakes the chat. Nothing here asked for it, so no stream was opened and the
   * transcript sat still until a reload. The transport reports any run-event
   * that no stream claimed; that is the signal to attach.
   */
  function adoptUnclaimedRun(payload) {
    const target = payload?.chatId;
    const runId = payload?.runId;
    if (!target || !runId) return;
    if (payload?.event === 'done') return;
    const session = sessions.get(target);
    if (session && sameRun(session.finalizedRunId, runId)) return;
    const existing = chatRuns.value[target];
    if (existing && sameRun(existing.runId, runId) && TERMINAL_RUN_STATES.has(existing.state)) return;
    const source = session?.eventSource;
    if (source && sameRun(source.ajRunId, runId)) return;
    recordRun(target, runId, 'Running');
    openEventStream(target, runId);
    if (target === chatId.value) {
      // `isStreaming` is the flag the composer reads: it decides Stop-vs-Send
      // and the "agent is working" state. Recording the run and opening the
      // stream is not enough — without this the transcript filled in while the
      // composer still offered Send and no Stop button existed, so a run the
      // user could see working could not be cancelled.
      isStreaming.value = true;
      // The run is already emitting; pull the rows it has written so the
      // first paint shows the wake message instead of an empty gap.
      void loadHistory(target, activeTopic.value, { clearQueue: false });
    }
  }

  /**
   * Reconcile a terminal run outcome against any dangling stream/session state
   * for that chat. Safe to call when no EventSource is attached or when the
   * run already finalized.
   */
  function settleTerminalRun(target, runId, state, { closeSource = false } = {}) {
    if (!target) return;
    const terminalState = TERMINAL_RUN_STATES.has(state) ? state : 'Completed';
    recordRun(target, runId ?? null, terminalState);
    const s = sessions.get(target);
    const matchesRun = !runId || !s?.runId || sameRun(s.runId, runId);
    if (s && matchesRun) {
      if (closeSource) {
        if (runId) s.finalizedRunId = runId;
        else s.finalizedLegacy = true;
        if (s.eventSource) {
          s.eventSource.close();
          s.eventSource = null;
        }
      }
      s.needsReconnect = false;
      if (s.isStreaming || (target === chatId.value && isStreaming.value)) {
        finalizeStreamFor(target, s);
        s.isStreaming = false;
      }
    } else if (!s && target === chatId.value && isStreaming.value) {
      finalizeStreamFor(target, null);
    }
  }

  function settleUnclaimedRunDone(payload) {
    const target = payload?.chatId;
    if (!target) return;
    const runId = payload?.runId ?? null;
    const current = chatRuns.value[target];
    if (current?.runId && runId && !sameRun(current.runId, runId)) return;
    settleTerminalRun(target, runId, payload?.state, { closeSource: true });
    if (target === chatId.value && queuedMessages.value.length && !isStreaming.value) {
      void drainQueue();
    }
  }

  function installResumeWatchers() {
    if (typeof window === 'undefined') return;
    window.addEventListener('ajelix:unclaimed-run', (event) => adoptUnclaimedRun(event.detail));
    window.addEventListener('ajelix:run-done', (event) => settleUnclaimedRunDone(event.detail));
    // A generated title arrives after the run is over, so it cannot ride the
    // run's stream. Apply it to the open chat and the sidebar row in one place.
    window.addEventListener('ajelix:chat-topic', (event) => {
      const { chatId: id, topic } = event.detail || {};
      if (!id || !topic) return;
      const entry = chats.value.find(c => (c.id || c.Id) === id);
      if (entry) {
        const key = entry.topic !== undefined ? 'topic' : 'Topic';
        entry[key] = topic;
      }
      if (id === chatId.value) activeTopic.value = topic;
    });
    const resume = () => { void resumeDeadStreams(); };
    window.addEventListener('focus', resume);
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'visible') resume();
    });
  }

  function activeEventSource() {
    const s = sessions.get(chatId.value);
    return s?.eventSource || null;
  }

  function openEventStream(chatIdForStream, runId) {
    // One source per chat. A manual reconnect retains both run identity and
    // the replay cursor; a different run starts a fresh cursor.
    const session = sessions.get(chatIdForStream) || createSession(chatIdForStream);
    sessions.set(chatIdForStream, session);
    const currentRun = chatRuns.value[chatIdForStream];
    const requestedRunId = runId ?? (currentRun ? currentRun.runId : session.runId) ?? null;
    const newIdentity = !sameRun(requestedRunId, session.runId);
    if (newIdentity || (requestedRunId == null && session.finalizedLegacy
      && chatRuns.value[chatIdForStream]?.state === 'Running')) {
      session.lastEventId = null;
      session.terminalHint = null;
      session.finalizedRunId = null;
      session.finalizedLegacy = false;
    }
    session.runId = requestedRunId;
    if (requestedRunId != null || !chatRuns.value[chatIdForStream]) {
      recordRun(chatIdForStream, requestedRunId, 'Running');
    }
    if (session.eventSource) session.eventSource.close();
    const query = new URLSearchParams({ t: String(Date.now()) });
    if (session.lastEventId) query.set('after', session.lastEventId);
    if (session.runId) query.set('runId', String(session.runId));
    const src = new EventSource(`/api/agent/${chatIdForStream}/stream?${query}`);
    src.ajRunId = session.runId;
    session.eventSource = src;
    session.isStreaming = true;
    if (chatIdForStream === chatId.value) {
      isStreaming.value = true;
    }
    // Run-identity hygiene: drop PENDING delta slots from any previous run
    // (a chat switch mid-compose can leave them on the new placeholder) —
    // a replayed tool_executing from the OLD run must never mutate THIS
    // run's tool cards.
    if (currentPlaceholder.value?.tools?.length && chatIdForStream === chatId.value) {
      currentPlaceholder.value.tools = currentPlaceholder.value.tools.filter(t => t.status !== 'pending');
    }
    // RunEvents.cs contract — ALL event types the agent may emit (adding names
    // here is required when a new run event lands; the switch tolerates extras).
    for (const ev of ['user_message','content','reasoning','message_start','message_complete','tool_executing','tool_complete','tool_call_delta','tool_request','turn_complete','loop_complete','retrying','agent_handoff','topic','todo_updated','playbooks_changed','knowledgebases_changed','error','cancelled','run_timeout','stream_reset','heartbeat']) {
      src.addEventListener(ev, (e) => handleSSEEventFor(chatIdForStream, ev, e.data, src, e));
    }
    // done: THIS session's terminal — close only its source; a BACKGROUND
    // session finalizes into its own rows (its messages array lives in the
    // session), so reopening that chat later shows the completed reply.
    src.addEventListener('done', (e) => {
      const s2 = sessions.get(chatIdForStream);
      if (!s2 || s2.eventSource !== src) return;
      const payload = parseEventPayload(e.data);
      const payloadRunId = pick(payload, 'runId');
      const terminalRunId = payloadRunId || s2.runId || null;
      const currentRunId = chatRuns.value[chatIdForStream]?.runId;
      if ((payloadRunId && s2.runId && !sameRun(payloadRunId, s2.runId))
        || (currentRunId && terminalRunId && !sameRun(currentRunId, terminalRunId))) return;
      if (!acceptEventSequence(s2, e.lastEventId || pick(payload, 'sequence'))) return;
      if (terminalRunId ? s2.finalizedRunId && sameRun(s2.finalizedRunId, terminalRunId) : s2.finalizedLegacy) return;
      const wireState = pick(payload, 'state');
      const state = TERMINAL_RUN_STATES.has(wireState) ? wireState : (s2.terminalHint || 'Completed');
      recordRun(chatIdForStream, terminalRunId, state);
      if (terminalRunId) s2.finalizedRunId = terminalRunId;
      else s2.finalizedLegacy = true;
      src.close();
      if (s2.eventSource === src) s2.eventSource = null;
      finalizeStreamFor(chatIdForStream, s2);
      // The run stopped (possibly because a steer flag was raised). Send the
      // next queued message through the ORDINARY send path — the exact same
      // call a manual send makes — so there is one delivery path and nothing to
      // duplicate. FIFO: each queued message becomes its own run.
      if (chatIdForStream === chatId.value && queuedMessages.value.length) {
        void drainQueue();
      }
      // The run may have closed (or left open) tasks. Other rows' badges read
      // the `/chats` snapshot, which nothing refreshed after a run — so a chat's
      // badge could disagree with its own panel for the rest of the tab's life.
      // One refetch per finished run keeps the snapshot honest; the viewed chat
      // reads live state regardless.
      void loadChats();
    });
    // EventSource reconnects natively on network blips (readyState CONNECTING),
    // but a non-200 response (401 stale session, 5xx upstream) FAILS the
    // connection permanently — readyState CLOSED, no native retry, single
    // onerror. So the CLOSED branch must probe immediately; the 4-strike
    // backoff below only governs transient blips.
    // Auth expiry redirects to login via apiFetch's 401 contract.
    let errStreak = 0;
    src.onerror = async () => {
      if (sessions.get(chatIdForStream)?.eventSource !== src) return;
      const isActive = chatIdForStream === chatId.value;
      const stillStreaming = isActive ? isStreaming.value : (sessions.get(chatIdForStream)?.isStreaming ?? false);
      if (!stillStreaming) {
        src.close();
        const current = sessions.get(chatIdForStream);
        if (current?.eventSource === src) current.eventSource = null;
        return;
      }
      errStreak++;
      const detach = () => {
        src.close();
        const s2 = sessions.get(chatIdForStream);
        if (s2?.eventSource === src) s2.eventSource = null;
        // Failed (non-200) sources fail PERMANENTLY — EventSource does not
        // auto-retry. Mark the session reconnect-due; its loadHistory (now or
        // when the user returns to it) reattaches via the run snapshot path.
        if (s2) s2.needsReconnect = true;
      };
      if (src.readyState === EventSource.CLOSED || errStreak >= 4) {
        // CLOSED = permanent failure (non-200); errStreak>=4 = back off hard.
        // Both recover identically: detach, surface, probe auth, resume.
        detach();
        // Transport failure is not a run outcome. Keep the Running record;
        // the run-scoped history snapshot reconciles it on reconnect.
        if (isActive) {
          isStreaming.value = false;
          finalisePlaceholder();
          error.value = 'Connection lost — the run continues server-side. Reconnecting…';
        }
        try {
          // cheap auth probe: /api/me is cookie-authed and BFF-local (no
          // upstream call). 401 → the redirect-to-login happens inside
          // apiFetch; 200 → it's a real outage, attempt resume.
          // Re-check the chat AFTER the probe: the user may have switched
          // during the await — recovering into the NEW chat under the OLD
          // chat's error banner was the stale-guard miss.
          await apiFetch('/api/me');
          if (isActive && chatIdForStream === chatId.value && !isStreaming.value && chatId.value
            && !sessions.get(chatIdForStream)?.eventSource) {
            await loadHistory(chatId.value, activeTopic.value, { clearQueue: false });
          }
        } catch { /* 401 already redirected; outage → user can resend */ }
        return;
      }
    };
    src.onopen = () => { errStreak = 0; };
  }


  // ── meta selections (project, agent) via the shared persist primitive ──
  // Restored by loadProjects/loadAgents when their lists land; falling back
  // to default/first when the stored id no longer exists.
  const meta = persisted('aj.meta', { projectId: null, agentKey: null });


  // True once /api/projects has answered for the CURRENT workspace. Lets
  // loadChats tell "no project chosen yet" apart from "this workspace has no
  // projects" — the two states are indistinguishable from projectId alone.
  const projectsLoaded = ref(false);
  // Home directory, for shortening project paths in the sidebar (~/code/repo).
  const homeDir = ref('');

  // Set by loadProjects from the bootstrap payload; consumed once the chat list
  // has loaded, so the app reopens the chat the user was last in (which also
  // hydrates its branch shard).
  let pendingRestoreChatId = null;

  async function loadProjects() {
    try {
      const prevActiveId = activeProject.value?.id ?? null;
      const [projectRows, bootstrap] = await Promise.all([
        apiFetch('/api/projects'),
        apiFetch('/api/bootstrap').catch(() => null),
      ]);
      projects.value = projectRows;
      if (bootstrap?.homeDir) homeDir.value = bootstrap.homeDir;
      // The backend persists which chat was open (`active_chat_id`) and returns
      // it here. It was read and DISCARDED, so a reload always landed on the
      // landing view: chatId stayed null, the branch shard was never hydrated
      // (`restoreSelectedVersions` only runs from loadHistory), and the user's
      // version picks appeared to reset even though localStorage still held
      // them. Reopening the last chat fixes both.
      if (bootstrap?.activeChat?.id) {
        pendingRestoreChatId = bootstrap.activeChat.id;
      }
      if (!projects.value) throw 0;
      const saved = meta.value.projectId;
      const backendActiveId = bootstrap?.activeProject?.id;
      const chosen = (backendActiveId && projects.value.find(p => p.id === backendActiveId))
        || (prevActiveId && projects.value.find(p => p.id === prevActiveId))
        || (saved && projects.value.find(p => p.id === saved))
        || projects.value.find(p => p.isDefault)
        || projects.value[0] || null;
      activeProject.value = chosen;
      projectsLoaded.value = true;
      if (chosen) {
        projectId.value = chosen.id;
      } else {
        // This workspace has no projects. Projects are workspace-scoped, so a
        // persisted project id from ANOTHER workspace must not survive: the
        // boot prefetch (below) may have already fetched that project's chats,
        // and leaving projectId null made the stale-guard accept them — the
        // user saw the shared workspace's conversations while sitting in an
        // empty private workspace (found live 2026-10-21).
        projectId.value = null;
        chats.value = [];
        chatsError.value = '';
      }
    } catch { /* offline-safe */ }
  }

  async function loadAgents() {
    try {
      const defs = await apiFetch('/api/agent-definitions/me');
      if (!defs) { agents.value = []; return; }
      // Full definitions (tools included) drive the panel attach controls:
      // activeAgentTools = the active agent's token set (mcp:*, kb:*),
      // null while unknown. Kept on the agent row, not a separate fetch —
      // the list endpoint already returns ToolsCsv as `tools`.
      agents.value = (defs || []).map(d => ({ key: d.key, name: d.name || d.displayName, model: d.model || null, tools: Array.isArray(d.tools) ? d.tools : null }));
      // Restore the persisted agent selection; otherwise prefer the platform's
      // default agent, then the first available one (an empty selection fails
      // every send). 'general-agent' is the single default now — the provisioner
      // copies it into every new org and there is no second internal agent.
      const savedAgent = meta.value.agentKey;
      const found = savedAgent ? agents.value.find(x => x.key === savedAgent) : null;
      const preferred = agents.value.find(x => x.key === DEFAULT_AGENT_KEY);
      const chosen = found || preferred || agents.value[0] || null;
      if (chosen) {
        activeAgent.value = chosen.key;
        if (!modelOverride.value) {
          const next = defaultModelForActiveAgent();
          if (next) model.value = next;
        }
      }
    } catch { agents.value = []; }
  }

  /**
   * Align `activeProject` / `projectId` with a target project id without
   * tearing down the active chat view. Used when opening or creating a chat
   * in a different project so the Workspace panel, Changes panel, attachment
   * scope, and backend active project all follow the viewed conversation.
   */
  function syncActiveProject(targetProjectId) {
    if (!targetProjectId || activeProject.value?.id === targetProjectId) return;
    const match = projects.value.find(p => (p.id || p.Id) === targetProjectId);
    if (!match) return;
    activeProject.value = match;
    projectId.value = match.id ?? match.Id ?? targetProjectId;
    meta.value.projectId = projectId.value;
    if (match.path) {
      void apiFetch('/api/projects/open', { method: 'POST', body: { path: match.path } }).catch(() => {});
    }
  }

  function switchProject(p) {
    // Unsent attachments are view-local; durable text queues remain owned by
    // their original chats and resume when those chats are reopened.
    activateQueueFor(null);
    attachments.discardAll();
    activeProject.value = p;
    projectId.value = p?.id ?? null;
    meta.value.projectId = p?.id ?? null;
    if (p?.path) void apiFetch('/api/projects/open', { method: 'POST', body: { path: p.path } }).catch(() => {});
    // Leave any open chat: stash it (a running run keeps streaming in its
    // session — switching projects is a view change, not a teardown).
    if (chatId.value) stashActiveSession(chatId.value);
    chatId.value = null;
    messages.value = [];
    currentPlaceholder.value = null;
    streamContent.value = '';
    streamReasoning.value = '';
    isStreaming.value = false;
    loadChats();
  }

  function switchAgent(a) {
    if (isStreaming.value) return;
    activeAgent.value = a ? a.key : null;
    meta.value.agentKey = activeAgent.value || '';   // reload restores the exact context
    if (a && a.key) {
      const idx = agents.value.findIndex(x => x.key === a.key);
      const entry = {
        key: a.key,
        name: a.name || a.displayName || a.key,
        model: a.model || null,
        tools: Array.isArray(a.tools) ? a.tools : (idx >= 0 ? agents.value[idx].tools : null),
      };
      if (idx >= 0) agents.value[idx] = entry;
      else agents.value.push(entry);
    }
    setModelOverride(null);
  }

  // Active agent's tool-token set (Set<string>), or null when no agent is
  // active / its tools are unknown (agent list not yet loaded). Panels use
  // this to render attach state; every mutation goes through attachTool so
  // the set, the server and the agent row stay one truth.
  const activeAgentTools = computed(() => {
    const a = agents.value.find(x => x.key === activeAgent.value);
    return a ? (a.tools ? new Set(a.tools) : null) : null;
  });

  /// Attach/detach one tool token on the ACTIVE agent (PATCH
  /// /agent-definitions/me/{key}/tools). Returns the server's new token
  /// list on success; throws ApiError on failure. Local row is patched
  /// optimistically and reconciled from the response.
  async function attachTool(token, attach) {
    const key = activeAgent.value;
    if (!key) throw new Error('No agent is active — select an agent first.');
    const row = agents.value.find(x => x.key === key);
    if (!row) throw new Error('Agent not found.');
    // optimistic flip; rolled back on failure by the caller re-reading state
    if (Array.isArray(row.tools)) {
      const set = new Set(row.tools);
      if (attach) set.add(token); else set.delete(token);
      row.tools = [...set];
    }
    try {
      const r = await apiFetch(`/api/agent-definitions/me/${encodeURIComponent(key)}/tools`, {
        method: 'PATCH', body: { token, attach },
      });
      row.tools = Array.isArray(r?.tools) ? r.tools : row.tools;
      return r?.tools ?? null;
    } catch (e) {
      // revert optimistic state by refetching the truth
      loadAgents().catch(() => {});
      throw e;
    }
  }

  async function loadModelCatalog() {
    try {
      const providers = await apiFetch('/api/llm/providers');
      // Parallel per-provider fetches — the old sequential loop paid one
      // round-trip per provider on every sidebar mount (N+1).
      const modelLists = await Promise.all((providers || []).map(
        (p) => apiFetch(`/api/llm/providers/${p.id}/models`).catch(() => null)));
      const rows = [];
      modelLists.forEach((models) => {
        for (const m2 of (models || [])) rows.push({
          id: m2.modelId || m2.id,
          displayName: m2.displayName || null,
          providerName: m2.providerName || 'Ajelix Cloud',
          effortSwitchable: !!m2.effortSwitchable,
          category: m2.category || null,
          maxOutputTokens: m2.maxOutputTokens ?? null,
          contextWindow: m2.contextWindow ?? null,
        });
      });
      const officialRes = await apiFetch('/api/llm/official').catch(() => null);
      const official = Array.isArray(officialRes) ? officialRes : (officialRes?.models || []);
      for (const m2 of official) {
        if (!m2.enabled) continue;   // disabled toggles are not selectable
        rows.push({
          id: m2.modelId,
          displayName: m2.displayName || null,
          providerName: m2.providerName || 'Ajelix Cloud',
          effortSwitchable: !!m2.effortSwitchable,
          official: !!m2.official,
          category: m2.category || null,
          maxOutputTokens: m2.maxOutputTokens ?? null,
          contextWindow: m2.contextWindow ?? null,
        });
      }
      // Dedupe by id. Both surfaces now read the same platform catalog, so the
      // provider list and the official list return the same models and the
      // picker showed every one of them twice (two "Amber" rows). The official
      // row wins when both exist, because it is the one marked as platform-served.
      const byId = new Map();
      for (const row of rows) {
        const existing = byId.get(row.id);
        if (!existing || (row.official && !existing.official)) byId.set(row.id, row);
      }
      modelCatalog.value = [...byId.values()];

      // Adopt a real model when the caller has not chosen one. The org's
      // catalog is the allowlist, so the first entry is by definition callable.
      if (!model.value && rows.length > 0) model.value = rows[0].id;
    } catch { modelCatalog.value = []; }   // optional surface
  }

  // Shared in-flight creation: a task-add on the landing view and a first
  // send in the same round-trip window both need a chat — two concurrent
  // POSTs would orphan one (both assign chatId, the loser dangles in the
  // sidebar). ONE promise, shared.
  let pendingChatCreate = null;
  /**
   * Create a session in a SPECIFIC project.
   *
   * The sidebar is a project tree and every folder row owns its own "+", so
   * the target is always the row the user clicked. `createChat()` (no
   * argument) keeps working for the composer, which acts on the active
   * project — but nothing here invents a "Default project" any more: a caller
   * with no target is a bug to surface, not a folder to fabricate on disk.
   */
  async function createChatIn(targetProjectId) {
    const target = targetProjectId || projectId.value;
    if (!target) throw new Error('Choose a project folder first.');
    const chat = await apiFetch(`/api/projects/${target}/chats`, {
      method: 'POST',
      body: { topic: 'New session' },
    });
    const id = chat.id || chat.Id;
    if (modelOverride.value) {
      chatModelOverrides.set(id, modelOverride.value);
      persistChatModelOverrides();
    }
    const resolvedProjectId = chat.projectId ?? target;
    syncActiveProject(resolvedProjectId);
    chats.value = [
      {
        id,
        topic: chat.topic || 'New session',
        projectId: resolvedProjectId,
        lastMessageAt: chat.lastMessageAt ?? new Date().toISOString(),
      },
      ...chats.value.filter(c => (c.id || c.Id) !== id),
    ];
    return id;
  }

  async function createChat() {
    if (pendingChatCreate) return pendingChatCreate;
    pendingChatCreate = (async () => {
      try {
        if (!projectId.value) await loadProjects();
        if (!projectId.value) {
          throw new Error('No project folder is open — add one first.');
        }
        const chat = await apiFetch(`/api/projects/${projectId.value}/chats`, {
          method: 'POST',
          body: { topic: 'New session' },
        });
        const id = chat.id || chat.Id;
        if (modelOverride.value) {
          chatModelOverrides.set(id, modelOverride.value);
          persistChatModelOverrides();
        }
        // Surface in the tree immediately: the optimistic row carries its
        // projectId so it nests under the right folder before the refetch.
        chats.value = [{
          id,
          topic: chat.topic || 'New session',
          projectId: chat.projectId ?? activeProject.value?.id,
          lastMessageAt: chat.lastMessageAt ?? new Date().toISOString(),
        }, ...chats.value.filter(c => (c.id || c.Id) !== id)];
        return id;
      } finally {
        pendingChatCreate = null;
      }
    })();
    return pendingChatCreate;
  }
  // Request-sequencing token: rapid chat switches must not let a slower
  // earlier fetch resolve last and render chat A's rows/todos/topic under
  // chat B's chatId.
  let historySeq = 0;

  // `clearQueue: false` keeps the active queue untouched during automatic
  // reconnect. A real chat open activates that chat's durable FIFO instead.
  async function loadHistory(id, topic, { clearQueue = true } = {}) {
    applyModelForChat(id);
    if (clearQueue) {
      activateQueueFor(id);
      attachments.discardAll();
    }
    // ── Chat switch = view change ONLY ──
    // Stash the old chat's state into its session; if it was streaming, its
    // EventSource KEEPS RUNNING and the session's own refs/draft absorb the
    // remaining events in the background (Gemini-style parallel runs). The
    // switch never closes a source and never cancels a run.
    if (chatId.value) {
      stashActiveSession(chatId.value);
      // The stash refs now own the background phase — the live source's
      // listeners hand over implicitly (they already dispatch by chatId).
    }
    const seq = ++historySeq;
    loadingHistory.value = true;
    restoreSelectedVersions(id);
    // Reconnect path (post-error reloadHistory for the SAME chat): capture
    // the live streaming flag BEFORE activation — a fresh session's stashed
    // values must not clobber the in-flight send state. "Streaming HERE" =
    // isStreaming pointed at the SAME chat pre-switch (an in-flight send /
    // reconnect on the target), or the mid-send window (no chat id yet —
    // the flag is unattributed; treating it as NOT-here would attach a
    // SECOND EventSource over the in-flight send once the id lands).
    const targetId = id ?? chatId.value;
    const wasStreamingHere = isStreaming.value
      && (chatId.value === targetId
        || chatId.value === null);
    // Target session's own background flag: a chat streaming elsewhere (the
    // stash captured isStreaming at switch-away time). Read BEFORE
    // activateSession — activation resets s.isStreaming to false (the public
    // ref takes ownership of the flag from here on).
    const targetStreaming = !!sessions.get(targetId)?.isStreaming;
    const livePlaceholder = currentPlaceholder.value;
    const liveContent = streamContent.value;
    const liveReasoning = streamReasoning.value;
    chatId.value = targetId;
    // Activate the target session BEFORE the fetch: its stashed rows render
    // instantly (no flicker); the fetch below only refreshes them.
    activateSession(chatId.value);
    if (wasStreamingHere) {
      currentPlaceholder.value = livePlaceholder;
      streamContent.value = liveContent;
      streamReasoning.value = liveReasoning;
    }
    // Re-seed unconditionally: isStreaming is the ACTIVE session's flag, and
    // a stale true from the chat we LEFT must not leak onto this one (the
    // live-session guard below would skip the fresh history snapshot — old
    // rows stay, title updates, Stop button on a chat that isn't running).
    isStreaming.value = wasStreamingHere || targetStreaming;
    // Header switches INSTANTLY (the sidebar already knows the topic).
    if (topic) activeTopic.value = topic;
    // Sync active project immediately when the sidebar list already knows
    // which project owns this chat so Workspace / Changes panels switch right
    // away without waiting on the history round-trip.
    const cachedChat = chats.value.find(c => (c.id || c.Id) === targetId);
    const cachedProjectId = cachedChat ? pick(cachedChat, 'projectId') : null;
    if (cachedProjectId) syncActiveProject(cachedProjectId);
    // Rows from the previous chat STAY RENDERED while loading — clearing here
    // would blank the column (flicker 1). The swap happens in one patch when
    // the fetch lands (flicker 2 would otherwise be a blank → content bounce).
    try {
      const data = await apiFetch('/api/chats/' + chatId.value);   // → /cloud/v1/chats/{id}; 401 → redirect to login
      if (seq !== historySeq) return;   // superseded by a newer chat switch
      const resolvedProjectId = pick(data, 'projectId') || (data?.chat ? pick(data.chat, 'projectId') : null);
      if (resolvedProjectId) syncActiveProject(resolvedProjectId);
      activeTopic.value = pick(data, 'topic') || activeTopic.value;
      // Run snapshots reconcile immediately, regardless of transport age or
      // readiness. Legacy isActive is consulted only without a run record.
      const snapshot = reconcileRunSnapshot(targetId, data);
      const preHistoryRun = chatRuns.value[targetId];
      const preHistorySource = sessions.get(targetId)?.eventSource;
      const serverSaysTerminal = (snapshot && TERMINAL_RUN_STATES.has(snapshot.state))
        || (!snapshot && (!preHistoryRun || preHistoryRun.runId == null) && data.isActive === false);
      const canSettleStaleStream = serverSaysTerminal
        && (!wasStreamingHere || !!preHistorySource)
        && (!preHistorySource?.ajRunId || !snapshot?.runId || sameRun(preHistorySource.ajRunId, snapshot.runId));
      if (canSettleStaleStream) {
        settleTerminalRun(targetId, snapshot?.runId ?? null, snapshot?.state ?? 'Completed');
      }
      // Pure pipeline (utils/history.js): normalize wire casing + fold tool
      // rows, then consolidate persisted per-iteration rows into display turns.
      // MERGE, never overwrite, when the chat is streaming: a refresh must
      // restore earlier tool rows immediately while the current placeholder
      // and any live-only rows keep their newer state.
      const streamingNow = isStreaming.value && chatId.value === targetId;
      // Historical finalized rows are immutable — markRaw() avoids creating
      // hundreds of thousands of deep Vue reactive Proxies on multi-MB chats.
      const restored = history.loadHistoryRows(data.messages || []).map(r => (r && !r.isStreaming ? markRaw(r) : r));
      messages.value = streamingNow
        ? history.mergeHistoryWithLiveRows(restored, messages.value)
        : restored;
      hasMoreAtStart.value = data.hasMore === true;
      // Persisted task list — ALWAYS hydrated, including mid-run.
      //
      // It used to sit inside the !streamingNow block, so opening a chat whose
      // run was already going (or re-attaching while it streamed) skipped the
      // hydration entirely: the panel showed "No tasks yet" while the run was
      // visibly working and the agent had already written tasks. The list only
      // appeared later, when a todo_updated event happened to arrive.
      //
      // Todos are safe to load mid-run, unlike messages: they are chat-scoped
      // durable state (TodosJson), the server GET is the same source the
      // sidebar badge counts, and a live todo_updated overwrites wholesale —
      // so a stale read can never win over the stream for longer than one
      // event.
      //
      // Wire shape: an ARRAY of {id, content, status, priority} (GET
      // serializes the raw jsonb) — guard anyway.
      if (Array.isArray(data.todos)) todos.value = data.todos;
      if (data.lastTurnUsage?.promptTokens > 0) {
        chatContextUsage.value = {
          ...chatContextUsage.value,
          [targetId]: data.lastTurnUsage,
        };
      }
      // Reconnect-on-open: the server reports a live run
      // (AgentRuns.State == 'Running') and this tab isn't already streaming
      // it — attach SSE. The stream replays from the resume cursor, the pure
      // reducer rebuilds the live row, and the terminal [DONE] finalizes it
      // into history exactly like a live-attended turn. Covers both "opened
      // a chat whose run was going elsewhere" and the post-backoff path the
      // 'Connection lost' banner sends users to.
      // Already-streaming check scoped to THIS chat: a live source on its
      // session (normal reconnect), OR the active send still in flight
      // (isStreaming with no source yet — the pre-openEventStream window).
      // A background chat streaming elsewhere must NOT block this attach.
      const currentRun = chatRuns.value[chatId.value];
      const runIsActive = snapshot
        ? snapshot.state === 'Running'
        : (!currentRun || currentRun.runId == null) && data.isActive === true;
      const source = sessions.get(chatId.value)?.eventSource;
      const expectedRunId = snapshot?.runId ?? currentRun?.runId;
      const sourceMatches = !!source && (!expectedRunId || sameRun(source.ajRunId, expectedRunId));
      const alreadyStreaming = sourceMatches || (wasStreamingHere && !source);
      if (runIsActive && !alreadyStreaming && chatId.value) {
        // Server truth: a run IS executing for this chat. isStreaming gates the
        // composer's Stop button + Esc-to-cancel — without this a refresh
        // mid-run left the run unstoppable from the UI (the run kept going
        // server-side while the composer showed Send).
        isStreaming.value = true;
        startAgentPolling();
        openEventStream(chatId.value, snapshot?.runId);
      } else if (runIsActive && alreadyStreaming && chatId.value) {
        isStreaming.value = true;
        startAgentPolling();
      } else if ((snapshot && TERMINAL_RUN_STATES.has(snapshot.state))
        || (!snapshot && (!currentRun || currentRun.runId == null) && data.isActive === false)) {
        // Run over (or never started): any snapshot question card for THIS chat can no longer be answered — the agent already timed out.
        // Prune them so rehydrate can't resurrect dead cards.
        questions.pruneFor(chatId.value);
      }
      // Suspended-question rehydration: cards snapshotted before the page
      // went away re-show as resumed cards (chat-scoped inside the composable).
      questions.rehydrate(chatId.value);
      // A terminal run may have finished while this chat was closed or the app
      // was restarted. Its durable FIFO resumes from the original queue IDs.
      if (!runIsActive && queuedMessages.value.length && !isStreaming.value) void drainQueue();
    } catch {
      if (seq === historySeq) error.value = 'Failed to load chat history';
    } finally {
      if (seq === historySeq) loadingHistory.value = false;
    }
  }

  // Older-history page (cursor = oldest loaded message's createdAt). Appends
  // ABOVE the current rows (unshift) — the branch-walk pipeline orders by
  // array position, so ancestors go in front. Stops when the server reports
  // no older page (hasMoreAtStart false).
  const loadingOlder = ref(false);
  const hasMoreAtStart = ref(false);
  async function loadOlder() {
    if (loadingHistory.value || loadingOlder.value || !chatId.value || !hasMoreAtStart.value) return;
    const seq = historySeq;   // same superseded-guard as loadHistory: a chat
    // switch during the fetch must not splice old-chat ancestors into the
    // new chat's messages (permanent branch-walk corruption until reload).
    const cur = messages.value.map(m => m.createdAt).filter(Boolean).sort()[0];
    if (!cur) return;
    loadingOlder.value = true;
    try {
      const url = `/api/chats/${chatId.value}?before=${encodeURIComponent(new Date(cur).toISOString())}&limit=200`;
      const data = await apiFetch(url);
      if (seq !== historySeq) return;
      const rows = history.loadHistoryRows(data.messages || []).map(r => (r && !r.isStreaming ? markRaw(r) : r));
      if (rows.length) messages.value.unshift(...rows);
      hasMoreAtStart.value = data.hasMore === true;
    } catch { /* fail-soft — the already-loaded page stays usable */ }
    finally { loadingOlder.value = false; }   // unconditional: the flag gates concurrency, superseded runs must release it
  }

  // NOTE: the parameter is `pid` — naming it `projectId` would shadow the
  // outer projectId REF inside this function (projectId.value === undefined),
  // which is exactly the bug class that made the stale-prefetch guard
  // always-discard and masked the missing chats.value assignment.
  async function loadChats() {
    try {
      chatsLoading.value = true;
      // ONE call for every project. The sidebar is a project tree and
      // developers watch runs across repositories, so scoping the list to the
      // active project was the bug, not the design.
      const rows = await apiFetch(`/api/chats/all`) || [];
      // Workspace-scope guard. The list is global across projects now, so
      // there is no per-project target to compare — but a persisted project id
      // from ANOTHER workspace must still not render its chats here. Once
      // projects resolve, an empty list means this workspace has none, so
      // drop whatever arrived.
      if (!projectsLoaded.value || projects.value.length > 0) {
        chats.value = rows;
      } else {
        return;
      }
      chatsError.value = '';
      // Reopen the chat the app was last in, now that the list exists to name it.
      // Guarded on `!chatId`: a chat opened during boot (deep link, user click)
      // must win over the persisted one.
      if (pendingRestoreChatId && !chatId.value) {
        const row = chats.value.find(c => (c.id || c.Id) === pendingRestoreChatId);
        const target = pendingRestoreChatId;
        pendingRestoreChatId = null;
        if (row) {
          // loadHistory hydrates the branch shard, so the version picks come
          // back too.
          void loadHistory(target, row.topic || undefined);
        }
      } else if (!chatId.value) {
        pendingRestoreChatId = null;
      }
      // Run snapshots are authoritative and reconcile immediately. A terminal
      // snapshot wins even while its EventSource is still open; isActive is
      // only the legacy fallback when no run-scoped record exists.
      const listed = new Set(chats.value.map(c => (c.id || c.Id)));
      for (const row of chats.value) {
        const id = row.id || row.Id;
        if (!id) continue;
        const resolved = reconcileRunSnapshot(id, row, { legacyAbsentIsActive: true });
        const runState = resolved?.state ?? chatRuns.value[id]?.state;
        const runId = resolved?.runId ?? chatRuns.value[id]?.runId ?? null;
        if (runState && TERMINAL_RUN_STATES.has(runState)) {
          const sess = sessions.get(id);
          if (sess && (sess.isStreaming || sess.eventSource) && (!sess.runId || !runId || sameRun(sess.runId, runId))) {
            settleTerminalRun(id, runId, runState);
          }
        }
      }
      const liveAgentChatIds = new Set(liveAgents.value.map(a => a.chatId).filter(Boolean));
      const staleIds = Object.keys(chatRuns.value).filter(
        id => !listed.has(id) && id !== chatId.value && !liveAgentChatIds.has(id),
      );
      if (staleIds.length) {
        const next = { ...chatRuns.value };
        for (const id of staleIds) delete next[id];
        chatRuns.value = next;
      }
      // Session eviction: sessions retain message arrays + draft refs for
      // EVERY chat ever opened this tab (previously unbounded — long-lived
      // tabs grew linearly). Drop sessions for chats the server no longer
      // lists; a live run keeps its session regardless (the EventSource is
      // still delivering, and its draft would be lost). Evicted state is
      // server truth — reopening refetches history.
      for (const [id, s] of sessions) {
        if (!listed.has(id) && !s.eventSource) sessions.delete(id);
      }
    } catch {
      // Distinguishable from 'no chats': the sidebar shows an error strip
      // with a retry button instead of an empty-state that lies.
      chatsError.value = 'Could not load the chat list. Please try again.';
    }
    finally { chatsLoading.value = false; }
  }
  function newChat() {
    // The previous chat's durable FIFO remains available on reopen.
    activateQueueFor(null);
    // Stash the old chat (background run keeps streaming into its session);
    // pure view reset for the landing view — no source is closed.
    if (chatId.value) stashActiveSession(chatId.value);
    todos.value = [];
    checkpoints.value = [];
    messages.value = [];
    currentPlaceholder.value = null;
    streamContent.value = '';
    streamReasoning.value = '';
    error.value = null;
    isStreaming.value = false;
    chatId.value = null;
    applyModelForChat(null);
    activeTopic.value = 'New conversation';
    attachments.discardAll();
  }

  // "Edit with AI" on a workspace FILE or FOLDER: a fresh chat anchored on
  // that path. The agent's file tools already read/write/iterate inside
  // project storage — the anchored first message gives it the target, and
  // the versioning layer tracks every change it makes. Works for a single
  // file AND a whole folder (a folder = "the app") — same contract.
  async function newChatForPath(targetPath, name, instruction = '', kind = '') {
    // A caller that forgets `.value` on its ref hands us undefined; fail with a
    // message that names the problem instead of "cannot read properties of
    // undefined (reading 'replace')" from deep inside this function.
    if (typeof targetPath !== 'string' || !targetPath) {
      throw new Error('newChatForPath: targetPath is required (got ' + typeof targetPath + ')');
    }
    newChat();
    const clean = targetPath.replace(/\/+$/, '');
    // The CALLER knows whether this is a folder (it has the row). Guessing from
    // "does the path contain a dot" misclassified every extensionless file —
    // Makefile, Dockerfile, LICENSE, README all came out as folders.
    const isFolder = kind ? kind === 'folder' : (clean.endsWith('/') || !clean.split('/').pop().includes('.'));
    activeTopic.value = `Edit: ${name || clean.split('/').pop()}`;
    // A TAGGED one-liner, exactly like the playbook directives: the user
    // clicked "Edit with AI", they did not type a paragraph. UserRow renders
    // the tag as a chip and the model still gets an unambiguous target.
    const text = buildEditRequestTag({
      path: clean,
      name: name || clean.split('/').pop(),
      kind: isFolder ? 'folder' : 'file',
      instruction,
    });
    await sendMessage(text);
  }

  // Branch timeline: main-thread rows +, when a user row has a selected edit,
  // the run rows that follow on that edit's branch. Pure — utils/history.js.
  const displayMessages = computed(() => history.walkDisplay(messages.value, selectedVersions.value));

  // Native reactive index: parentId -> [original, ...edits]. ONE pass per
  // messages/selection change; versionsOf/currentVersionIndex become O(1)
  // lookups instead of per-row scans (O(n²) render on big chats).
  const versionGroups = computed(() => {
    // Versions are USER siblings carrying a version stamp. Server tree-model
    // rows (assistant/tool) also carry parent edges now (parent = the run's
    // user row) — they are run rows, never version candidates. And a USER
    // child WITHOUT a version is a CONTINUATION turn (the tip contract: every
    // plain follow-up parents its user row to the previous user row) —
    // counting it made every follow-up show a phantom n+1 counter whose
    // click picked a row the walk never follows (issue 7 report).
    const groups = new Map();
    for (const m of messages.value) {
      if (!m.parentMessageId || m.role !== 'user' || m.version == null) continue;
      const list = groups.get(m.parentMessageId);
      if (list) list.push(m);
      else groups.set(m.parentMessageId, [m]);
    }
    for (const list of groups.values()) list.sort((a, b) => (a.createdAt ?? 0) - (b.createdAt ?? 0));
    return groups;
  });
  // Thin delegates over utils/history.js's version math — the store's
  // reactive versionGroups Map is passed as the children index so the pure
  // helpers skip their O(n) scans (ONE implementation of the version
  // model, shared with the tests).
  function versionsOf(parentId) {
    return history.versionsOf(messages.value, parentId, versionGroups.value);
  }
  function currentVersion(msg) {
    return history.currentVersion(messages.value, selectedVersions.value, msg);
  }
  function currentVersionIndex(msg) {
    return history.currentVersionIndex(messages.value, selectedVersions.value, msg, versionGroups.value);
  }
  const activeRunState = computed(() => (chatId.value ? chatRuns.value[chatId.value]?.state || null : null));
  const activeContextUsage = computed(() => (chatId.value ? chatContextUsage.value[chatId.value] || null : null));
  const activeContextWindow = computed(() => {
    const id = model.value;
    const entry = id ? modelCatalog.value.find(m => m.id === id) : null;
    const cw = Number(entry?.contextWindow ?? 0);
    return cw >= 4096 ? cw : 200_000;
  });
  return {
    chatId, activeRunState, activeContextUsage, activeContextWindow, messages, displayMessages, selectedVersions, selectVersion, restoreSelectedVersions, versionsOf, currentVersion, currentVersionIndex, goToVersion, model, modelOverride, setModelOverride, isStreaming, streamContent, streamReasoning,
    projectsLoaded, pendingFiles, error, chats, chatsLoading, chatsError, loadingHistory, compacting, previewFile, reasoningEffort, runMode, setRunMode, toggleRunMode, checkpoints, loadCheckpoints, rewindToCheckpoint, todos, liveAgents, startAgentPolling, stopAgentPolling, currentPlaceholder, activeTopic, toggleStar, renameChat, deleteChat, loadModelCatalog,
    resumeDeadStreams, installResumeWatchers,
    sendMessage, cancelStream, loadHistory, loadOlder, loadingOlder, hasMoreAtStart, loadChats, newChat, newChatForPath, openArtifact, saveArtifactToWorkspace, artifactSaving, shareFile, unshareFile,
    pendingQuestions,
    pendingQuestionsForActive,
    // Approval answers (shell consent) resolve through the same proxy channel
    // as question answers, so both cards share one submission path.
    submitProxyToolResult: questions.submitProxyToolResult,
    resolveShellApproval: questions.resolveShellApproval,
    pendingQuestionSentinels: questions.pendingQuestionSentinel,
    answerQuestion: (e) => questions.answerQuestion(e, (msg) => sendMessage(msg)),
    todosSaving, addTodo, toggleTodo, removeTodo,
    skipQuestion: questions.skipQuestion,
    dismissQuestion: questions.dismissQuestion,
    toggleQuestionOption: questions.toggleQuestionOption,
    projectId, activeProject, projects, homeDir, agents, activeAgent, activeAgentTools, attachTool, loadProjects, loadAgents, switchProject, switchAgent, createChat, createChatIn,
    acceptFiles: attachments.acceptFiles,
    acceptNativePaths: attachments.acceptNativePaths,
    removePendingFile: attachments.removePendingFile,
    runningChatIds, queuedMessages, queueFollowUp, removeQueued, drainQueue, MAX_QUEUED, steer, modelCatalog, meta,
  };
});