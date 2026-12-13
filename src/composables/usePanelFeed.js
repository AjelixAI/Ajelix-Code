// composables/usePanelFeed.js — the ONE implementation of the right-dock
// panel data lifecycle. Every panel family member (Agents, Mcp, Skills,
// Knowledge, Playbooks) previously hand-rolled its own copy of this shape;
// the copies had drifted (SkillsPanel lacked the event listener entirely,
// its visibility handler didn't bypass its own TTL).
//
// Owns:
//   • watch(open, immediate) → load on open
//   • TTL gate: skip the fetch when data is fresh (mutations force past it)
//   • window event → debounced FORCE background reload (mutations, cross-tab)
//   • visibilitychange → force reload on tab-switch-back while open
//     (mutation events are window-local; another tab's change is invisible
//     until the tab returns — this closes the cross-tab staleness gap)
import { ref, watch, onBeforeUnmount } from 'vue';

// Reload triggers: most panels reload on `open` only; SkillsPanel also
// reloads on project/agent switches. Pass `watchSources` as an array of
// getters (defaults to [open]); every source change (while any gate passes)
// reloads, TTL-gated like an open.
//
// Event names: `eventName` (single, legacy signature) or `events`
// (string | string[]) wire the same debounced force reload to one or more
// window events (e.g. a dialog mutating the KB emits aj:knowledge-changed
// while its panel also listens to aj:workspace-changed). Behavior is
// identical to the single-event path: scheduleRefresh on each event.
export function usePanelFeed({ open, fetch, eventName, events = null, ttlMs = 30_000, debounceMs = 800, enabled = null, errorMessage = 'Could not load — please try again.', watchSources = null }) {
  const eventNames = events
    ? (Array.isArray(events) ? events : [events])
    : (eventName ? [eventName] : []);
  const loading = ref(false);
  const error = ref(null);

  let lastLoadedAt = 0;
  let hasData = false;
  let refreshTimer = null;
  let disposed = false;

  async function load({ background = false, force = false } = {}) {
    if (enabled && !enabled()) return;
    if (!force && Date.now() - lastLoadedAt < ttlMs && hasData) return;
    lastLoadedAt = Date.now();
    if (!background) loading.value = true;
    error.value = null;
    try {
      const rows = await fetch({ force, background });
      if (disposed) return;
      hasData = true;
      return rows;
    } catch {
      if (disposed) return;
      error.value = errorMessage;
    } finally {
      if (!disposed && !background) loading.value = false;
    }
  }

  function scheduleRefresh() {
    // Mutation path: bypass the TTL — local state may already be patched,
    // this is the server-truth confirmation (idempotent).
    if (refreshTimer) return;
    refreshTimer = setTimeout(() => {
      refreshTimer = null;
      load({ background: true, force: true }).catch(() => { /* surfaced via error */ });
    }, debounceMs);
  }

  function onVisible() {
    if (!document.hidden && open.value) {
      load({ background: true, force: true }).catch(() => { /* surfaced via error */ });
    }
  }

  const sources = watchSources || [open];
  watch(sources, () => { load().catch(() => { /* surfaced via error */ }); }, { immediate: true });

  if (typeof window !== 'undefined') {
    for (const name of eventNames) window.addEventListener(name, scheduleRefresh);
    document.addEventListener('visibilitychange', onVisible);
  }
  onBeforeUnmount(() => {
    disposed = true;
    if (refreshTimer) { clearTimeout(refreshTimer); refreshTimer = null; }
    if (typeof window !== 'undefined') {
      for (const name of eventNames) window.removeEventListener(name, scheduleRefresh);
      document.removeEventListener('visibilitychange', onVisible);
    }
  });

  return { load, loading, error, scheduleRefresh };
}
