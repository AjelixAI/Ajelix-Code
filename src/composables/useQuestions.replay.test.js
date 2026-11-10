// @vitest-environment jsdom
import { describe, it, expect, beforeEach } from 'vitest';
import { createStreamDraft, handleStreamEvent } from '../utils/stream.js';

/**
 * A replayed question must stay answered on EVERY device.
 *
 * Reported 2026-11-08: "when it replays, old questions pop up again. I have
 * answered them already." Then, correctly: "What if I open from another app
 * while leaving the agent running from PC? And open on mobile?"
 *
 * The second question is the real spec. Any fix that stores "answered" locally
 * (sessionStorage / a per-tab ledger) is EMPTY on the phone, so the card would
 * come back there while staying hidden on the desktop that answered it.
 *
 * The stream already contains the answer: a proxy tool call emits
 * tool_request{requestId, toolCallId} and, when it returns, the ordinary
 * tool_complete{toolCallId}. Both are persisted boundary events, so they replay
 * together. Correlating on toolCallId is therefore device-independent — this is
 * exactly what the tests below pin: a FRESH draft with NO local state still
 * suppresses the replayed card.
 */

const CALL = 'call-xyz-789';
const REQ = 'req-abc-123';

const toolRequest = (toolCallId = CALL) => JSON.stringify({
  requestId: REQ,
  toolCallId,
  tool: 'question',
  args: { questions: [{ question: 'Which sheet?', options: ['A', 'B'] }] },
});

const toolComplete = (toolCallId = CALL) => JSON.stringify({
  toolCallId,
  tool: 'question',
  result: '"Which sheet?"="A"',
  isError: false,
});

describe('a question card is closed by its tool_complete, not by local state', () => {
  beforeEach(() => sessionStorage.clear());

  it('raises the card when no completion has been seen', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'tool_request', toolRequest(), {});
    expect(d.pendingQuestions.value).toHaveLength(1);
    expect(d.pendingQuestions.value[0].toolCallId).toBe(CALL);
  });

  it('does not re-raise it when the replayed transcript contains the completion', () => {
    // This is the MOBILE case: a brand-new draft, no local storage, no prior
    // answer recorded anywhere on this device — only the replayed stream.
    const d = createStreamDraft();

    handleStreamEvent(d, 'tool_complete', toolComplete(), {});   // replayed first
    handleStreamEvent(d, 'tool_request', toolRequest(), {});     // then the card

    expect(d.pendingQuestions.value).toHaveLength(0);
  });

  it('closes the card when the completion arrives after it (live ordering)', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'tool_request', toolRequest(), {});
    expect(d.pendingQuestions.value).toHaveLength(1);

    handleStreamEvent(d, 'tool_complete', toolComplete(), {});
    expect(d.completedToolCalls.value.has(CALL)).toBe(true);
  });

  it('still raises a question whose tool call never completed', () => {
    const d = createStreamDraft();
    handleStreamEvent(d, 'tool_complete', toolComplete('some-other-call'), {});
    handleStreamEvent(d, 'tool_request', toolRequest('never-completed'), {});

    expect(d.pendingQuestions.value).toHaveLength(1);
    expect(d.pendingQuestions.value[0].toolCallId).toBe('never-completed');
  });

  it('works with no local storage at all (a second device)', () => {
    // Simulate "the phone": fresh draft AND cleared storage.
    sessionStorage.clear();
    const phone = createStreamDraft();

    handleStreamEvent(phone, 'tool_complete', toolComplete(), {});
    handleStreamEvent(phone, 'tool_request', toolRequest(), {});

    expect(phone.pendingQuestions.value).toHaveLength(0);
    // And nothing was written to storage to make that work.
    expect(sessionStorage.getItem('aj.answeredQuestions')).toBeNull();
  });

  it('the desktop that answered and the phone that reconnects agree', () => {
    // Desktop: live card, answered → completion lands.
    const desktop = createStreamDraft();
    handleStreamEvent(desktop, 'tool_request', toolRequest(), {});
    handleStreamEvent(desktop, 'tool_complete', toolComplete(), {});
    const desktopVisible = desktop.pendingQuestions.value.length;

    // Phone: attaches fresh and replays the same run from the head.
    const phone = createStreamDraft();
    handleStreamEvent(phone, 'tool_request', toolRequest(), {});
    handleStreamEvent(phone, 'tool_complete', toolComplete(), {});
    const phoneVisible = phone.pendingQuestions.value.length;

    expect(desktopVisible).toBe(0);
    expect(phoneVisible).toBe(0);
  });

  it('a legacy tool_request without toolCallId still shows (no silent loss)', () => {
    const d = createStreamDraft();
    const legacy = JSON.stringify({ requestId: REQ, tool: 'question', args: { questions: [{ question: 'Q?' }] } });
    handleStreamEvent(d, 'tool_request', legacy, {});
    expect(d.pendingQuestions.value).toHaveLength(1);
  });
});
