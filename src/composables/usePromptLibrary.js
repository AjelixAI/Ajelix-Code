// composables/usePromptLibrary.js — the CLIENT of the two-tier prompt library.
//
// Server is the source of truth (stored in Postgres, [MultiTenant]):
//   GET  /api/prompt-library            → combined list { id, title, body, category, scope, mine }
//   POST /api/prompt-library            → create (always user scope)
//   PUT  /api/prompt-library/:id        → update (author or org admin)
//   DELETE /api/prompt-library/:id      → delete (author or org admin)
//   POST /api/prompt-library/:id/share  → { shared: true|false } — user↔org tier move
//
// TWO TABS in the UI:
//   • "Mine"     — scope=user (only I see them)
//   • "Company"  — scope=org  (shared; everyone in the org sees them)
// Sharing a prompt (mine → company) is the author's beat via ShareReq.
//
// Writes are server-authoritative: each mutator POSTs/PUTs/DELETEs and then
// awaits a full refresh() before state settles (no optimistic local writes).
import { computed, ref } from 'vue';
import { api as apiFetch } from '../utils/api.js';
import { persisted } from '../utils/persist.js';


let CACHE = null;              // module-singleton: one library instance per tab
/** Test seam: the singleton must be resettable between specs (state leak). */
export function resetPromptLibraryForTests() { CACHE = null; }

export function usePromptLibrary() {
  if (CACHE) return CACHE;

  const entries = ref([]);                 // server rows
  const loading = ref(false);
  const loaded = ref(false);
  const error = ref(null);
  const lastFetchedOrg = ref(null);        // refetch on org switch
  const recentTitles = persisted('aj.prompts.recent', { titles: [] });
  const recent = computed(() => recentTitles.value.titles
    .map(t => entries.value.find(e => e.title === t))
    .filter(Boolean));

  // Request sequencing (same pattern as historySeq in chat.js): two opens
  // across an org switch fire two refreshes; without ordering, org A's late
  // response overwrote org B's rows while lastFetchedOrg claimed B — the
  // Mine/Company tabs showed the WRONG org's prompts until the next reload.
  let fetchSeq = 0;
  async function refresh() {
    const seq = ++fetchSeq;
    loading.value = true;
    error.value = null;
    try {
      const rows = await apiFetch('/api/prompt-library');
      if (seq !== fetchSeq) return;   // superseded by a newer fetch
      entries.value = Array.isArray(rows) ? rows : [];
      loaded.value = true;
    } catch {
      if (seq !== fetchSeq) return;
      error.value = 'Could not load the prompt library. Please try again.';
    } finally {
      if (seq === fetchSeq) loading.value = false;
    }
  }

  function ensureLoaded(orgId) {
    // orgId === null must ALSO refetch after an org-scoped view: the old
    // `orgId &&` clause skipped it, pinning the previous org's Company rows.
    if (!loaded.value || lastFetchedOrg.value !== (orgId ?? null)) {
      lastFetchedOrg.value = orgId ?? null;
      void refresh();
    }
  }

  function noteRecent(title) {
    const next = [title, ...recentTitles.value.titles.filter(t => t !== title)].slice(0, 5);
    recentTitles.value = { ...recentTitles.value, titles: next };
  }

  const lib = {
    entries,
    loading,
    loaded,
    error,
    recent,
    ensureLoaded,
    refresh,
    noteRecent,

    mine: computed(() => entries.value.filter(e => e.scope === 'user')),
    shared: computed(() => entries.value.filter(e => e.scope === 'org')),

    async add(title, body, category) {
      const t = (title || '').trim() || 'Untitled prompt';
      const b = (body || '').trim();
      if (!b) return false;
      const created = await apiFetch('/api/prompt-library', { method: 'POST', body: { title: t, body: b, category: category || 'Mine' } });
      await refresh();
      if (created?.id) noteRecent(t);
      return true;
    },

    async update(id, title, body) {
      await apiFetch(`/api/prompt-library/${id}`, { method: 'PUT', body: { title, body } });
      await refresh();
    },

    async remove(id) {
      await apiFetch(`/api/prompt-library/${id}`, { method: 'DELETE' });
      await refresh();
    },

    async setShared(id, shared) {
      await apiFetch(`/api/prompt-library/${id}/share`, { method: 'POST', body: { shared } });
      await refresh();
    },
  };
  CACHE = lib;
  return lib;
}

/** Search across a list: title-prefix beats title-substring beats body. */
export function filterPrompts(items, query) {
  const q = (query || '').trim().toLowerCase();
  if (!q) return items;
  const scored = [];
  for (const it of items) {
    const t = (it.title || '').toLowerCase();
    const b = (it.body || '').toLowerCase();
    const score = t.startsWith(q) ? 0 : t.includes(q) ? 1 : b.includes(q) ? 2 : -1;
    if (score >= 0) scored.push([score, it]);
  }
  return scored.sort((a, b) => a[0] - b[0]).map(([, it]) => it);
}
