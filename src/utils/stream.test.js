// Pure SSE state-machine tests — the stability contract of the chat client.
// A `draft` is plain refs (createStreamDraft); every transition in the reducer
// is asserted against the invariants documented in utils/stream.js.

import { describe, it, expect, vi } from 'vitest';
import { ref } from 'vue';
import { createStreamDraft, startStreamPlaceholder, handleStreamEvent, finalizePlaceholder, flushBuffers } from './stream.js';
import { walkDisplay } from './history.js';

const content = (raw) => JSON.stringify({ content: raw });

describe('finalize settles tools the run never finished', () => {
  // Regression guard: stopping a run mid-tool left the group header spinner
  // and "Asking you · step 5 of 5" animating forever. The group derives
  // 'running' from a tool's status, and a cancelled run leaves its last tool in
  // 'executing' — finalize cleared the placeholder's own flags but not those.
  it('marks executing and pending tools as cancelled', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    const p = d.currentPlaceholder.value;
    p.tools = [
      { id: 'a', name: 'read_file', status: 'completed' },
      { id: 'b', name: 'bash', status: 'executing' },
      { id: 'c', name: 'write_file', status: 'pending' },
    ];
    finalizePlaceholder(d);
    const row = d.messages.value.at(-1);
    expect(row.tools.map(t => t.status)).toEqual(['completed', 'cancelled', 'cancelled']);
    // The live flag is off, so nothing renders as streaming either.
    expect(row.isStreaming).toBe(false);
  });

  it('leaves already-settled tools untouched', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    d.currentPlaceholder.value.tools = [
      { id: 'a', name: 'bash', status: 'error' },
      { id: 'b', name: 'read_file', status: 'completed' },
    ];
    finalizePlaceholder(d);
    expect(d.messages.value.at(-1).tools.map(t => t.status)).toEqual(['error', 'completed']);
  });
});

describe('stream reducer — buffer invariants', () => {
  it('never writes tokens into messages — only the stream buffer', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    handleStreamEvent(d, 'content', content('Hello'));
    handleStreamEvent(d, 'content', content(' world'));
    expect(d.messages.value).toHaveLength(0);
    expect(d.currentPlaceholder.value.content).toBe('');
    expect(d.streamContent.value).toBe('Hello world');
  });

  it('finalize flushes buffers into the message and detaches the placeholder (no stale text)', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    handleStreamEvent(d, 'content', content('a'));
    handleStreamEvent(d, 'reasoning', JSON.stringify({ reasoning: 'r1' }));
    finalizePlaceholder(d);
    expect(d.messages.value).toHaveLength(1);
    expect(d.messages.value[0].content).toBe('a');
    expect(d.messages.value[0].reasoning).toBe('r1');
    expect(d.messages.value[0].isStreaming).toBe(false);
    expect(d.currentPlaceholder.value).toBeNull();
    expect(d.streamContent.value).toBe('');
    expect(d.streamReasoning.value).toBe('');
  });

  it('flushBuffers targets an explicit message and clears the buffers', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'content', content('x'));
    const target = { content: '', reasoning: '' };
    flushBuffers(d, target);
    expect(target.content).toBe('x');
    expect(d.streamContent.value).toBe('');
  });

  it('message_start creates a placeholder only when none exists (multi-iteration)', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    const first = d.currentPlaceholder.value;
    handleStreamEvent(d, 'content', content('iteration 1'));
    // second iteration — SAME row continues
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    expect(d.currentPlaceholder.value).toBe(first);
    // iteration seam: live path joins iterations with a paragraph break, matching
    // the reload path (history.js mergeTurns joins per-iteration rows with '\n\n')
    expect(d.streamContent.value).toBe('iteration 1\n\n');
    // and the iteration-1 text is NOT lost until finalize
    finalizePlaceholder(d);
    expect(d.messages.value[0].content).toBe('iteration 1\n\n');
  });

  it('iteration seam does not add a separator when the text already ends with a newline', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    handleStreamEvent(d, 'content', content('ended with break\n'));
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    expect(d.streamContent.value).toBe('ended with break\n');
  });

  it('iteration seam does not fire on the FIRST message_start (no prior text)', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    expect(d.streamContent.value).toBe('');
    handleStreamEvent(d, 'content', content('first words'));
    expect(d.streamContent.value).toBe('first words');
  });

  it('message_start after finalize starts a FRESH run — no seam into the finished one', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    handleStreamEvent(d, 'content', content('iteration 1'));
    finalizePlaceholder(d);
    expect(d.currentPlaceholder.value).toBeNull();
    // New run: fresh placeholder, empty buffer — the seam must not reach back
    // into the previous run's finalized row.
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    expect(d.currentPlaceholder.value).not.toBeNull();
    expect(d.currentPlaceholder.value.content).toBe('');
    expect(d.streamContent.value).toBe('');
  });

  it('message_start syncs the SERVER id onto the last user row without re-keying', () => {
    const d = createStreamDraft();
    d.messages.value.push({ id: 'local-1', role: 'user', content: 'q' });
    startStreamPlaceholder(d, { answerTo: d.messages.value[0] });   // live send: store creates the placeholder first
    handleStreamEvent(d, 'message_start', JSON.stringify({ userMessageId: 'srv-42' }));
    expect(d.messages.value[0].serverId).toBe('srv-42');
    expect(d.messages.value[0].id).toBe('local-1');       // row key untouched → no remount
    expect(d.messages.value[0].content).toBe('q');
  });

  it('message_start adoption targets the newest UN-adopted user row', () => {
    // The run's optimistic row is always the newest user row without a
    // serverId (follow-ups drain after 'done', so rows never interleave
    // mid-run). Already-adopted rows keep their identity.
    const d = createStreamDraft();
    d.messages.value.push(
      { id: 'local-1', role: 'user', content: 'q1', serverId: 'srv-9' },
      { id: 'local-2', role: 'user', content: 'q2' },
    );
    startStreamPlaceholder(d, { answerTo: d.messages.value[1] });   // live send
    handleStreamEvent(d, 'message_start', JSON.stringify({ userMessageId: 'srv-1' }));
    expect(d.messages.value[1].serverId).toBe('srv-1');   // q2 (the run's row) adopted
    expect(d.messages.value[0].serverId).toBe('srv-9');   // q1 untouched
  });

  it('message_start adoption re-keys version picks to the server id (reload survival)', () => {
    // sendEdit flow: the run's message_start carries the EDIT row's server
    // id. The edit row is adopted; the slot pick's VALUE must follow it —
    // after a reload rows carry server ids and a pick pointing at the
    // local uuid would dangle (version selection silently resets).
    const d = createStreamDraft();
    d.selectedVersions = ref({ 'slot-1': 'local-e1' });
    d.messages.value.push(
      { id: 'slot-1', role: 'user', content: 'q' },
      { id: 'local-e1', role: 'user', content: 'edit', parentMessageId: 'slot-1', version: 1 },
    );
    startStreamPlaceholder(d, { answerTo: d.messages.value[1] });   // live send
    handleStreamEvent(d, 'message_start', JSON.stringify({ userMessageId: 'srv-edit' }));
    expect(d.selectedVersions.value).toEqual({ 'slot-1': 'srv-edit' });
  });

  it('message_start adoption follows the placeholder answerTo edge', () => {
    const d = createStreamDraft();
    const userRow = { id: 'local-1', role: 'user', content: 'q' };
    d.messages.value.push(userRow);
    startStreamPlaceholder(d, { answerTo: userRow });               // live send
    handleStreamEvent(d, 'message_start', JSON.stringify({ userMessageId: 'srv-1' }));
    const ph = d.currentPlaceholder.value;
    expect(ph.answerTo.id).toBe('local-1');               // the run's row (reactive proxy of it)
    expect(ph.answerTo.serverId).toBe('srv-1');           // adoption stamped the persisted id
    handleStreamEvent(d, 'content', content('answer'));   // non-empty: finalize must push, not drop
    finalizePlaceholder(d);
    expect(d.messages.value.find(m => m.role === 'assistant').parentMessageId).toBe('srv-1');
  });

  it('message_start WITHOUT a store placeholder (reconnect replay) parents to the restored run row', () => {
    // loadHistory restored rows carry the server id AS .id. The reducer-created
    // placeholder must take answerTo from that row — a parentless finalized
    // reply is dropped by walkDisplay (the vanish-at-reconnect bug).
    const d = createStreamDraft();
    d.messages.value.push(
      { id: 'srv-1', role: 'user', content: 'q' },
      { id: 'srv-2', role: 'user', content: 'older turn', parentMessageId: 'srv-1' },
    );
    handleStreamEvent(d, 'message_start', JSON.stringify({ userMessageId: 'srv-1' }));
    expect(d.currentPlaceholder.value.answerTo.id).toBe('srv-1');
    handleStreamEvent(d, 'content', content('replayed answer'));
    finalizePlaceholder(d);
    const reply = d.messages.value.find(m => m.role === 'assistant');
    expect(reply.parentMessageId).toBe('srv-1');
    // And the walk emits the reply (parent resolves):
    const walk = walkDisplay(d.messages.value, {});
    expect(walk.map(r => r.id)).toContain('srv-1');
    expect(walk.some(r => r.role === 'assistant' && r.parentMessageId === 'srv-1')).toBe(true);
  });

  it('message_start adoption does not corrupt a restored row when userMessageId matches nothing', () => {
    const d = createStreamDraft();
    d.messages.value.push({ id: 'srv-1', role: 'user', content: 'q' });
    handleStreamEvent(d, 'message_start', JSON.stringify({ userMessageId: 'srv-1' }));
    // Row already carries the id (priority 1 match) — no destructive change.
    expect(d.messages.value[0].serverId).toBeUndefined();
  });

  it('replay adoption stamps a foreign server id on NOTHING (priority 2 gated on live send)', () => {
    // Stale event from a superseded run: the replayed userMessageId matches
    // no row, restored rows all carry server ids, but an optimistic row
    // exists (follow-up typed while disconnected). Without the gate,
    // priority-2 would stamp 'srv-UNRELATED' onto it and finalize would
    // permanently parent the reply to that turn.
    const d = createStreamDraft();
    d.messages.value.push(
      { id: 'srv-1', role: 'user', content: 'q', serverId: 'srv-1' },
      { id: 'local-2', role: 'user', content: 'optimistic follow-up' },
    );
    handleStreamEvent(d, 'message_start', JSON.stringify({ userMessageId: 'srv-UNRELATED' }));
    expect(d.messages.value[1].serverId).toBeUndefined();  // NO adoption — replay
    // The reply still parents correctly (reconnect replay branch, priority-1 miss):
    handleStreamEvent(d, 'content', content('replayed answer'));
    finalizePlaceholder(d);
    const reply = d.messages.value.find(m => m.role === 'assistant');
    expect(reply.parentMessageId).toBeUndefined();         // parentless (walk drops it) — no wrong turn claimed
  });

  it('replay adoption still resolves the EXACT restored row (priority 1 unaffected)', () => {
    const d = createStreamDraft();
    d.messages.value.push(
      { id: 'srv-1', role: 'user', content: 'q', serverId: 'srv-1' },
      { id: 'local-2', role: 'user', content: 'optimistic follow-up' },
    );
    handleStreamEvent(d, 'message_start', JSON.stringify({ userMessageId: 'srv-1' }));
    expect(d.currentPlaceholder.value.answerTo.id).toBe('srv-1');
    handleStreamEvent(d, 'content', content('replayed answer'));
    finalizePlaceholder(d);
    expect(d.messages.value.find(m => m.role === 'assistant').parentMessageId).toBe('srv-1');
  });
});

describe('stream reducer — tool card lifecycle', () => {
  it('tool_call_delta → pending slot, tool_executing upgrades in place, tool_complete seals it', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    handleStreamEvent(d, 'tool_call_delta', JSON.stringify({ index: 0, tool: 'web_search', argumentsSoFar: '{"q":"aj' }));
    let ph = d.currentPlaceholder.value;
    expect(ph.tools).toHaveLength(1);
    expect(ph.tools[0]).toMatchObject({ id: 'delta-0', name: 'web_search', status: 'pending' });
    expect(ph.generatingTool).toBe('web_search');          // "Writing tool …" label
    expect(ph.awaitingNextTurn).toBe(false);

    handleStreamEvent(d, 'tool_executing', JSON.stringify({ toolCallId: 'tc-9', tool: 'web_search', arguments: { q: 'ajelix' } }));
    ph = d.currentPlaceholder.value;
    expect(ph.tools).toHaveLength(1);                      // ONE card — upgraded, not appended
    expect(ph.tools[0]).toMatchObject({ id: 'tc-9', status: 'executing' });
    expect(ph.generatingTool).toBeNull();

    handleStreamEvent(d, 'tool_complete', JSON.stringify({ toolCallId: 'tc-9', result: '{"n":2}' }));
    ph = d.currentPlaceholder.value;
    expect(ph.tools[0]).toMatchObject({ id: 'tc-9', status: 'completed', result: '{"n":2}' });
  });

  it('tool_executing without a pending delta appends a fresh executing card', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    handleStreamEvent(d, 'tool_executing', JSON.stringify({ toolCallId: 'tc-1', tool: 'sql', arguments: 'SELECT 1' }));
    expect(d.currentPlaceholder.value.tools).toHaveLength(1);
    expect(d.currentPlaceholder.value.tools[0]).toMatchObject({ id: 'tc-1', status: 'executing' });
  });

  it('replayed tool_executing with the same toolCallId does not duplicate an existing card', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    handleStreamEvent(d, 'tool_executing', JSON.stringify({ toolCallId: 'tc-dup', tool: 'write_file', arguments: { path: 'index.html' } }));
    handleStreamEvent(d, 'tool_complete', JSON.stringify({ toolCallId: 'tc-dup', result: 'Wrote index.html' }));
    // Simulate mid-run replay re-emitting tool_executing for the same call
    handleStreamEvent(d, 'tool_executing', JSON.stringify({ toolCallId: 'tc-dup', tool: 'write_file', arguments: { path: 'index.html' } }));
    expect(d.currentPlaceholder.value.tools).toHaveLength(1);
    expect(d.currentPlaceholder.value.tools[0]).toMatchObject({ id: 'tc-dup', status: 'completed', result: 'Wrote index.html' });
  });
});

describe('stream reducer — run lifecycle events', () => {
  it('turn_complete/loop_complete drive awaitingNextTurn', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    handleStreamEvent(d, 'turn_complete', JSON.stringify({ iteration: 1, hasMoreTurns: true }));
    expect(d.currentPlaceholder.value.awaitingNextTurn).toBe(true);
    handleStreamEvent(d, 'loop_complete', JSON.stringify({}));
    expect(d.currentPlaceholder.value.awaitingNextTurn).toBe(false);
  });

  it('retrying stamps attempt info; message_start clears the retry flag', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    handleStreamEvent(d, 'retrying', JSON.stringify({ attempt: 2, maxAttempts: 3 }));
    expect(d.currentPlaceholder.value.isRetrying).toBe(true);
    expect(d.currentPlaceholder.value.retryInfo).toEqual({ attempt: 2, maxAttempts: 3 });
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    expect(d.currentPlaceholder.value.isRetrying).toBe(false);
  });

  it('content is never cleared at message_complete (multi-iteration truncation guard)', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    handleStreamEvent(d, 'content', content('iteration 1 text'));
    handleStreamEvent(d, 'message_complete', JSON.stringify({ model: 'm2' }));
    expect(d.streamContent.value).toBe('iteration 1 text');
    expect(d.currentPlaceholder.value.model).toBe('m2');
  });

  it('[DONE] signals finalize to the caller', () => {
    expect(handleStreamEvent(createStreamDraft(), 'content', '[DONE]')).toBe('finalize');
  });

  it('error sets the store error and fills an empty placeholder; cancelled preserves buffers', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'message_start', JSON.stringify({}));
    handleStreamEvent(d, 'error', JSON.stringify({ message: 'provider boom' }));
    expect(d.error.value).toBe('provider boom');
    expect(d.currentPlaceholder.value.content).toBe('provider boom');

    // cancelled keeps the partial (finalize happens on the following 'done')
    handleStreamEvent(d, 'content', content('kept'));
    handleStreamEvent(d, 'cancelled', JSON.stringify({}));
    expect(d.streamContent.value).toBe('kept');
  });
});

describe('stream reducer — cross-cutting state', () => {
  it('todo_updated replaces the todos list', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'todo_updated', JSON.stringify({ todos: [{ id: 't1', status: 'in_progress' }] }));
    expect(d.todos.value).toEqual([{ id: 't1', status: 'in_progress' }]);
  });

  it('topic updates the header topic AND the sidebar entry', () => {
    const d = createStreamDraft();
    d.chatId.value = 'c1';
    d.chats.value = [{ id: 'c1', topic: 'New conversation' }];
    handleStreamEvent(d, 'topic', JSON.stringify({ topic: 'Merging the queue' }));
    expect(d.activeTopic.value).toBe('Merging the queue');
    expect(d.chats.value[0].topic).toBe('Merging the queue');
  });

  it('question tool_request prebuilds per-question UI state', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'tool_request', JSON.stringify({
      requestId: 'r1', tool: 'question',
      args: { questions: [{ question: 'A?' }, { question: 'B?' }, { question: 'C?' }] },
    }));
    expect(d.pendingQuestions.value).toHaveLength(1);
    const entry = d.pendingQuestions.value[0];
    expect(entry.requestId).toBe('r1');
    expect(entry.selections).toHaveLength(3);
    expect(entry.customText).toHaveLength(3);
    // The card always renders ONE question at a time, so there is no
    // separate paginated mode to assert — the pager exists for every count.
    expect(entry.currentIdx).toBe(0);
    expect(entry.questions).toHaveLength(3);
  });

  it('a TWO-question card still exposes both questions', () => {
    // The regression: the card renders ONE question at a time, but the pager was
    // gated on `questions.length > 2`. A 2-question card therefore showed
    // question 1 with no way to reach question 2, and question 2 was silently
    // submitted as "Unanswered" (found live 2026-10-26).
    //
    // There is no paginated mode to assert any more — the invariant is that
    // EVERY count produces the same one-at-a-time shape with a reachable
    // second question, i.e. currentIdx can advance.
    const d = createStreamDraft();
    handleStreamEvent(d, 'tool_request', JSON.stringify({
      requestId: 'r2', tool: 'question',
      args: { questions: [{ question: 'A?' }, { question: 'B?' }] },
    }));
    const entry = d.pendingQuestions.value[0];
    expect(entry.questions).toHaveLength(2);
    expect(entry.currentIdx).toBe(0);
    expect(entry.selections).toHaveLength(2);
    // Nothing may mark this card as single-question.
    expect(entry.paginated).toBeUndefined();
  });

  it('non-question proxy tools are auto-rejected via the effect', async () => {
    const d = createStreamDraft();
    const submit = vi.fn(() => Promise.resolve());
    await handleStreamEvent(d, 'tool_request', JSON.stringify({ requestId: 'r9', tool: 'send_email' }), { submitProxyToolResult: submit });
    expect(submit).toHaveBeenCalledWith('r9', null, expect.stringContaining('send_email'));
    expect(d.pendingQuestions.value).toHaveLength(0);
  });
});
