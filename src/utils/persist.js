// utils/persist.js — the ONE Vue-idiomatic persistence primitive for the app.
//
// replaces 14 hand-rolled localStorage/sessionStorage call sites (each with
// its own try/catch, key spelling, and restore timing) with three
// composables built on core reactivity (per the docs: composables own one
// concern, stores own domain state):
//
//   import { persisted, keyedPersisted, sessionPersisted } from '../utils/persist.js';
//   const ui = persisted('aj.docks', { filesOpen: true });
//   ui.value.filesOpen = false;              // ← persisted; no try/catch anywhere
//
//   const picks = keyedPersisted('aj.branches.');   // one storage shard per chat
//   picks.use(chatId);                              // hydrate that shard
//   picks.state.value[rootId] = editId;             // persisted under aj.branches.<chatId>
//
//   const expanded = sessionPersisted('aj.fileTree.expanded', {});  // dies with the tab
//
// SEMANTICS
//   • hydrate-once per key, defaults merged shallowly (stored tops win)
//   • durable writes through a deep watch with flush 'sync' — a mutation is
//     on disk by the time control returns (a reload within the same tick
//     cannot lose a selection)
//   • keyedPersisted hydrate REPLACES (never merges) — a new chat must not
//     inherit the previous chat's version picks
//   • SSR/none-DOM safe (no window at module scope; DOMPurify-style lazy bind)
import { ref, watch } from 'vue';

const readBox = (store, key, defaults) => {
  try {
    const v = globalThis[store]?.getItem(key);
    return v ? { ...defaults, ...JSON.parse(v) } : { ...defaults };
  } catch { return { ...defaults }; }
};

export function persisted(key, defaults = {}) {
  const box = ref(readBox('localStorage', key, defaults));
  watch(box, (next) => {
    try { globalThis.localStorage?.setItem(key, JSON.stringify(next)); } catch { /* quota/private mode — state stays in memory */ }
  }, { deep: true, flush: 'sync' });
  return box;
}

export function sessionPersisted(key, defaults = {}) {
  const box = ref(readBox('sessionStorage', key, defaults));
  watch(box, (next) => {
    try { globalThis.sessionStorage?.setItem(key, JSON.stringify(next)); } catch { /* quota — memory keeps it */ }
  }, { deep: true, flush: 'sync' });
  return box;
}

export function keyedPersisted(prefix, defaults = {}) {
  // shard cache: key → parsed object (storage is the raw truth for cold keys)
  const shards = new Map();
  const state = ref({ ...defaults });
  let active = null;
  let suspended = false;   // true while hydrating: the write watch must sleep

  function use(cid) {
    if (cid === active) return;
    active = cid ?? null;
    suspended = true;
    if (!cid) {
      state.value = { ...defaults };
    } else {
      if (!shards.has(cid)) {
        let parsed;
        try { parsed = JSON.parse(globalThis.localStorage?.getItem(prefix + cid) || '{}'); }
        catch { parsed = {}; }
        shards.set(cid, parsed);
      }
      // REPLACE (never merge): a fresh chat must not inherit prior picks
      state.value = { ...defaults, ...shards.get(cid) };
    }
    suspended = false;
  }

  watch(state, (next) => {
    if (suspended || !active) return;
    shards.set(active, next);                      // raw truth tracks the live object
    try { globalThis.localStorage?.setItem(prefix + active, JSON.stringify(next)); } catch { /* quota — memory keeps it */ }
  }, { deep: true, flush: 'sync' });

  // deleteChat hygiene: removing a chat drops its shard (memory + storage).
  function forget(cid) {
    if (!cid) return;
    shards.delete(cid);
    try { globalThis.localStorage?.removeItem(prefix + cid); } catch { /* private mode — nothing stored */ }
  }

  return { state, use, forget, get activeKey() { return active; } };
}
