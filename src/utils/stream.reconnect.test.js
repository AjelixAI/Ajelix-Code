// Tier 1 stability fixes — regression specs.
// 1) stream_reset wipes the stale partial so retry tokens don't append to it.
// 2) finalizePlaceholder drops placeholders with nothing to show (reconnect
//    race: history finalized while the replay's [DONE] still arrives — an
//    empty assistant bubble would otherwise surface).
// 3) store-level attach contract lives in stores/chat.reconnect.test.js.
import { describe, it, expect } from 'vitest';
import {
  createStreamDraft, startStreamPlaceholder, finalizePlaceholder,
  handleStreamEvent,
} from './stream.js';

function freshDraft() {
  const draft = createStreamDraft();
  startStreamPlaceholder(draft);
  return draft;
}

describe('stream_reset wipe', () => {
  it('clears buffered and row-embedded partial content, keeps row streaming', () => {
    const draft = freshDraft();
    handleStreamEvent(draft, 'message_start', JSON.stringify({ iteration: 1 }), {});
    handleStreamEvent(draft, 'content', JSON.stringify({ content: 'partial answer that is stale' }), {});
    handleStreamEvent(draft, 'tool_executing', JSON.stringify({ toolCallId: 't1', tool: 'read_file', arguments: '{}' }), {});
    expect(draft.streamContent.value).not.toBe(''); // precondition: partial is buffered

    handleStreamEvent(draft, 'stream_reset', JSON.stringify({ reason: 'timeout' }), {});

    expect(draft.streamContent.value).toBe('');
    expect(draft.streamReasoning.value).toBe('');
    const ph = draft.currentPlaceholder.value;
    expect(ph).not.toBeNull();
    expect(ph.content).toBe('');
    expect(ph.reasoning).toBe('');
    expect(ph.tools).toEqual([]);
    expect(ph.isStreaming).toBe(true); // still streaming — retry continues in this row
  });

  it('retry tokens append to a clean slate, not the stale partial', () => {
    const draft = freshDraft();
    handleStreamEvent(draft, 'content', JSON.stringify({ content: 'stale' }), {});
    handleStreamEvent(draft, 'stream_reset', JSON.stringify({}), {});
    handleStreamEvent(draft, 'message_start', JSON.stringify({}), {}); // retry iteration
    handleStreamEvent(draft, 'content', JSON.stringify({ content: 'good' }), {});

    // buffers are transport-agnostic; the row is clean until finalize flushes
    expect(draft.streamContent.value).toBe('good');
    finalizePlaceholder(draft);
    expect(draft.messages.value).toHaveLength(1);
    expect(draft.messages.value[0].content).toBe('good'); // no "stalegood" gluing
  });
});

describe('empty placeholder drop on reconnect [DONE]', () => {
  it('drops a placeholder with nothing streamed', () => {
    const draft = freshDraft();
    finalizePlaceholder(draft); // replay [DONE] arrived with nothing to rebuild
    expect(draft.currentPlaceholder.value).toBeNull();
    expect(draft.messages.value).toHaveLength(0);
  });

  it('still pushes a partial with content (cancel/timeout preserve semantics)', () => {
    const draft = draft_withPartial();
    finalizePlaceholder(draft);
    expect(draft.messages.value).toHaveLength(1);
    expect(draft.messages.value[0].content).toBe('partial kept');
  });

  it('pushes a placeholder that only has tool cards (no text)', () => {
    const draft = freshDraft();
    handleStreamEvent(draft, 'tool_complete', JSON.stringify({ toolCallId: 't9', toolCallId2: undefined, result: 'ok' }), {});
    // tool_complete alone doesn't create a card; use executing on a fresh draft
    const d2 = freshDraft();
    handleStreamEvent(d2, 'tool_executing', JSON.stringify({ toolCallId: 't9', tool: 'run_sql', arguments: '{}' }), {});
    finalizePlaceholder(d2);
    expect(d2.messages.value).toHaveLength(1);
    expect(d2.messages.value[0].tools).toHaveLength(1);
    expect(d2.messages.value[0].tools[0].name).toBe('run_sql');
  });

  function draft_withPartial() {
    const draft = freshDraft();
    handleStreamEvent(draft, 'content', JSON.stringify({ content: 'partial kept' }), {});
    return draft;
  }
});
