import { describe, it, expect, vi } from 'vitest';
import { useQuestions } from '../composables/useQuestions.js';
import { ref } from 'vue';

/**
 * "Type your own" must be a CHOICE, not an always-on extra field.
 *
 * The card used to show an always-on textarea under the options, so a user could
 * tick "Option C" AND type text — and the formatter sent both joined with " / ".
 * The model then could not tell whether they chose C, or chose C *and* meant
 * something else. Reported live 2026-10-26.
 *
 * Single-select: the two are mutually exclusive, and the formatter treats typed
 * text as the answer if both somehow survive.
 * Multi-select: options are a set and text is an extra member — the join is
 * unambiguous there, so it stays additive.
 */
function harness(questions, picks, custom) {
  const apiFetch = vi.fn(() => Promise.resolve(true));
  const q = useQuestions({ apiFetch });
  const entry = {
    requestId: 'r1',
    questions,
    selections: questions.map(() => []),
    customText: questions.map(() => ''),
    currentIdx: 0,
    submitting: false,
    resumed: false,
  };
  picks.forEach((p, i) => { entry.selections[i] = p; });
  custom.forEach((c, i) => { entry.customText[i] = c; });
  q.pendingQuestions.value = [entry];
  return { q, entry, apiFetch };
}

describe('question answer formatting', () => {
  it('single-select: typed text alone is the answer', async () => {
    const { q, entry, apiFetch } = harness(
      [{ question: 'Pick one' }], [[]], ['my own words']);

    await q.answerQuestion(entry);
    const sent = apiFetch.mock.calls[0][1].body.result;
    expect(sent).toContain('"Pick one"="my own words"');
  });

  it('single-select: an option alone is the answer', async () => {
    const { q, entry, apiFetch } = harness(
      [{ question: 'Pick one' }], [['Option A']], ['']);

    await q.answerQuestion(entry);
    expect(apiFetch.mock.calls[0][1].body.result).toContain('"Pick one"="Option A"');
  });

  it('single-select: if BOTH survive, typed text wins — never a joined string', async () => {
    // The backstop. The UI makes them exclusive, but a stale snapshot or a
    // future caller must not produce "Option A / my words", which is ambiguous.
    const { q, entry, apiFetch } = harness(
      [{ question: 'Pick one' }], [['Option A']], ['my words']);

    await q.answerQuestion(entry);
    const sent = apiFetch.mock.calls[0][1].body.result;
    expect(sent).toContain('"Pick one"="my words"');
    expect(sent).not.toContain('Option A / my words');
  });

  it('multi-select: options and text are joined as a set', async () => {
    const { q, entry, apiFetch } = harness(
      [{ question: 'Pick any', multiple: true }], [['A', 'B']], ['plus this']);

    await q.answerQuestion(entry);
    expect(apiFetch.mock.calls[0][1].body.result).toContain('"Pick any"="A, B / plus this"');
  });

  it('unanswered pages still format as Unanswered', async () => {
    const { q, entry, apiFetch } = harness(
      [{ question: 'One' }, { question: 'Two' }], [['A'], []], ['', '']);

    await q.answerQuestion(entry);
    const sent = apiFetch.mock.calls[0][1].body.result;
    expect(sent).toContain('"One"="A"');
    expect(sent).toContain('"Two"="Unanswered"');
  });
});
