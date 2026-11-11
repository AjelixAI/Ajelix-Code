import { describe, it, expect } from 'vitest';
import {
  closed, activePanel, showPanel, togglePanel, closePanel,
  shouldRedockTasks, openTaskCount, PANEL_KEYS,
} from './dockModel.js';
import { PANELS } from '../shell/registry.js';

/**
 * The Tasks panel closed when a task was DELETED.
 *
 * The dock had one write function that READ as "open" but BEHAVED as a toggle.
 * The Tasks re-dock watcher called it on every `todos` change, so with the panel
 * already open the guard produced an all-closed map — deleting a task closed the
 * panel (reported 2026-10-28).
 *
 * These call the PRODUCTION reducer, so a regression in dockModel.js fails here.
 */
describe('dock reducer', () => {
  it('showPanel on the ALREADY-OPEN panel keeps it open', () => {
    // THE regression. A delete fires the watcher, which re-docks.
    let d = showPanel(closed(), 'tasks');
    expect(activePanel(d)).toBe('tasks');

    d = showPanel(d, 'tasks');            // delete arrives → re-dock
    expect(activePanel(d)).toBe('tasks'); // must NOT close
  });

  it('showPanel switches to a different panel exclusively', () => {
    let d = showPanel(closed(), 'tasks');
    d = showPanel(d, 'files');
    expect(activePanel(d)).toBe('files');
    expect(d.tasks).toBe(false);
    expect(Object.values(d).filter(Boolean)).toHaveLength(1);
  });

  it('showPanel with no name is a no-op, never a close', () => {
    const d = showPanel(showPanel(closed(), 'tasks'), undefined);
    expect(activePanel(d)).toBe('tasks');
  });

  it('togglePanel closes the same panel (the rail behaviour)', () => {
    let d = togglePanel(closed(), 'tasks');
    expect(activePanel(d)).toBe('tasks');
    d = togglePanel(d, 'tasks');
    expect(activePanel(d)).toBe(null);
  });

  it('togglePanel opens a different panel in one click', () => {
    const d = togglePanel(togglePanel(closed(), 'tasks'), 'files');
    expect(activePanel(d)).toBe('files');
  });

  it('closePanel closes whatever is docked', () => {
    expect(activePanel(closePanel(showPanel(closed(), 'mcp')))).toBe(null);
  });

  it('never allows two panels open, even from legacy multi-open state', () => {
    // Storage from the old multi-open layout could carry several trues.
    const legacy = { ...closed(), tasks: true, files: true };
    expect(Object.values(legacy).filter(Boolean)).toHaveLength(2);
    // Any write normalizes to one.
    expect(Object.values(showPanel(legacy, 'skills')).filter(Boolean)).toHaveLength(1);
    expect(Object.values(togglePanel(legacy, 'tasks')).filter(Boolean)).toHaveLength(1);
    expect(Object.values(closePanel()).filter(Boolean)).toHaveLength(0);
  });

  it('activePanel picks registry order when legacy state has several', () => {
    expect(activePanel({ ...closed(), tasks: true, files: true })).toBe('files');
  });
});

describe('tasks re-dock trigger', () => {
  it('opens when a new open task appears', () => {
    expect(shouldRedockTasks(0, [{ status: 'pending' }])).toBe(true);
    expect(shouldRedockTasks(1, [{ status: 'pending' }, { status: 'in_progress' }])).toBe(true);
  });

  it('does NOT open when a task is deleted', () => {
    // The reported scenario: the panel is open, the user deletes a row.
    expect(shouldRedockTasks(2, [{ status: 'pending' }])).toBe(false);
    expect(shouldRedockTasks(1, [])).toBe(false);
  });

  it('does NOT open when a task is completed', () => {
    expect(shouldRedockTasks(2, [{ status: 'completed' }, { status: 'pending' }])).toBe(false);
  });

  it('does NOT open when the list is replaced with the same count', () => {
    // The server overwrites todos wholesale on every todo_updated event.
    expect(shouldRedockTasks(1, [{ status: 'pending' }])).toBe(false);
  });

  it('tolerates a non-array payload', () => {
    expect(shouldRedockTasks(1, null)).toBe(false);
    expect(openTaskCount(undefined)).toBe(0);
  });

  it('openTaskCount counts only pending/in_progress', () => {
    expect(openTaskCount([
      { status: 'pending' }, { status: 'in_progress' },
      { status: 'completed' }, { status: 'cancelled' },
    ])).toBe(2);
  });
});

// The regression this locks: adding a panel to the registry used to leave it
// unreachable. `closed()` was a literal map, so showPanel('changes') rebuilt a
// map WITHOUT that key — the rail rendered the button and the dock never
// opened. Every registry panel must be a first-class dock key.
describe('dock keys track the registry', () => {
  it('every registered panel is a dock key', () => {
    for (const panel of PANELS) {
      expect(PANEL_KEYS).toContain(panel.name);
      expect(closed()).toHaveProperty(panel.name);
    }
  });

  it('showing any registered panel opens exactly that one', () => {
    for (const panel of PANELS) {
      const next = showPanel(closed(), panel.name);
      expect(activePanel(next)).toBe(panel.name);
    }
  });

  it('has no keys the registry does not declare', () => {
    const registered = new Set(PANELS.map(p => p.name));
    for (const key of Object.keys(closed())) expect(registered.has(key)).toBe(true);
  });
});
