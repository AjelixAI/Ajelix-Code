import { pick } from './format.js';
// utils/history.js — PURE conversation-shape helpers (no Pinia, no Vue).
// Extracted 1:1 from the chat store so the invariants that took real
// debugging sessions to establish (branch walks, version arrows, persisted
// AgentMessage round-trips) are unit-testable and share one implementation.
//
// Two wire shapes coexist and are normalized here:
//   • live SSE rows — camelCase
//   • persisted AgentMessage JSON — PascalCase (RawJson round-trip)
// Every read goes through a case-insensitive pick.

/** ── TREE MODEL ──
 *  Messages form a tree: edges = parentMessageId (the message an edit/retry
 *  forked from). The visible conversation = the ACTIVE PATH from the root:
 *  at every fork descend into the SELECTED child. One identity per message
 *  (the persisted id); selections are keyed by that id only.
 */

/** The single identity of a row. Freshly-sent rows carry a local uuid until
 *  message_start adopts the server id — after adoption the local id IS the
 *  server id (remapped centrally), so callers can use msg.id blindly. */
export function persistedMessageId(msg) {
  return (msg && (msg.serverId || msg.id)) || null;
}

/** Persisted timestamps are ISO strings; live rows carry epoch ms. One numeric
 *  space for every ordering comparison (0 when absent, so the stable sort keeps
 *  arrival order rather than inventing a time). */
function toEpochMs(value) {
  if (value == null) return 0;
  if (typeof value === 'number') return value;
  const ms = Date.parse(value);
  return Number.isFinite(ms) ? ms : 0;
}

/** Children of a message that count as VERSION siblings (edits): USER rows
 *  under one parent carrying a version stamp — the exact classification the
 *  walk (walkDisplay editSlots / walkTipRow editSlots) applies. A USER child
 *  WITHOUT a version is a CONTINUATION turn (the tree-model tip contract:
 *  every plain follow-up sends parents its user row to the previous user
 *  row) and must never surface as a version — counting it produced phantom
 *  n+1 counters on every follow-up and bogus picks the walk ignores.
 *  `childrenIndex` (optional Map from childrenOf-style grouping) skips the
 *  O(n) scan when the caller already maintains one (the store's reactive
 *  versionGroups — ONE pass per messages change, not per row). */
export function childrenOf(messages, parentId, childrenIndex = null) {
  if (childrenIndex) return [...(childrenIndex.get(parentId) || [])];
  return messages.filter(m => m.parentMessageId === parentId && m.role === 'user' && m.version != null)
    .sort((a, b) => (a.createdAt ?? 0) - (b.createdAt ?? 0));
}
/** Resolve a version pick to its row, VALIDATED: the picked row must be a
 *  USER edit sibling of `userRow` (parent edge to it under either id space
 *  + version stamp). Selections persisted by the pre-fix build can point at
 *  CONTINUATION rows (the phantom-counter era let users pick follow-up turns
 *  as "versions") — trusting such a pick renders the wrong turn in the slot
 *  and walks the wrong branch forever. An invalid pick heals to NO selection
 *  (the original version), both here and in the walk's selectedEditOf.
 *  Single pass over `messages` (same O(n) the unvalidated find paid) — this
 *  runs per user row per render. */
export function resolveVersionPick(messages, userRow, selId) {
  if (!selId || selId === userRow.id || (userRow.serverId && selId === userRow.serverId)) return null;
  const v = messages.find(m => m.id === selId || (m.serverId && m.serverId === selId));
  if (!v || v.role !== 'user' || v.version == null) return null;
  const parentOk = v.parentMessageId === userRow.id || (userRow.serverId && v.parentMessageId === userRow.serverId);
  return parentOk ? v : null;
}
/** Version list for a parent user message — the ORIGINAL first, then its
 *  EDIT siblings (version != null) in creation order. Version numbers are
 *  display-derived (index+1). Continuation turns (plain follow-ups parented
 *  to the tip) are NOT versions. */
export function versionsOf(messages, parentId, childrenIndex = null) {
  const original = messages.find(m => m.id === parentId);
  return original ? [original, ...childrenOf(messages, parentId, childrenIndex)] : childrenOf(messages, parentId, childrenIndex);
}

/** The currently SELECTED version for a parent slot (keyed by the parent's
 *  persisted id), falling back to the row itself. Picks resolve through
 *  resolveVersionPick — stale/garbage picks (a follow-up row picked as a
 *  "version" by the pre-fix counter) heal to NO selection. */
export function currentVersion(messages, selectedVersions, msg) {
  // Legacy picks (pre-tree-model) were keyed by the persisted server id —
  // keep the fallback so old saved selections still resolve.
  const selId = selectedVersions[msg.id] ?? selectedVersions[msg.serverId || ''];
  // Value-space aliasing: stream.js's adoption remap rewrites pick VALUES
  // to the server id while the row keeps its LOCAL .id (no re-keying) —
  // resolveVersionPick matches either identity.
  return resolveVersionPick(messages, msg, selId) || msg;
}

/** Index of the selected version inside the parent's version list (clamped). */
export function currentVersionIndex(messages, selectedVersions, msg, childrenIndex = null) {
  const list = versionsOf(messages, msg.id, childrenIndex);
  const cur = currentVersion(messages, selectedVersions, msg);
  const i = list.findIndex(v => v.id === cur.id);
  return i >= 0 ? i : 0;
}

/** ACTIVE PATH — the visible conversation as a tree walk:
 *  top-level (main-thread) rows in order; when a user row has a SELECTED
 *  edit, abandon the main thread from that point and follow the edit's
 *  branch — including nested selections (an edit of an edit). Rows carry
 *  parent edges; the branchId axis is retired. Same parent-walk the server
 *  performs — one algorithm, two sides. */
export function walkDisplay(messages, selectedVersions) {
  // THE ONE WALK — pure parent-edge traversal (branch backfill 2026-09-15,
  // turn-structured: a fork is a mini main-thread). Contract (matches the
  // render layer, which swaps slot content via currentVersion):
  //   - top-level USER rows in arrival order are entry points
  //   - the VISIBLE turn of a slot = follow its SELECTED edit chain to the
  //     end; emit the chain ROOT row (render swaps content), the chain
  //     END's run rows follow, and the chain END's CONTINUATIONS (turns
  //     written after that version of the conversation) emit recursively —
  //     their own selections resolve the same way
  //   - intermediate edit rows are never emitted; replaced turns' run rows
  //     and continuations hide with their branch
  // Id-space aliasing: a live session stores optimistic rows under LOCAL
  // uuids with the server id recorded as `serverId`; edges written by the
  // two-side contract (live rows parent to .id, the wire/save to the
  // server id — see store sendMessage) can reference the same slot under
  // EITHER identity. Map both, so continuations/run-rows/edits resolve
  // under whichever id their parent row actually carries.
  const byAnyId = new Map();
  for (const msg of messages) {
    if (msg.id) byAnyId.set(msg.id, msg);
    if (msg.serverId) byAnyId.set(msg.serverId, msg);
  }
  const resolveRow = (id) => byAnyId.get(id) || null;
  const runRowsOf = new Map();
  const continuationsOf = new Map();
  const editSlots = new Map();
  for (const msg of messages) {
    if (!msg.parentMessageId) continue;
    const parent = resolveRow(msg.parentMessageId);
    // Unresolvable parent (dangling edge): top-level-user walk misses it
    // by design; mid-thread run rows without a resolvable parent would be
    // lost, so they park under the RAW key (page-boundary orphans).
    const key = parent ? parent.id : msg.parentMessageId;
    if (msg.role !== 'user') {
      const list = runRowsOf.get(key);
      if (list) list.push(msg); else runRowsOf.set(key, [msg]);
    } else if (msg.version != null) {
      const list = editSlots.get(key);
      if (list) list.push(msg); else editSlots.set(key, [msg]);
    } else {
      const list = continuationsOf.get(key);
      if (list) list.push(msg); else continuationsOf.set(key, [msg]);
    }
  }
  const result = [];
  const emitted = new Set();
  let _guard = 0;
  const GUARD_LIMIT = messages.length * 8 + 1000;   // sane emission ceiling
  const selectedEditOf = (userRow) => {
    const edits = editSlots.get(userRow.id) || [];
    if (!edits.length) return null;
    const selId = selectedVersions[userRow.id] ?? selectedVersions[userRow.serverId || ''];
    if (!selId || selId === userRow.id || selId === userRow.serverId) return null;
    // Value-space aliasing (see currentVersion): the adoption remap stores
    // the edit row's SERVER id while the row keeps its local .id.
    return edits.find(m => m.id === selId || m.serverId === selId) || null;
  };
  const visibleTurn = (userRow) => {
    let cur = userRow;
    for (let depth = 0; depth < 64; depth++) {
      const sel = selectedEditOf(cur);
      if (!sel) return cur;
      cur = sel;
    }
    return cur;
  };
  const emit = (turnRoot) => {
    if (++_guard > GUARD_LIMIT)
      throw new Error('walkDisplay emission explosion: guard=' + _guard +
        ' turnRoot=' + turnRoot.id + ' chainEnd=' + visibleTurn(turnRoot).id +
        ' resultLen=' + result.length + ' msgs=' + messages.length);
    const chainEnd = visibleTurn(turnRoot);
    if (emitted.has(turnRoot.id)) return;
    emitted.add(turnRoot.id);
    result.push(turnRoot);
    // Run rows key under EITHER identity (a live session edges them to the
    // row's local id, finalized post-adoption rows to the server id — see
    // stream.js finalizePlaceholder). Chain ends resolved above are the row
    // object itself, so look up by its id AND serverId.
    for (const r of runRowsOf.get(chainEnd.id) || runRowsOf.get(chainEnd.serverId) || []) result.push(r);
    for (const cont of continuationsOf.get(chainEnd.id) || continuationsOf.get(chainEnd.serverId) || []) emit(cont);
  };
  // ENTRY POINTS. A turn starts at a user row whose parent is either absent
  // (a genuine thread root) or NOT IN THIS ROW SET. The second case is a
  // PAGINATED WINDOW: the server returns the latest page, so the first turns
  // on the page point at a user row from an older page. Requiring a null
  // parent made those pages render NOTHING — a long chat opened blank while
  // its messages sat in the payload (production: a 332-message chat whose
  // whole page had one out-of-page parent). A dangling parent is already
  // tolerated everywhere else in this walk (runRowsOf parks orphans under
  // the raw key), so treating it as an entry point is the consistent rule.
  const inPage = new Set();
  for (const msg of messages) {
    if (msg.id) inPage.add(msg.id);
    if (msg.serverId) inPage.add(msg.serverId);
  }
  for (const msg of messages) {
    if (msg.role !== 'user') continue;
    if (!msg.parentMessageId || !inPage.has(msg.parentMessageId)) emit(msg);
  }
  // RUN ROWS WHOSE TURN ROOT IS OFF THE PAGE. A paginated window starts in
  // the middle of a turn: the user row that produced these assistant/tool
  // rows lives on an older page, so no entry point above reaches them and
  // they were silently dropped (parked under the raw dangling key and never
  // looked up). Emit them in arrival order, AFTER the anchored turns, so a
  // long chat's newest activity renders instead of a blank column. They stay
  // parented to an id that is not on the page, which is exactly what the
  // older-page append path expects.
  //
  // They are inserted at their CHRONOLOGICAL position, not appended. A
  // paginated window's oldest row is usually such an orphan (the reply to a
  // user turn on the previous page), so appending put the OLDEST message last:
  // opening the chat pinned to the bottom showed a stale turn, and the real
  // final message sat one row above it (Regression guard: — a 249-row chat
  // whose last rendered row was an hour older than its actual last message).
  // `result` is chronological, so a linear insert restores the true order.
  const stampOf = (m) => (Number.isFinite(m.createdAt) ? m.createdAt : Number.POSITIVE_INFINITY);
  const insertChronological = (row) => {
    const t = stampOf(row);
    let at = result.length;
    for (let i = result.length - 1; i >= 0; i--) {
      if (stampOf(result[i]) <= t) break;   // everything before this is <= t
      at = i;
    }
    result.splice(at, 0, row);
  };
  for (const msg of messages) {
    if (msg.role === 'user' || emitted.has(msg.id)) continue;
    // No parent at all: a run row persisted without its producing turn's id.
    // Off-page parent: the turn root sits on an older page. Both are
    // unreachable from the entry points above, and both must still render.
    if (msg.parentMessageId && inPage.has(msg.parentMessageId)) continue;
    if (++_guard > GUARD_LIMIT) break;
    emitted.add(msg.id);
    insertChronological(msg);
  }
  return result;
}

/** The row a NEW send should CONTINUE: the active path's visible tip. With
 *  selections applied, the tip is the last USER row on the visible path —
 *  a slot root whose selected chain has no reply yet resolves to the chain
 *  END (the edit row), so the send lands on the version being viewed. */
export function walkTipRow(messages, selectedVersions) {
  const rows = walkDisplay(messages, selectedVersions);
  for (let i = rows.length - 1; i >= 0; i--) {
    if (rows[i].role === 'user') {
      // Resolve the visible content of this slot: the selected chain end
      // (not the slot root) — a send continues the version being VIEWED.
      // Alias-aware keys (same id-space heal as walkDisplay): live rows
      // edge under EITHER the local or the server identity.
      const editSlots = new Map();
      const continuationsOf = new Map();
      const byAnyId = new Map();
      for (const m of messages) {
        if (m.id) byAnyId.set(m.id, m);
        if (m.serverId) byAnyId.set(m.serverId, m);
      }
      for (const m of messages) {
        if (m.role !== 'user' || !m.parentMessageId) continue;
        const parent = byAnyId.get(m.parentMessageId);
        const key = parent ? parent.id : m.parentMessageId;
        if (m.version != null) {
          const list = editSlots.get(key);
          if (list) list.push(m); else editSlots.set(key, [m]);
        } else {
          const list = continuationsOf.get(key);
          if (list) list.push(m); else continuationsOf.set(key, [m]);
        }
      }
      let cur = rows[i];
      for (let depth = 0; depth < 64; depth++) {
        const selId = selectedVersions[cur.id] ?? selectedVersions[cur.serverId || ''];
        // Value-space aliasing (see currentVersion): the adoption remap
        // stores the edit row's SERVER id while the row keeps its local .id.
        const sel = selId ? (editSlots.get(cur.id) || []).find(m => m.id === selId || m.serverId === selId) : null;
        if (!sel || sel.id === cur.id) break;
        cur = sel;
      }
      let tip = cur;
      // Deepest continuation of the resolved turn (turns written after it):
      const chased = new Set();
      for (let depth = 0; depth < 64; depth++) {
        if (chased.has(tip.id)) throw new Error('walkTipRow continuation cycle at ' + tip.id);
        chased.add(tip.id);
        // Alias-aware lookup: finalized rows edge under the server id.
        const conts = continuationsOf.get(tip.id) || continuationsOf.get(tip.serverId) || [];
        const last = conts[conts.length - 1];
        if (!last) break;
        tip = last;
      }
      return tip;
    }
  }
  return null;
}
/** Fork target for a RETRY/RESEND. web hands retryMessage a USER row
 *  (getLastUserMessage); the cloud Retry button also sits on ASSISTANT run
 *  rows, and the run's producing user turn may itself be an EDIT sibling —
 *  in both cases the fork must land under the turn's SLOT ROOT (where edit
 *  slots resolve and the arrows count it). Forking under an edit row or an
 *  assistant row nests the branch where the walk never looks: the resend
 *  rendered as a bare appended turn with no version slot (issue 7 user
 *  report: 'did send another without creating branch'). Returns the user
 *  slot root row, or null when the row is orphaned. */
export function retryForkTarget(messages, msg) {
  if (!msg) return null;
  // Id-space alias map — edges may reference either identity (issue 6 heal).
  const byAnyId = new Map();
  for (const m of messages) {
    if (m.id) byAnyId.set(m.id, m);
    if (m.serverId) byAnyId.set(m.serverId, m);
  }
  // A rendered clone carries displayOf = its slot root id — that IS the
  // target (the clone itself is not in `messages`).
  if (msg.displayOf) {
    const root = byAnyId.get(msg.displayOf);
    if (root) return root;
  }
  // Climb from the clicked row (clone → store row by id) to its producing
  // user turn; guard against parent cycles.
  let cur = byAnyId.get(msg.id) || msg;
  const seen = new Set();
  while (cur && !seen.has(cur.id)) {
    seen.add(cur.id);
    if (cur.role === 'user') {
      if (cur.version != null) {
        // Edit sibling: its slot root is the parent user row.
        return byAnyId.get(cur.parentMessageId) || cur;
      }
      // Plain user row = its own slot root (a top-level turn or a
      // continuation the tip contract parented to the previous turn).
      return cur;
    }
    cur = cur.parentMessageId ? byAnyId.get(cur.parentMessageId) : null;
  }
  return null;
}


const AGENT_FILE_NOTE_PREFIX = '[Attached files — read them with your file tools]\n';

/** Convert the model-only storage note into user-safe file metadata. */
export function splitAgentFileNote(content) {
  if (typeof content === 'string') {
    if (!content.startsWith(AGENT_FILE_NOTE_PREFIX)) return { content, files: [] };
    const rest = content.slice(AGENT_FILE_NOTE_PREFIX.length);
    const match = rest.match(/^([\s\S]*?)(?:\r?\n\r?\n([\s\S]*))?$/);
    const files = (match?.[1] || '').split(/\r?\n/).filter(Boolean).map(line => {
      const separator = line.indexOf(' (');
      const rawPath = separator >= 0 ? line.slice(0, separator) : line;
      const filename = separator >= 0 && line.endsWith(')')
        ? line.slice(separator + 2, -1)
        : rawPath.split('/').pop();
      const storagePath = rawPath.replace(/^\/mnt\/workspace\//, '');
      return { filename, storagePath };
    });
    return { content: match?.[2] || '', files };
  }
  if (Array.isArray(content)) {
    const files = [];
    const parts = [];
    for (const part of content) {
      if (part?.type !== 'text') { parts.push(part); continue; }
      const split = splitAgentFileNote(part.text || '');
      files.push(...split.files);
      if (split.content) parts.push({ ...part, text: split.content });
    }
    return { content: parts, files };
  }
  return { content, files: [] };
}

/** First pass over persisted rows: case-insensitive field normalization plus
 *  tool-result folding. The server stores one AgentMessage PER EVENT; the
 *  `tool` rows that follow an assistant row carry that row's tool results —
 *  we attach them to the assistant's tool cards here (existing card gets its
 *  result filled, unknown toolCallId creates a completed card). */
/** The machine half of a compaction checkpoint, which is not for display. */
const CHECKPOINT_INDEX = '===ARCHIVED_OBSERVATIONS===';

export function stripCheckpointIndex(content) {
  const text = typeof content === 'string' ? content : '';
  const cut = text.indexOf(CHECKPOINT_INDEX);
  return cut < 0 ? content : text.slice(0, cut).trimEnd();
}

export function normalizeHistoryRows(rawRows) {
  const merged = [];
  const sorted = rawRows.map((row, i) => ({ row, i })).sort((a, b) => {
    const ta = new Date(a.row.createdAt ?? a.row.CreatedAt ?? 0).getTime() || 0;
    const tb = new Date(b.row.createdAt ?? b.row.CreatedAt ?? 0).getTime() || 0;
    // Identical timestamps (per-event persistence) MUST keep server order —
    // a pure time sort can reorder tool rows before their assistant row.
    return ta - tb || a.i - b.i;
  }).map(x => x.row);
  for (const raw of sorted) {
    const field = (k) => pick(raw, k);
    const m = {
      ...raw,
      // PascalCase roundtrip fields: the SDK AgentMessage serializes with
      // explicit [JsonPropertyName] PascalCase attributes, so reasoning and
      // model come back capitalized — they NEED the case-insensitive pick or
      // reload renders turns without thinking/model (streaming writes them
      // lowercase, which is why live rows looked fine and reload didn't).
      reasoning: field('reasoning') ?? field('reasoningContent') ?? '',
      model: field('model') ?? null,
      role: field('role'),
      // A compaction checkpoint is an ASSISTANT row whose body carries two
      // different things: a human summary, then a machine index of archived
      // tool observations (`id=… tool=… bytes=…`) that exists so the `recall`
      // tool can find them again. Rendering the whole body put that index in
      // the transcript as if the assistant had written it — the reported
      // "what is this text in chat?".
      isCheckpoint: field('isCheckpoint') === true,
      content: stripCheckpointIndex(field('content')),
      toolCallId: field('toolCallId'),
      // `name` round-trips as metadata.ToolName (PascalCase), which api.js
      // flattens onto the row. pick('name') tries name/Name only, so without
      // the toolName fallback a system-started turn lost its marker and
      // rendered as a user bubble.
      name: field('name') ?? field('toolName'),
      toolCalls: field('toolCalls') || [],
      parentMessageId: field('parentMessageId') || null,
      version: field('version') ?? null,
      // Persisted rows carry `CreatedAt` (PascalCase). Without this mapping
      // every restored row has createdAt === undefined, so any merge or sort
      // treats it as time 0: live rows sort ABOVE restored history, and
      // mergeHistoryWithLiveRows reorders the transcript instead of appending.
      // Normalize to epoch ms so ordering compares numerically, like live rows.
      createdAt: toEpochMs(field('createdAt') ?? field('CreatedAt')),
    };
    if (m.role === 'user') {
      const split = splitAgentFileNote(m.content);
      m.content = split.content;
      if (split.files.length) m.files = [...(m.files || []), ...split.files];
    }
    if (m.role === 'tool') {
      // Attach the result to the assistant row that MADE the call.
      //
      // Adjacency is the common case (a tool row persists right after its
      // assistant row), but it misses whenever the assistant row is not
      // immediately previous — a reordered page, or a page boundary that
      // split a turn. The result then survived as a STANDALONE tool turn and
      // rendered its raw transport payload (the 'Uncaught SyntaxError:
      // Unexpected token }' blob users saw instead of a card).
      //
      // Order of preference: the assistant row that DECLARED this toolCallId,
      // else the nearest preceding assistant row (a card is still created for
      // an undeclared call — the result is real information). Only a row with
      // no preceding assistant row stands alone, which the walk's run-row
      // fallback still renders.
      const resultText = String(m.content ?? '');
      const isInterruptedResult = /^(?:Tool|Subagent) execution was interrupted/i.test(resultText.trim());
      const toolStatus = isInterruptedResult ? 'cancelled' : 'completed';
      let owner = null;
      for (let i = merged.length - 1; i >= 0; i--) {
        const cand = merged[i];
        if (cand.role !== 'assistant') continue;
        owner = cand;
        if (m.toolCallId && (cand.tools || []).some(x => x.id === m.toolCallId)) break;
      }
      if (owner) {
        owner.tools = owner.tools || [];
        const existing = owner.tools.find(x => x.id === m.toolCallId);
        if (existing) {
          existing.status = toolStatus;
          existing.result = resultText;
        } else {
          owner.tools.push({ id: m.toolCallId || raw.id, name: m.name || 'tool', status: toolStatus, result: resultText });
        }
        continue;
      }
      // No assistant row anywhere before this result: the page boundary cut
      // the turn and its assistant half lives on an older page. Rendering it
      // alone shows a raw transport payload as if it were a message, so it is
      // dropped — the older page brings its assistant row and this result
      // folds in when it loads.
      continue;
    }
    merged.push({
      ...m,
      tools: (m.toolCalls || []).map((t2, i) => ({
        // OpenAI wire shape: { id, type:'function', function: { name, arguments } }
        id: t2.id || t2.toolCallId || i,
        name: (t2.function && t2.function.name) || t2.name || t2.tool || 'tool',
        status: 'completed',
        arguments: (t2.function && t2.function.arguments) ?? t2.arguments ?? null,
        result: null,
      })),
    });
  }
  return merged;
}

/** Inline generated-image offsets: the server persists one assistant message
 *  PER ITERATION, and an iteration's text was written BEFORE its tool calls
 *  ran. So a generate_image from iteration k belongs after ALL content
 *  through iteration k — stamp the joined turn length after appending that
 *  iteration's piece. Matches the live path (stream.js stamps
 *  streamContent.length at tool_complete). Renderer slices on these. */
function stampImageOffsets(tools, len) {
  for (const t of tools || []) {
    // Every tool gets the stamp, not only generate_image, so a reloaded
    // transcript interleaves prose and steps the same way the live one does.
    t.imageInsertAfter = len;
  }
}

/** Turn consolidation: the server persists one AgentMessage PER ITERATION
 *  (assistant+toolCalls, tool, assistant text). Without merging, a loaded
 *  turn renders as TWO rows — the tool card row and the text row — exactly
 *  like the same message rendered twice. Fold every assistant/tool run
 *  between user messages into a single assistant row: tools collected,
 *  results attached, text concatenated in order. Folding stays WITHIN one
 *  branch — an edit branch's rows never blend into the main-thread turn
 *  (arrows + branch walk need clean sibling lists). */
export function mergeTurns(merged) {
  const turns = [];
  for (const m of merged) {
    const last = turns[turns.length - 1];
    const sameBranch = last && (last.branchId || null) === (m.branchId || null);
    if (m.role === 'assistant') {
      // A checkpoint is a marker in the timeline, not prose the model wrote.
      // Concatenating it into the surrounding assistant turn pasted the
      // archive index into the middle of a sentence.
      const mergeable = !m.isCheckpoint;
      const turn = mergeable && last && last.role === 'assistant' && !last.isCheckpoint && sameBranch ? last : null;
      if (turn) {
        turn.tools.push(...(m.tools || []));
        turn.toolCalls.push(...(m.toolCalls || []));
        turn.reasoning = (turn.reasoning || '') + (m.reasoning || '');
        const piece = typeof m.content === 'string' ? m.content : '';
        turn.content = turn.content ? turn.content + '\n\n' + piece : piece;
        turn.model = m.model || turn.model;
        stampImageOffsets(m.tools, turn.content.length);
      } else {
        const first = { ...m, tools: [...(m.tools || [])], toolCalls: [...(m.toolCalls || [])] };
        stampImageOffsets(first.tools, typeof first.content === 'string' ? first.content.length : 0);
        turns.push(first);
      }
      continue;
    }
    if (m.role === 'tool' && last && last.role === 'assistant' && sameBranch) {
      // tool result rows were already folded into the assistant's tools
      // (the result-fill branch) — drop standalone leftovers.
      continue;
    }
    turns.push(m);
  }
  return turns;
}

/** Merge a persisted snapshot with rows already streaming in this tab.
 *  Server rows win on duplicate identities; live-only rows are preserved.
 *  The in-flight placeholder is deliberately separate and is not passed here. */
export function mergeHistoryWithLiveRows(restored, current) {
  const byId = new Map();
  for (const row of restored) byId.set(persistedMessageId(row), row);
  for (const row of current) {
    const id = persistedMessageId(row);
    if (!byId.has(id)) byId.set(id, row);
    else byId.set(id, { ...row, ...byId.get(id), serverId: row.serverId ?? byId.get(id).serverId });
  }
  return [...byId.values()].sort((a, b) => (a.createdAt ?? 0) - (b.createdAt ?? 0));
}

/** Full persisted-history pipeline: normalize → consolidate into turns. */
export function loadHistoryRows(rawRows) {
  return mergeTurns(normalizeHistoryRows(rawRows));
}
