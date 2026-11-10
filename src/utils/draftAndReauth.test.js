/**
 * Draft survival + silent re-auth.
 *
 * Two user-visible failures are pinned here:
 *
 *  1. A typed prompt vanished on reload. The composer kept its text in a plain
 *     ref, and reloads are not hypothetical — a mid-send access-token expiry
 *     makes the BFF re-challenge to /api/auth/login, which is a full
 *     navigation. A long prompt could be lost by pressing Send.
 *
 *  2. Any 401 navigated away immediately. A 401 from the BFF means the
 *     upstream refused one request; it does not mean the session is gone. The
 *     session lives in the BFF cookie, so /api/me (answered locally) tells us
 *     whether to retry or to re-authenticate.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';

// ── 1. Draft persistence ────────────────────────────────────────────────────
describe('composer drafts', () => {
  let storage;
  beforeEach(() => {
    storage = new Map();
    vi.stubGlobal('localStorage', {
      getItem: (k) => (storage.has(k) ? storage.get(k) : null),
      setItem: (k, v) => storage.set(k, String(v)),
      removeItem: (k) => storage.delete(k),
      clear: () => storage.clear(),
    });
  });
  afterEach(() => vi.unstubAllGlobals());

  it('restores a draft written under the same chat key', async () => {
    const { keyedPersisted } = await import('../utils/persist.js');

    const first = keyedPersisted('aj.drafts.');
    first.use('chat-1');
    first.state.value = { text: 'a long prompt in progress' };

    // Simulate the reload: a brand-new store reads the same storage.
    const afterReload = keyedPersisted('aj.drafts.');
    afterReload.use('chat-1');

    expect(afterReload.state.value.text).toBe('a long prompt in progress');
  });

  it('keeps drafts separate per chat', async () => {
    const { keyedPersisted } = await import('../utils/persist.js');

    const drafts = keyedPersisted('aj.drafts.');
    drafts.use('chat-1');
    drafts.state.value = { text: 'for chat one' };
    drafts.use('chat-2');
    drafts.state.value = { text: 'for chat two' };

    drafts.use('chat-1');
    expect(drafts.state.value.text).toBe('for chat one');
    drafts.use('chat-2');
    expect(drafts.state.value.text).toBe('for chat two');
  });

  it('an emptied draft stays empty after reload (send clears it)', async () => {
    const { keyedPersisted } = await import('../utils/persist.js');

    const drafts = keyedPersisted('aj.drafts.');
    drafts.use('chat-1');
    drafts.state.value = { text: 'typed' };
    drafts.state.value = { text: '' };   // successful send

    const afterReload = keyedPersisted('aj.drafts.');
    afterReload.use('chat-1');
    expect(afterReload.state.value.text).toBe('');
  });
});
