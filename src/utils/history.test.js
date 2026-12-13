// Pure history-pipeline tests — persisted AgentMessage round-trips, turn
// consolidation, and the branch/version walk (utils/history.js).

import { describe, it, expect } from 'vitest';
import {
  persistedMessageId, versionsOf, currentVersion, currentVersionIndex, walkDisplay, walkTipRow, retryForkTarget,
  normalizeHistoryRows, mergeTurns, loadHistoryRows,
} from './history.js';

describe('persistedMessageId', () => {
  it('prefers the server-issued id recorded at message_start', () => {
    expect(persistedMessageId({ id: 'local-1', serverId: 'srv-9' })).toBe('srv-9');
    expect(persistedMessageId({ id: 'local-1' })).toBe('local-1');
    expect(persistedMessageId(null)).toBeNull();
  });
});

describe('walkDisplay — tree model (active path)', () => {
  // Tree contract: every run row parents to the user row it answers.
  // u1 ─ a1 ─ u2 ─ a2  (main thread)   u1 has edits e1 (→ a3) and
  // nested e2 (child of e1, → a4).
  const msgs = [
    { id: 'u1', role: 'user', content: 'first', createdAt: 1 },
    { id: 'a1', role: 'assistant', content: 'resp1', parentMessageId: 'u1', createdAt: 2 },
    { id: 'u2', role: 'user', content: 'second', createdAt: 3 },
    { id: 'a2', role: 'assistant', content: 'resp2', parentMessageId: 'u2', createdAt: 4 },
    { id: 'e1', role: 'user', content: 'first EDITED', parentMessageId: 'u1', version: 1, createdAt: 5 },
    { id: 'a3', role: 'assistant', content: 'resp1-edited', parentMessageId: 'e1', createdAt: 6 },
    { id: 'e2', role: 'user', content: 'first EDITED AGAIN', parentMessageId: 'e1', version: 1, createdAt: 7 },
    { id: 'a4', role: 'assistant', content: 'resp1-v3', parentMessageId: 'e2', createdAt: 8 },
  ];

  it('shows the main thread when nothing is selected', () => {
    expect(walkDisplay(msgs, {}).map(m => m.id)).toEqual(['u1', 'a1', 'u2', 'a2']);
  });

  it('shows the edited turn when the edit is selected (slot + its reply)', () => {
    expect(walkDisplay(msgs, { u1: 'e1' }).map(m => m.id)).toEqual(['u1', 'a3', 'u2', 'a2']);
  });

  it('descends nested selections (edit of an edit)', () => {
    expect(walkDisplay(msgs, { u1: 'e1', e1: 'e2' }).map(m => m.id)).toEqual(['u1', 'a4', 'u2', 'a2']);
  });

  it('returns to the main thread when the original is re-selected', () => {
    expect(walkDisplay(msgs, { u1: 'u1' }).map(m => m.id)).toEqual(['u1', 'a1', 'u2', 'a2']);
  });

  it('never leaks unselected fork turns (edits + their replies stay hidden)', () => {
    expect(walkDisplay(msgs, { u1: 'e1' }).map(m => m.id))
      .not.toContain('e1');
    expect(walkDisplay(msgs, { u1: 'e1' }).map(m => m.id))
      .not.toContain('a4');
    expect(walkDisplay(msgs, { u1: 'e1' }).map(m => m.id))
      .not.toContain('a1');
    // the walk emits the original slot row; the render resolves content:
    expect(walkDisplay(msgs, { u1: 'e1' })[0].id).toBe('u1');
  });
});
describe('issue 7: continuation turns are NOT version siblings', () => {
  // Tree-model tip contract: EVERY plain follow-up parents its user row to
  // the previous user row (walkTipRow tip). The pre-fix childrenOf counted
  // any user child as a version → phantom 2/2, 3/3 counters on plain
  // conversations, and arrow clicks picked rows the walk ignores.
  const msgs = [
    { id: 'u1', role: 'user', content: 'q1', version: null, parentMessageId: null, createdAt: 1 },
    { id: 'a1', role: 'assistant', content: 'r1', version: null, parentMessageId: 'u1', createdAt: 2 },
    { id: 'u2', role: 'user', content: 'q2', version: null, parentMessageId: 'u1', createdAt: 3 },
    { id: 'a2', role: 'assistant', content: 'r2', version: null, parentMessageId: 'u2', createdAt: 4 },
    { id: 'u3', role: 'user', content: 'q3', version: null, parentMessageId: 'u2', createdAt: 5 },
    { id: 'a3', role: 'assistant', content: 'r3', version: null, parentMessageId: 'u3', createdAt: 6 },
  ];

  it('follow-up turns produce NO version counters on any turn', () => {
    expect(versionsOf(msgs, 'u1').map(m => m.id)).toEqual(['u1']);
    expect(versionsOf(msgs, 'u2').map(m => m.id)).toEqual(['u2']);
    expect(versionsOf(msgs, 'u3').map(m => m.id)).toEqual(['u3']);
  });

  it('a real edit still classifies as a version of ITS slot root', () => {
    const edited = [...msgs,
      { id: 'e1', role: 'user', content: 'q1 EDITED', version: 1, parentMessageId: 'u1', createdAt: 7 },
      { id: 'ae1', role: 'assistant', content: 'r1-edited', version: null, parentMessageId: 'e1', createdAt: 8 },
    ];
    expect(versionsOf(edited, 'u1').map(m => m.id)).toEqual(['u1', 'e1']);
    // the follow-up turns stay unversioned
    expect(versionsOf(edited, 'u2').map(m => m.id)).toEqual(['u2']);
    // picking the edit swaps the slot content; the OLD branch's continuations
    // (u2 was a follow-up on the original version's reply) hide with it —
    // web parity: replaced turns' continuations hide with their branch.
    expect(walkDisplay(edited, { u1: 'e1' }).map(m => m.id)).toEqual(['u1', 'ae1']);
  });

  it('a stale phantom-era pick (a follow-up chosen as a "version") heals to no selection', () => {
    // persisted by the pre-fix build: u2 was picked as a "version" of u1
    expect(currentVersion(msgs, { u1: 'u2' }, msgs[0]).id).toBe('u1');
    expect(currentVersionIndex(msgs, { u1: 'u2' }, msgs[0])).toBe(0);
    // the walk ignores it too — main thread intact
    expect(walkDisplay(msgs, { u1: 'u2' }).map(m => m.id)).toEqual(['u1', 'a1', 'u2', 'a2', 'u3', 'a3']);
    // ...and the tip stays the deepest continuation
    expect(walkTipRow(msgs, { u1: 'u2' }).id).toBe('u3');
  });
});

describe('versionsOf / currentVersion', () => {
  const msgs = [
    { id: 'u1', role: 'user', content: 'orig', version: null },
    { id: 'u2', role: 'user', content: 'edit v1', parentMessageId: 'u1', version: 1, branchId: 'b1' },
    { id: 'u3', role: 'user', content: 'edit v2', parentMessageId: 'u1', version: 2, branchId: 'b2' },
  ];

  it('lists the original first, then edits by version asc', () => {
    expect(versionsOf(msgs, 'u1').map(m => m.id)).toEqual(['u1', 'u2', 'u3']);
  });

  it('resolves the selected version by server id; falls back to the row', () => {
    const select = { 'u1': 'u3' };
    expect(currentVersion(msgs, select, msgs[0]).content).toBe('edit v2');
    expect(currentVersion(msgs, {}, msgs[0]).id).toBe('u1');
    // dangling selection → fall back
    expect(currentVersion(msgs, { 'u1': 'gone' }, msgs[0]).id).toBe('u1');
    expect(currentVersionIndex(msgs, select, msgs[0])).toBe(2);
    expect(currentVersionIndex(msgs, {}, msgs[0])).toBe(0);
  });
});

  it('resolves the selected version by SERVER id while the row keeps its LOCAL .id (adoption remap)', () => {
    // Live session after stream.js adoption: the pick VALUE was remapped to
    // the edit row's server id, but the edit row keeps its local .id (no
    // re-keying). Match either identity or the selection silently drops.
    const msgs = [
      { id: 'u1', role: 'user', content: 'orig', version: null, serverId: 'srv-u1' },
      { id: 'local-e1', role: 'user', content: 'edit v1', parentMessageId: 'u1', version: 1, serverId: 'srv-e1' },
    ];
    expect(currentVersion(msgs, { 'srv-u1': 'srv-e1' }, msgs[0]).id).toBe('local-e1');
    // Local-id values (pre-adoption picks) still resolve:
    expect(currentVersion(msgs, { 'srv-u1': 'local-e1' }, msgs[0]).id).toBe('local-e1');
    // Dangling server id → fall back to the row.
    expect(currentVersion(msgs, { 'srv-u1': 'srv-gone' }, msgs[0]).id).toBe('u1');
  });

describe('walkDisplay — value-space id aliasing (live adoption remap)', () => {
  it('keeps the selected edit branch visible when the pick value is the edit row\'s SERVER id', () => {
    // sendEdit stores the pick keyed by the slot's persisted id, valued at
    // the edit row's LOCAL uuid; stream.js's adoption remap rewrites the
    // VALUE to the server id. The row keeps its local .id, so the walk
    // must match either identity (review regression: the branch vanished
    // from displayMessages until reload).
    const msgs = [
      { id: 'u1', role: 'user', content: 'orig', serverId: 'srv-u1' },
      { id: 'a1', role: 'assistant', content: 'resp1', parentMessageId: 'u1' },
      { id: 'local-e1', role: 'user', content: 'EDIT', parentMessageId: 'u1', version: 1, serverId: 'srv-e1' },
      { id: 'aEdit', role: 'assistant', content: 'resp1-edited', parentMessageId: 'local-e1' },
    ];
    const select = { 'srv-u1': 'srv-e1' };
    expect(walkDisplay(msgs, select).map(m => m.id)).toEqual(['u1', 'aEdit']);
    // Same slot resolved in walkTipRow: a follow-up send continues the
    // VIEWED version (the edit row), not the slot root.
    expect(walkTipRow(msgs, select).id).toBe('local-e1');
  });

  it('restores the main thread when the pick value names the slot root\'s server id', () => {
    const msgs = [
      { id: 'u1', role: 'user', content: 'orig', serverId: 'srv-u1' },
      { id: 'a1', role: 'assistant', content: 'resp1', parentMessageId: 'u1' },
      { id: 'local-e1', role: 'user', content: 'EDIT', parentMessageId: 'u1', version: 1, serverId: 'srv-e1' },
      { id: 'aEdit', role: 'assistant', content: 'resp1-edited', parentMessageId: 'local-e1' },
    ];
    // The remap can also set the pick VALUE to the slot root's server id
    // (e.g. the original re-selected after adoption) — no branch switch.
    expect(walkDisplay(msgs, { 'srv-u1': 'srv-u1' }).map(m => m.id)).toEqual(['u1', 'a1']);
  });
});

describe('walkDisplay', () => {
  it('keeps the linear main thread, skipping edit siblings entirely', () => {
    const msgs = [
      { id: 'u1', role: 'user', branchId: null },
      { id: 'a1', role: 'assistant', parentMessageId: 'u1', branchId: null },
      { id: 'u2', role: 'user', branchId: null },
      { id: 'u2e', role: 'user', parentMessageId: 'u2', version: 1, branchId: 'bx' },
      { id: 'a2', role: 'assistant', parentMessageId: 'u2', branchId: null },
    ];
    expect(walkDisplay(msgs, {}).map(m => m.id)).toEqual(['u1', 'a1', 'u2', 'a2']);
  });

  it('switches onto the selected edit branch and stays there', () => {
    const msgs = [
      { id: 'u1', role: 'user', branchId: null },
      { id: 'u2', role: 'user', branchId: null },
      { id: 'u2e', role: 'user', parentMessageId: 'u2', version: 1, branchId: 'bx' },
      { id: 'aEdit', role: 'assistant', parentMessageId: 'u2e', branchId: 'bx' },  // the fork's reply
      { id: 'aMain', role: 'assistant', parentMessageId: 'u2', branchId: null },   // the replaced turn's reply — hidden while the edit is selected
    ];
    expect(walkDisplay(msgs, { 'u2': 'u2e' }).map(m => m.id)).toEqual(['u1', 'u2', 'aEdit']);
  });

  // A long chat is served as the LATEST page, so the window starts mid-turn:
  // the user row that produced the newest assistant rows is on an older page.
  // Requiring a null parent as the entry point rendered such a chat BLANK
  // while every message sat in the payload (production: a 332-message chat).
  it('renders a paginated window whose turn root is on an older page', () => {
    const msgs = [
      { id: 'uOld', role: 'user', parentMessageId: 'uEvenOlder' },   // root off-page
      { id: 'a1', role: 'assistant', parentMessageId: 'uOld' },
      { id: 'u2', role: 'user', parentMessageId: 'uOld' },
      { id: 'a2', role: 'assistant', parentMessageId: 'u2' },
    ];
    expect(walkDisplay(msgs, {}).map(m => m.id)).toEqual(['uOld', 'a1', 'u2', 'a2']);
  });

  it('still renders run rows whose parent row is absent entirely', () => {
    const msgs = [
      { id: 'u1', role: 'user' },
      { id: 'a1', role: 'assistant', parentMessageId: 'u1' },
      { id: 'aOrphan', role: 'assistant', parentMessageId: null },
    ];
    expect(walkDisplay(msgs, {}).map(m => m.id)).toEqual(['u1', 'a1', 'aOrphan']);
  });
});

describe('walkDisplay — off-page run rows keep chronological order', () => {
  // Regression guard: opening a long chat pinned to the bottom showed a turn
  // from an hour earlier, with the real last message one row ABOVE it. A
  // paginated window's oldest row is typically the reply to a user turn on the
  // previous page, so it is an orphan; the walk appended orphans AFTER every
  // anchored turn, putting the oldest message last.
  const t = (m) => Date.parse(`2026-11-09T${m}Z`);

  it('places an orphan older than every anchored turn FIRST, not last', () => {
    const rows = [
      // Orphan: its parent user row lives on the previous page.
      { id: 'orphan', role: 'assistant', content: 'old reply', parentMessageId: 'off-page', createdAt: t('13:23:08') },
      { id: 'u1', role: 'user', content: 'q1', parentMessageId: 'off-page', createdAt: t('13:28:37') },
      { id: 'a1', role: 'assistant', content: 'answer 1', parentMessageId: 'u1', createdAt: t('13:28:57') },
      { id: 'u2', role: 'user', content: 'q2', parentMessageId: 'u1', createdAt: t('14:26:19') },
      { id: 'a2', role: 'assistant', content: 'final answer', parentMessageId: 'u2', createdAt: t('14:26:35') },
    ];
    const out = walkDisplay(rows, {});
    expect(out.map(m => m.id)).toEqual(['orphan', 'u1', 'a1', 'u2', 'a2']);
    // The whole point: the last row is the real last message.
    expect(out[out.length - 1].id).toBe('a2');
  });

  it('keeps an orphan newer than the anchored turns at the end', () => {
    const rows = [
      { id: 'u1', role: 'user', content: 'q1', parentMessageId: 'off-page', createdAt: t('13:00:00') },
      { id: 'a1', role: 'assistant', content: 'answer', parentMessageId: 'u1', createdAt: t('13:00:05') },
      { id: 'late', role: 'assistant', content: 'late orphan', parentMessageId: 'off-page', createdAt: t('15:00:00') },
    ];
    const out = walkDisplay(rows, {});
    expect(out.map(m => m.id)).toEqual(['u1', 'a1', 'late']);
  });
});

describe('normalizeHistoryRows', () => {
  it('picks PascalCase persisted fields and maps toolCalls to cards', () => {
    const rows = [{
      Role: 'assistant', Content: 'hi', ParentMessageId: null, BranchId: null, Version: null,
      Reasoning: 'the why behind hi', Model: 'ajelix-flash-vision',
      ToolCalls: [{ id: 't1', function: { name: 'web_search', arguments: '{}' } }],
    }];
    const out = normalizeHistoryRows(rows);
    expect(out[0]).toMatchObject({
      role: 'assistant', content: 'hi', parentMessageId: null, version: null,
      reasoning: 'the why behind hi', model: 'ajelix-flash-vision',   // PascalCase wire → camel read (reload regression guard)
    });
    expect(out[0].tools).toEqual([{
      id: 't1', name: 'web_search', status: 'completed', arguments: '{}', result: null,
    }]);
  });

  // A job completion wakes a turn by sending a user-role message nobody typed.
  // The marker round-trips as metadata.ToolName, so the reload path must keep
  // it — losing it turns the notice into a user bubble after a refresh.
  it('keeps the JobNotice marker through the PascalCase metadata roundtrip', () => {
    const rows = [{
      Role: 'user', Content: 'Background job job-1 finished.',
      ToolName: 'JobNotice', ParentMessageId: null,
    }];
    const out = normalizeHistoryRows(rows);
    expect(out[0]).toMatchObject({ role: 'user', name: 'JobNotice' });
  });

  it('folds persisted tool-result rows into the preceding assistant card', () => {
    const rows = [
      { Role: 'assistant', Content: '', ToolCalls: [{ id: 'tc1', function: { name: 'sql', arguments: '{}' } }] },
      { Role: 'tool', ToolCallId: 'tc1', Content: '[{"n":2}]', Name: 'sql' },
    ];
    const out = normalizeHistoryRows(rows);
    expect(out).toHaveLength(1);
    expect(out[0].tools[0]).toMatchObject({ id: 'tc1', status: 'completed', result: '[{"n":2}]' });
  });

  it('creates a completed card when the tool row references an unknown call', () => {
    const rows = [
      { Role: 'assistant', Content: '', ToolCalls: [] },
      { Role: 'tool', ToolCallId: 'tc-x', Content: 'raw', Name: 'unknown_tool' },
    ];
    const out = normalizeHistoryRows(rows);
    expect(out).toHaveLength(1);
    expect(out[0].tools[0]).toMatchObject({ id: 'tc-x', name: 'unknown_tool', status: 'completed', result: 'raw' });
  });

  it('marks interrupted tool and subagent results as cancelled instead of completed', () => {
    const rows = [
      { Role: 'assistant', Content: '', ToolCalls: [{ id: 'sub-1', function: { name: 'subagent', arguments: '{}' } }] },
      { Role: 'tool', ToolCallId: 'sub-1', Content: 'Subagent execution was interrupted (app closed before it finished).', Name: 'subagent' },
    ];
    const out = normalizeHistoryRows(rows);
    expect(out).toHaveLength(1);
    expect(out[0].tools[0]).toMatchObject({ id: 'sub-1', name: 'subagent', status: 'cancelled' });
  });

  it('sorts persisted rows chronologically by CreatedAt', () => {
    const rows = [
      { Role: 'user', Content: 'later', CreatedAt: '2026-09-08T12:00:00Z' },
      { Role: 'user', Content: 'earlier', CreatedAt: '2026-09-08T11:00:00Z' },
    ];
    expect(normalizeHistoryRows(rows).map(r => r.content)).toEqual(['earlier', 'later']);
  });
});

describe('mergeTurns', () => {
  it('folds multi-iteration assistant rows into ONE row: tools collected, text concatenated', () => {
    const rows = [
      { id: 'u1', role: 'user', content: 'q', branchId: null },
      { id: 'a1', role: 'assistant', content: 'first', tools: [{ id: 't1', status: 'completed' }], toolCalls: [], branchId: null },
      { id: 'a2', role: 'assistant', content: 'second', tools: [{ id: 't2', status: 'completed' }], toolCalls: [], branchId: null },
    ];
    const out = mergeTurns(rows);
    expect(out.map(m => m.id)).toEqual(['u1', 'a1']);
    expect(out[1].content).toBe('first\n\nsecond');
    expect(out[1].tools.map(t => t.id)).toEqual(['t1', 't2']);
  });

  it('never folds across branches (edit forks stay separate for the arrows)', () => {
    const rows = [
      { id: 'a1', role: 'assistant', content: 'main', tools: [], branchId: null },
      { id: 'a2', role: 'assistant', content: 'fork', tools: [], branchId: 'bx' },
      { id: 'a3', role: 'assistant', content: 'fork2', tools: [], branchId: 'bx' },
    ];
    const out = mergeTurns(rows);
    expect(out.map(m => m.id)).toEqual(['a1', 'a2']);
    expect(out[2]).toBeUndefined();
    expect(out[1].content).toBe('fork\n\nfork2');
  });

  it('drops standalone tool rows already consumed by normalization', () => {
    const rows = [
      { id: 'a1', role: 'assistant', content: 'x', tools: [], branchId: null },
      { id: 't1', role: 'tool', toolCallId: 'tc1', content: 'r', branchId: null },
    ];
    expect(mergeTurns(rows).map(m => m.id)).toEqual(['a1']);
  });
});

describe('loadHistoryRows (full pipeline)', () => {
  it('normalize → merge, end to end', () => {
    const raw = [
      { Role: 'assistant', Content: 'step one', ToolCalls: [{ id: 'tc1', function: { name: 'web', arguments: '{}' } }], CreatedAt: '2026-09-08T12:00:00Z' },
      { Role: 'tool', ToolCallId: 'tc1', Content: 'result', Name: 'web', CreatedAt: '2026-09-08T12:00:01Z' },
      { Role: 'assistant', Content: 'step two', ToolCalls: [], CreatedAt: '2026-09-08T12:00:02Z' },
    ];
    const out = loadHistoryRows(raw);
    expect(out).toHaveLength(1);
    expect(out[0].content).toBe('step one\n\nstep two');
    expect(out[0].tools[0].result).toBe('result');
  });

  it('turns persisted agent-only attachment notes into filename chips without sandbox paths', () => {
    const raw = [{
      Role: 'user',
      Content: '[Attached files — read them with your file tools]\n/mnt/workspace/chat-attachments/gadaPārskats -(viss).pdf (gadaPārskats -(viss).pdf)\n\nanalyze',
      CreatedAt: '2026-11-04T12:00:00Z',
    }];

    const out = loadHistoryRows(raw);

    expect(out[0].content).toBe('analyze');
    expect(out[0].files).toEqual([{
      filename: 'gadaPārskats -(viss).pdf',
      storagePath: 'chat-attachments/gadaPārskats -(viss).pdf',
    }]);
    expect(out[0].content).not.toContain('/mnt/workspace');
    expect(out[0].content).not.toContain('read them with your file tools');
  });
});

describe('id-space mismatch (live session vs persisted ids) — issue 6 regression', () => {
  // Live session rows: optimistic LOCAL uuids; the server id rides as
  // `serverId` after message_start adoption. A follow-up send parents the
  // NEW user row to the tip's PERSISTED id (wire contract) while the slot
  // root lives under its LOCAL id. The walk must resolve edges under either
  // identity — pre-fix the whole follow-up turn (user row AND its finalized
  // reply) was invisible until a reload re-normalized ids.
  const liveSession = [
    { id: 'local-A', role: 'user', content: 'first', parentMessageId: null, serverId: 'srv-1', createdAt: 1 },
    { id: 'local-B', role: 'assistant', content: 'reply 1', parentMessageId: 'local-A', createdAt: 2 },
    { id: 'local-C', role: 'user', content: 'second', parentMessageId: 'srv-1', serverId: 'srv-3', createdAt: 3 },
    { id: 'local-D', role: 'assistant', content: 'reply 2', parentMessageId: 'local-C', createdAt: 4 },
  ];

  it('walkDisplay emits a follow-up turn parented to the slot server id', () => {
    expect(walkDisplay(liveSession, {}).map(m => m.id)).toEqual(['local-A', 'local-B', 'local-C', 'local-D']);
  });

  it('walkTipRow continues from the newest visible user row across mixed ids', () => {
    expect(walkTipRow(liveSession, {}).id).toBe('local-C');
  });

  it('heals a session whose new row has no serverId yet (mid-stream adoption)', () => {
    const mid = [
      { id: 'local-A', role: 'user', content: 'first', parentMessageId: null, serverId: 'srv-1', createdAt: 1 },
      { id: 'local-B', role: 'assistant', content: 'reply 1', parentMessageId: 'local-A', createdAt: 2 },
      { id: 'local-C', role: 'user', content: 'second', parentMessageId: 'srv-1', createdAt: 3 },
    ];
    expect(walkDisplay(mid, {}).map(m => m.id)).toEqual(['local-A', 'local-B', 'local-C']);
    expect(walkTipRow(mid, {}).id).toBe('local-C');
  });

  it('pure server-id rows (reload) behave identically — alias map is additive', () => {
    const reloaded = [
      { id: 'srv-1', role: 'user', content: 'first', parentMessageId: null, createdAt: 1 },
      { id: 'srv-2', role: 'assistant', content: 'reply 1', parentMessageId: 'srv-1', createdAt: 2 },
      { id: 'srv-3', role: 'user', content: 'second', parentMessageId: 'srv-1', createdAt: 3 },
      { id: 'srv-4', role: 'assistant', content: 'reply 2', parentMessageId: 'srv-3', createdAt: 4 },
    ];
    expect(walkDisplay(reloaded, {}).map(m => m.id)).toEqual(['srv-1', 'srv-2', 'srv-3', 'srv-4']);
    expect(walkTipRow(reloaded, {}).id).toBe('srv-3');
  });
});

describe('retryForkTarget', () => {
  const base = [
    { id: 'A', role: 'user', content: 'hey', parentMessageId: null, version: null },
    { id: 'R1', role: 'assistant', content: 'Hey! What are we working on today?', parentMessageId: 'A' },
    { id: 'E', role: 'user', content: 'hey (resend)', parentMessageId: 'A', version: 1 },
    { id: 'R2', role: 'assistant', content: 'Hey again.', parentMessageId: 'E' },
  ];

  it('retry on an ASSISTANT row forks under the producing turn\'s SLOT ROOT, not the assistant (2026-09-19: resend appended with no branch)', () => {
    // R2 is the finalized run of the resend; clicking Retry on it must fork
    // under A (the slot root) — under E would nest invisibly.
    expect(retryForkTarget(base, base[3]).id).toBe('A');
  });

  it('retry on an EDIT user row also resolves to the slot root', () => {
    expect(retryForkTarget(base, base[2]).id).toBe('A');
  });

  it('retry on a plain user row is its own slot root', () => {
    expect(retryForkTarget(base, base[0]).id).toBe('A');
  });

  it('rendered clone (displayOf) resolves straight to the slot root', () => {
    const clone = { ...base[2], displayOf: 'A' };
    expect(retryForkTarget(base, clone).id).toBe('A');
  });

  it('id-space alias: assistant row referenced by its server id edges to the user turn', () => {
    const aliased = [
      { id: 'locA', role: 'user', content: 'hey', serverId: 'srvA', parentMessageId: null, version: null },
      { id: 'locR1', role: 'assistant', content: 'reply', serverId: 'srvR1', parentMessageId: 'locA' },
    ];
    const clicked = { id: 'srvR1', role: 'assistant', content: 'reply' };
    expect(retryForkTarget(aliased, clicked).id).toBe('locA');
  });

  it('orphaned row (no resolvable parent) returns null rather than forking under garbage', () => {
    expect(retryForkTarget(base, { id: 'ghost', role: 'assistant', content: 'x', parentMessageId: 'nope' })).toBeNull();
  });

  it('parent cycle does not hang the climb', () => {
    const cyc = [
      { id: 'a', role: 'assistant', parentMessageId: 'b' },
      { id: 'b', role: 'assistant', parentMessageId: 'a' },
    ];
    expect(retryForkTarget(cyc, cyc[0])).toBeNull();
  });
});
