import { describe, it, expect } from 'vitest';
import { walkDisplay, childrenOf, versionsOf } from '../utils/history.js';

// ─── THE ONE WALK — pure parent-edge semantics (post branchId retirement) ───
// Every run row carries parentMessageId = the user row it answers (server
// stamps live; backfill stamped history). User edit rows are slot variants
// under their parent slot. NULL parent on a USER row = top-level; NULL on a
// run row never occurs post-backfill.
describe('walk: tree contract', () => {
  it('plain turn: user row + its run rows inline', () => {
    const msgs = [
      { id: 'u1', role: 'user', content: 'hi', parentMessageId: null },
      { id: 'r1', role: 'assistant', content: 'reply', parentMessageId: 'u1' },
      { id: 'r2', role: 'tool', content: 'tool result', parentMessageId: 'u1' },
    ];
    expect(walkDisplay(msgs, {}).map(r => r.id)).toEqual(['u1', 'r1', 'r2']);
  });

  it('two turns in arrival order, each reply after its user row', () => {
    const msgs = [
      { id: 'u1', role: 'user', content: 'q1', parentMessageId: null },
      { id: 'r1', role: 'assistant', content: 'a1', parentMessageId: 'u1' },
      { id: 'u2', role: 'user', content: 'q2', parentMessageId: null },
      { id: 'r2', role: 'assistant', content: 'a2', parentMessageId: 'u2' },
    ];
    expect(walkDisplay(msgs, {}).map(r => r.id)).toEqual(['u1', 'r1', 'u2', 'r2']);
  });

  it('run rows attach to THEIR turn, not the next one', () => {
    const msgs = [
      { id: 'u1', role: 'user', content: 'q1', parentMessageId: null },
      { id: 'r1', role: 'assistant', content: 'a1', parentMessageId: 'u1' },
      { id: 'u2', role: 'user', content: 'q2', parentMessageId: null },
      { id: 'r2', role: 'assistant', content: 'a2', parentMessageId: 'u2' },
    ];
    const rows = walkDisplay(msgs, {});
    // a1 lands between u1 and u2 (not after u2):
    expect(rows.map(r => r.id)).toEqual(['u1', 'r1', 'u2', 'r2']);
    expect(rows[1].id).toBe('r1');
  });
});

describe('walk: edit slots + selected versions', () => {
  const msgs = [
    { id: 'u1', role: 'user', content: 'orig', parentMessageId: null },
    { id: 'a1', role: 'assistant', content: 'reply-orig', parentMessageId: 'u1' },
    { id: 'e1', role: 'user', content: 'EDITED', parentMessageId: 'u1', version: 1 },
    { id: 'a2', role: 'assistant', content: 'reply-edited', parentMessageId: 'e1' },
  ];

  it('no selection: original turn visible, fork hidden', () => {
    expect(walkDisplay(msgs, {}).map(r => r.id)).toEqual(['u1', 'a1']);
  });

  it('selection: walk follows the chain, edit reply follows the slot', () => {
    // The walk emits the ORIGINAL slot row; the render layer swaps content
    // via currentVersion. The selected edit's reply follows the slot.
    const rows = walkDisplay(msgs, { u1: 'e1' });
    const ids = rows.map(r => r.id);
    expect(ids).toEqual(['u1', 'a2']);
    expect(ids).not.toContain('a1');   // replaced turn hidden
  });

  it('switching selection back restores the original turn', () => {
    const rows = walkDisplay(msgs, { u1: 'u1' });
    expect(rows.map(r => r.id)).toEqual(['u1', 'a1']);
  });

  it('nested edits: selecting the deeper edit descends the chain', () => {
    const nested = [
      ...msgs,
      { id: 'e2', role: 'user', content: 'EDITED2', parentMessageId: 'e1', version: 1 },
      { id: 'a3', role: 'assistant', content: 'reply-e2', parentMessageId: 'e2' },
    ];
    const rows = walkDisplay(nested, { u1: 'e1', e1: 'e2' });
    // chain end = e2 → its reply visible; a2 (e1's reply) hidden (replaced)
    expect(rows.map(r => r.id)).toEqual(['u1', 'a3']);
  });
});

describe('walk: invariants', () => {
  it('run rows never surface as version siblings', () => {
    const msgs = [
      { id: 'u1', role: 'user', content: 'hi', parentMessageId: null },
      { id: 'r1', role: 'assistant', content: 'reply', parentMessageId: 'u1' },
    ];
    expect(childrenOf(msgs, 'u1')).toEqual([]);
    expect(versionsOf(msgs, 'u1').map(m => m.id)).toEqual(['u1']);
  });

  it('cycle guard: a parent loop cannot hang the walk', () => {
    const msgs = [
      { id: 'u1', role: 'user', content: 'a', parentMessageId: null },
      { id: 'e1', role: 'user', content: 'b', parentMessageId: 'u1' },
    ];
    // e1 selected, and u1's selection points back at e1 — no hang, no dupes:
    const rows = walkDisplay(msgs, { u1: 'e1', e1: 'u1' });
    expect(rows.length).toBeLessThanOrEqual(2);
  });
});

