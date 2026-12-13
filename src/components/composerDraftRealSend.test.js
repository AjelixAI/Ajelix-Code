// REAL send path (no mocked sendMessage) — reproduces "sent message comes back
// as a draft after refresh".
//
// The difference from the mocked test: sendMessage itself assigns
// `chatId.value = await createChat()`, which the composer watches. If the draft
// shard is written under the WRONG key during that transition, the sent text
// survives and a reload restores it.
// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { ToastSymbol as PrimeVueToastSymbol } from '../ui/toast.js';
import { ConfirmSymbol as PrimeVueConfirmSymbol } from '../ui/confirm.js';
import { createPinia, setActivePinia } from 'pinia';
import { nextTick } from 'vue';
import ChatComposer from '../components/ChatComposer.vue';
import { useChatStore } from '../stores/chat.js';

const storage = new Map();
const shard = (k) => {
  const raw = storage.get('aj.drafts.' + k);
  return raw ? JSON.parse(raw) : null;
};
const allShards = () => [...storage.keys()]
  .filter(k => k.startsWith('aj.drafts.'))
  .map(k => ({ key: k.slice('aj.drafts.'.length), text: JSON.parse(storage.get(k)).text }));

function mountComposer() {
  return mount(ChatComposer, {
    global: {
      provide: {
        [PrimeVueToastSymbol]: { add() {} },
        [PrimeVueConfirmSymbol]: { require() {} },
      },
    },
  });
}

beforeEach(() => {
  storage.clear();
  setActivePinia(createPinia());
  document.body.innerHTML = '';
  vi.stubGlobal('localStorage', {
    getItem: (k) => storage.get(k) ?? null,
    setItem: (k, v) => storage.set(k, String(v)),
    removeItem: (k) => storage.delete(k),
    clear: () => storage.clear(),
  });
  vi.stubGlobal('crypto', {
    getRandomValues: () => new Uint8Array(16),
    randomUUID: () => 'u-' + Math.random().toString(36).slice(2, 8),
  });
  vi.stubGlobal('EventSource', class { addEventListener() {} close() {} });
  vi.stubGlobal('fetch', vi.fn(async (url) => {
    const body = url.includes('/projects') && !url.includes('/chats')
      ? { id: 'proj-1' }
      : url.includes('/chats')
        ? { id: 'server-chat-1' }
        : { chatId: 'server-chat-1', jobId: 'job-1' };
    return { ok: true, status: 200, text: () => Promise.resolve(JSON.stringify(body)) };
  }));
});

afterEach(() => vi.unstubAllGlobals());

async function typeAndSend(wrapper, value) {
  const box = wrapper.find('textarea');
  box.element.value = value;
  await box.trigger('input');
  await nextTick();
  await box.trigger('keydown', { key: 'Enter' });
  await nextTick();
  await new Promise(r => setTimeout(r, 20));
  await nextTick();
}

describe('real send leaves no draft behind', () => {
  it('after a real send from a new chat, no shard still holds the sent text', async () => {
    const chat = useChatStore();
    chat.chatId = null;
    chat.projectId = 'proj-1';
    chat.activeAgent = 'general-agent';

    const wrapper = mountComposer();
    await typeAndSend(wrapper, 'build me a website');

    const leftovers = allShards().filter(s => s.text && s.text.trim());
    expect(leftovers, `draft shards still holding sent text: ${JSON.stringify(leftovers)}`).toEqual([]);
  });

  it('a reload after a real send shows an empty composer', async () => {
    const chat = useChatStore();
    chat.chatId = null;
    chat.projectId = 'proj-1';
    chat.activeAgent = 'general-agent';

    const first = mountComposer();
    await typeAndSend(first, 'build me a website');
    first.unmount();

    // Reload: fresh pinia + store, landing on a new chat.
    setActivePinia(createPinia());
    const fresh = useChatStore();
    fresh.chatId = null;
    const second = mountComposer();
    await nextTick();

    expect(second.find('textarea').element.value).toBe('');
  });
});

// ── The ordering bug, modelled directly ────────────────────────────────────
//
// In a real browser (confirmed via localStorage on the deployed app):
//   after send → { "aj.drafts.<serverChatId>": {"text":""},
//                  "aj.drafts.new":            {"text":"<the sent message>"} }
//
// Cause: submit() clears `text` and the send assigns `chatId` in the SAME tick.
// The chatId watcher (created first) re-points `drafts` at the new shard before
// the DEFERRED text watcher runs, so the '' write lands on the new key while the
// old key keeps the sent text — which a reload then restores as a draft.
//
// jsdom's flush timing does not reproduce that reliably, so this pins the
// invariant the fix guarantees rather than the scheduler's behaviour: the write
// watcher is SYNCHRONOUS, so a text change is on disk before chatId can move.
describe('draft write ordering', () => {
  it('the text watcher flushes synchronously (write cannot be re-pointed)', async () => {
    const { readFileSync } = await import('node:fs');
    const src = readFileSync('src/components/ChatComposer.vue', 'utf8');

    const start = src.indexOf('watch(text, (v) =>');
    const body = src.slice(start, start + 400);
    expect(body).toContain("flush: 'sync'");
  });

  it('keyedPersisted keeps the old shard when the key switches (so the write must be sync)', async () => {
    const { keyedPersisted } = await import('../utils/persist.js');
    const d = keyedPersisted('aj.drafts.');
    d.use('new');
    d.state.value = { text: 'sent text' };

    // Switch BEFORE clearing (the deferred-watcher order): the old key keeps it.
    d.use('server-chat-1');
    d.state.value = { text: '' };

    expect(JSON.parse(storage.get('aj.drafts.new')).text).toBe('sent text');
    expect(JSON.parse(storage.get('aj.drafts.server-chat-1')).text).toBe('');
  });
});
