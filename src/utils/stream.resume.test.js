import { describe, it, expect } from 'vitest';
import { createStreamDraft, handleStreamEvent } from './stream.js';

/**
 * The resume replay must rebuild EVERY tool card in the run, not just the last
 * iteration's.
 *
 * A refresh mid-run re-attaches SSE at the resume cursor. message_start is
 * emitted per ITERATION (AgentLoop re-emits it at the top of each loop pass),
 * so the old cursor — the NEWEST message_start — anchored the replay at the
 * last iteration and every earlier tool call vanished from the transcript
 * (user-reported 2026-11-08: "tool calls disappear in the middle, and it only
 * repeats from the current point, not the entire run").
 *
 * The server fix anchors on the run's FIRST message_start. These tests prove
 * that replaying from the run's head rebuilds all cards, and pin the contrast
 * with the old behaviour so the regression cannot come back silently.
 */

function replay(events) {
  const draft = createStreamDraft();
  for (const [type, payload] of events) {
    handleStreamEvent(draft, type, typeof payload === 'string' ? payload : JSON.stringify(payload));
  }
  return draft;
}

// A run with two tool turns: message_start, tool call, tool done, message_start
// (iteration 1), tool call, tool done, message_start (iteration 2), final text.
const RUN = [
  ['message_start', { userMessageId: 'u1' }],
  ['content', { content: 'Setting up the plan:' }],
  ['tool_executing', { toolCallId: 't1', tool: 'bash', arguments: '{}' }],
  ['tool_complete', { toolCallId: 't1', tool: 'bash', result: 'ok' }],
  ['message_start', { userMessageId: 'u1' }],           // iteration 1
  ['content', { content: 'Now reading the file.' }],
  ['tool_executing', { toolCallId: 't2', tool: 'read_file', arguments: '{}' }],
  ['tool_complete', { toolCallId: 't2', tool: 'read_file', result: 'ok' }],
  ['message_start', { userMessageId: 'u1' }],           // iteration 2
  ['content', { content: 'Done.' }],
];

describe('resume replay from the run head', () => {
  it('rebuilds every tool card across all iterations', () => {
    const draft = replay(RUN);
    const tools = draft.currentPlaceholder.value?.tools ?? [];
    const ids = tools.map((t) => t.id).sort();

    expect(ids).toEqual(['t1', 't2']);
    expect(tools.every((t) => t.status === 'completed')).toBe(true);
  });

  it('concatenates the prose from every iteration', () => {
    const draft = replay(RUN);
    const text = draft.streamContent.value + (draft.currentPlaceholder.value?.content ?? '');

    expect(text).toContain('Setting up the plan:');
    expect(text).toContain('Now reading the file.');
    expect(text).toContain('Done.');
  });

  it('keeps ONE placeholder for the whole run despite repeated message_start', () => {
    const draft = replay(RUN);
    // The run renders as a single row; per-iteration starts must not spawn rows.
    expect(draft.messages.value.filter((m) => m.role === 'assistant').length).toBeLessThanOrEqual(1);
    expect(draft.currentPlaceholder.value).toBeTruthy();
  });

  it('replaying only the last iteration loses the earlier cards (the old bug)', () => {
    // What the previous cursor produced: start at the NEWEST message_start.
    const lastIterationOnly = RUN.slice(RUN.length - 2);
    const draft = replay([['message_start', { userMessageId: 'u1' }], ...lastIterationOnly]);

    const ids = (draft.currentPlaceholder.value?.tools ?? []).map((t) => t.id);
    expect(ids).toEqual([]);              // t1 and t2 are gone
    expect(draft.streamContent.value).toContain('Done.');
    expect(draft.streamContent.value).not.toContain('Setting up the plan:');
  });
});
