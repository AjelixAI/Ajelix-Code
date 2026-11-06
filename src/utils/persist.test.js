// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

// Persistence regression: version picks must survive a reload — this is the
// exact bug class the ask guarded ("are selected versions saving?"). Uses the
// REAL localStorage (happy-dom provides a per-test in-memory instance).
import { useChatStore } from '../stores/chat.js';
import { keyedPersisted } from './persist.js';

describe('version picks persist across reload', () => {
  beforeEach(() => { setActivePinia(createPinia()); localStorage.clear(); });
  afterEach(() => { try { localStorage.clear(); } catch { /* noop */ } });

  it('selectVersion writes through to localStorage under the chat shard', () => {
    const chat = useChatStore();
    chat.restoreSelectedVersions('chat-1');
    chat.chatId = 'chat-1';
    chat.selectVersion('root-msg', 'edit-2');
    const raw = localStorage.getItem('aj.branches.chat-1');
    expect(raw).toBeTruthy();
    expect(JSON.parse(raw)).toEqual({ 'root-msg': 'edit-2' });
  });

  it('a fresh store instance (simulated reload) restores the pick for the same chat', () => {
    const first = useChatStore();
    first.restoreSelectedVersions('chat-1');
    first.chatId = 'chat-1';
    first.selectVersion('root-msg', 'edit-2');

    // "reload": fresh pinia → fresh store instance → hydrate same shard
    setActivePinia(createPinia());
    const second = useChatStore();
    second.restoreSelectedVersions('chat-1');
    expect(second.selectedVersions).toEqual({ 'root-msg': 'edit-2' });
  });

  it('hydrating a DIFFERENT chat replaces (never inherits) the picks', () => {
    const chat = useChatStore();
    chat.restoreSelectedVersions('chat-1');
    chat.chatId = 'chat-1';
    chat.selectVersion('root-msg', 'edit-2');
    chat.restoreSelectedVersions('chat-2');
    expect(chat.selectedVersions).toEqual({});
  });

  it('keyedPersisted shards isolate and persist independently', () => {
    const picks = keyedPersisted('unit.p.');
    picks.use('a');
    picks.state.value.k = 1;
    picks.use('b');
    picks.state.value.k = 2;
    expect(JSON.parse(localStorage.getItem('unit.p.a'))).toEqual({ k: 1 });
    expect(JSON.parse(localStorage.getItem('unit.p.b'))).toEqual({ k: 2 });
  });
});
