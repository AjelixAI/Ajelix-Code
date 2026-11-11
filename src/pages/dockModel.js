// dockModel.js — the right dock's exclusive one-panel state, as pure functions.
//
// WHY THIS IS A MODULE: these three writes used to be one function on the page,
// `openPanel(name)`, that READ as "open" but BEHAVED as a toggle
// (`if (activePanel !== name) next[name] = true`). The Tasks re-dock watcher
// called it on every `todos` change, so when the panel was already open the
// guard produced an all-closed map — deleting a task CLOSED the Tasks panel
// (reported 2026-10-28).
//
// Keeping the reducer here means the behaviour is testable without mounting the
// page, and the three intents cannot silently re-merge:
//
//   showPanel(name)   — idempotent OPEN. No-op when already active.
//   togglePanel(name) — the RAIL's behaviour: same panel closes, other opens.
//   closePanel()      — close whatever is docked.
//
// "Exclusive" is structural: every write rebuilds the map from `closed()`, so
// two panels can never be open at once (which also normalizes legacy storage
// that carried multi-open state).

// The panel names come from the REGISTRY, not a literal. They used to be
// hardcoded here AND in Chat.vue AND in the persisted-prefs shape — so adding
// a panel (Changes) left it unreachable: the rail rendered it, the toggle
// rebuilt a map without that key, and the dock never opened. One source now.
import { PANELS } from '../shell/registry.js';

/** Every panel key the dock system knows about. */
export const PANEL_KEYS = Object.freeze(PANELS.map(p => p.name));

/** Every panel closed. The shape every write rebuilds from. */
export function closed() {
  return Object.fromEntries(PANEL_KEYS.map(key => [key, false]));
}

/** The one docked panel's registry name, or null. */
export function activePanel(docks) {
  // Registry order decides ties; only reachable from legacy multi-open state,
  // and every write below normalizes it away.
  return PANEL_KEYS.find(k => docks?.[k]) || null;
}

/** Idempotent open. Passing no name is a NO-OP, never a close. */
export function showPanel(docks, name) {
  if (!name || activePanel(docks) === name) return docks;
  return { ...closed(), [name]: true };
}

/** The rail: clicking the active panel closes it; any other opens. */
export function togglePanel(docks, name) {
  if (name && activePanel(docks) === name) return closed();
  return showPanel(docks, name);
}

/** Close whatever is docked. */
export function closePanel() {
  return closed();
}

/**
 * Should the Tasks panel re-dock, given the previous and next open-task counts?
 *
 * RISING EDGE ONLY. The watcher's intent is "don't leave the user unaware that
 * the agent queued tasks". Firing on every change meant a delete closed an open
 * panel (via the toggle bug) and could re-summon a panel the user had dismissed.
 * Only an INCREASE in open work carries new information.
 */
export function shouldRedockTasks(prevOpenCount, todos) {
  if (!Array.isArray(todos)) return false;
  const open = todos.filter(t => t.status === 'pending' || t.status === 'in_progress').length;
  return open > prevOpenCount;
}

/** Open-task count, for the watcher to carry forward. */
export function openTaskCount(todos) {
  return Array.isArray(todos)
    ? todos.filter(t => t.status === 'pending' || t.status === 'in_progress').length
    : 0;
}
