import { describe, it, expect } from 'vitest';
import { useToolGroupState } from './useToolGroupState.js';

/**
 * The group header's "Worked for" was the SUM of tool durations, which drops
 * the time the model spends thinking between calls. It now measures wall-clock
 * working time: first tool's start → last tool's finish (or now while running).
 *
 * A sub-second group also rendered as "Worked for 0s", which read as broken, so
 * it now says "<1s".
 */
describe('groupTotalSecs', () => {
  const mk = (tools) => useToolGroupState(() => tools, () => false).groupTotalSecs;

  it('returns null for a history-loaded group with no timing', () => {
    expect(mk([{ name: 'a', status: 'completed' }]).value).toBeNull();
  });

  it('measures wall-clock span, including the gap between tools', () => {
    const t0 = 1_000_000;
    const tools = [
      { name: 'a', startedAt: t0, finishedAt: t0 + 100 },
      { name: 'b', startedAt: t0 + 20_000, finishedAt: t0 + 20_100 },
    ];
    // 200 ms of actual tool execution, but 20.1 s of wall clock: the old
    // summed figure would have said "<1s" for a 20-second group.
    expect(mk(tools).value).toBe('20s');
  });

  it('uses the earliest start and the latest finish', () => {
    const t0 = 1_000_000;
    const tools = [
      { name: 'a', startedAt: t0 + 5_000, finishedAt: t0 + 6_000 },
      { name: 'b', startedAt: t0, finishedAt: t0 + 1_000 },
    ];
    expect(mk(tools).value).toBe('6s');
  });

  it('shows <1s for a sub-second group instead of 0s', () => {
    const t0 = 1_000_000;
    expect(mk([{ name: 'a', startedAt: t0, finishedAt: t0 + 300 }]).value).toBe('<1s');
  });

  it('keeps counting while a tool is still running', () => {
    const tools = [{ name: 'a', startedAt: Date.now() - 5_000, status: 'executing' }];
    expect(mk(tools).value).toBe('5s');
  });

  it('formats minutes and seconds', () => {
    const t0 = 1_000_000;
    expect(mk([{ name: 'a', startedAt: t0, finishedAt: t0 + 65_000 }]).value).toBe('1m 5s');
  });
});
