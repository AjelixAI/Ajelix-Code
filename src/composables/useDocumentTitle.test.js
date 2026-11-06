// @vitest-environment jsdom
import { describe, it, expect } from 'vitest';
import { ref, nextTick } from 'vue';
import { formatDocumentTitle, useDocumentTitle } from './useDocumentTitle.js';

/**
 * The tab said "Ajelix Cloud Chat" on every page and every chat — the least
 * useful thing a tab can say. Several open chats were indistinguishable, and a
 * backgrounded chat that had just finished could not be told from an idle one.
 *
 * Now "AjelixCode | {chat}", falling back to the bare brand.
 */
describe('formatDocumentTitle', () => {
  it('puts the brand first, then the chat', () => {
    // Brand first because it is what survives truncation in a narrow tab strip.
    expect(formatDocumentTitle('Budget review Q4')).toBe('AjelixCode | Budget review Q4');
  });

  it('falls back to the bare brand for the placeholder topic', () => {
    // The server names new chats "New conversation"; a tab reading
    // "AjelixCode | New conversation" is noise.
    expect(formatDocumentTitle('New conversation')).toBe('AjelixCode');
    expect(formatDocumentTitle('new conversation')).toBe('AjelixCode');
    expect(formatDocumentTitle('New chat')).toBe('AjelixCode');
    expect(formatDocumentTitle('Untitled')).toBe('AjelixCode');
  });

  it('falls back when there is no chat at all', () => {
    expect(formatDocumentTitle(null)).toBe('AjelixCode');
    expect(formatDocumentTitle(undefined)).toBe('AjelixCode');
    expect(formatDocumentTitle('')).toBe('AjelixCode');
    expect(formatDocumentTitle('   ')).toBe('AjelixCode');
  });

  it('collapses whitespace so the title stays one line', () => {
    expect(formatDocumentTitle('Q4\nbudget\t  review')).toBe('AjelixCode | Q4 budget review');
  });

  it('does not mangle a topic that legitimately contains a pipe', () => {
    expect(formatDocumentTitle('Revenue | Costs')).toBe('AjelixCode | Revenue | Costs');
  });

  it('keeps long topics intact rather than truncating them itself', () => {
    // Truncation is the browser's job — it knows the tab width, we do not.
    const long = 'a'.repeat(120);
    expect(formatDocumentTitle(long)).toBe(`AjelixCode | ${long}`);
  });
});

describe('useDocumentTitle', () => {
  it('applies the current topic on setup and follows changes', async () => {
    document.title = 'stale';
    const topic = ref('First chat');
    useDocumentTitle(topic);

    expect(document.title).toBe('AjelixCode | First chat');

    topic.value = 'Second chat';
    await nextTick();
    expect(document.title).toBe('AjelixCode | Second chat');
  });

  it('returns to the bare brand when the chat is closed', async () => {
    const topic = ref('Some chat');
    useDocumentTitle(topic);
    expect(document.title).toBe('AjelixCode | Some chat');

    // Closing a chat resets activeTopic to the placeholder.
    topic.value = 'New conversation';
    await nextTick();
    expect(document.title).toBe('AjelixCode');
  });
});

describe('useDocumentTitle tolerates a non-ref argument', () => {
  it('sets the title once instead of warning on every boot', async () => {
    // Reported 2026-11-01: "[Vue warn]: Invalid watch source: New conversation".
    // Pinia's store proxy UNWRAPS refs, so `useChatStore().activeTopic` is the
    // plain string, and `watch()` rejects it. The caller now passes storeToRefs;
    // this pins the composable's own guard so a future caller cannot reintroduce
    // a console warning just by forgetting.
    document.title = 'stale';
    useDocumentTitle('Budget review');
    expect(document.title).toBe('AjelixCode | Budget review');
  });

  it('does not throw on null or undefined', () => {
    expect(() => useDocumentTitle(null)).not.toThrow();
    expect(() => useDocumentTitle(undefined)).not.toThrow();
    expect(document.title).toBe('AjelixCode');
  });
});
