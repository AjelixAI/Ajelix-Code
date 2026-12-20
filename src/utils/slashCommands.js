/**
 * Built-in composer slash commands.
 *
 * Pure definitions + parser kept out of the Vue SFC so filtering, parsing, and
 * argument validation stay fast and directly unit-testable.
 */

export const SLASH_COMMANDS = Object.freeze([
  {
    name: 'plan',
    args: '[prompt]',
    icon: 'list',
    description: 'Switch to Plan mode (read-only), or plan a prompt',
  },
  {
    name: 'code',
    args: '[prompt]',
    icon: 'code',
    description: 'Switch to Code mode (read/write), or run a prompt',
  },
  {
    name: 'model',
    args: '<name|default>',
    icon: 'sparkles',
    description: 'Switch AI model for this chat',
  },
  {
    name: 'compact',
    args: '',
    icon: 'window-minimize',
    description: 'Compact conversation context now to free up tokens',
  },
  {
    name: 'rewind',
    args: '',
    icon: 'undo',
    description: 'Rewind workspace files to the latest checkpoint',
  },
  {
    name: 'effort',
    args: '<default|off|low|medium|high|max>',
    icon: 'sliders-h',
    description: 'Set reasoning effort for the active model',
    requiresEffort: true,
  },
  {
    name: 'new',
    args: '',
    icon: 'plus',
    description: 'Start a new conversation',
  },
  {
    name: 'changes',
    args: '',
    icon: 'history',
    description: 'Open Changes & Checkpoints panel',
  },
  {
    name: 'workspace',
    args: '',
    icon: 'folder',
    description: 'Open Workspace files panel',
  },
  {
    name: 'skills',
    args: '',
    icon: 'bolt',
    description: 'Open Skills panel',
  },
  {
    name: 'prompts',
    args: '',
    icon: 'comment',
    description: 'Open saved Prompt library',
  },
]);

const EFFORT_VALUES = new Set(['off', 'low', 'medium', 'high', 'max']);

/**
 * Parse a composer input that starts with `/`.
 *
 * Returns null for ordinary text, mid-sentence slashes (`https://`, `and/or`),
 * or file paths containing a second slash inside the command token (`/src/app.js`).
 */
export function parseSlashInput(text) {
  if (typeof text !== 'string') return null;
  const trimmedStart = text.trimStart();
  if (!trimmedStart.startsWith('/')) return null;

  const rest = trimmedStart.slice(1);
  const spaceIdx = rest.search(/\s/);
  const rawToken = spaceIdx === -1 ? rest : rest.slice(0, spaceIdx);
  // A path like `/usr/bin` or `//comment` is never a slash command.
  if (rawToken.includes('/')) return null;

  const command = rawToken.toLowerCase();
  const hasSpace = spaceIdx !== -1;
  const args = hasSpace ? rest.slice(spaceIdx + 1).trim() : '';
  return { command, args, rawToken, hasSpace };
}

export function findSlashCommand(name) {
  const key = String(name || '').toLowerCase();
  return SLASH_COMMANDS.find((cmd) => cmd.name === key) || null;
}

export function filterSlashCommands(query, { effortAvailable = true } = {}) {
  const q = String(query || '').trim().toLowerCase();
  return SLASH_COMMANDS.filter((cmd) => {
    if (cmd.requiresEffort && !effortAvailable) return false;
    if (!q) return true;
    return cmd.name.includes(q) || cmd.description.toLowerCase().includes(q);
  });
}

/**
 * Resolve `/effort <arg>`.
 * Returns:
 *   - `null` for default/auto/reset
 *   - `'off' | 'low' | 'medium' | 'high' | 'max'` for explicit levels
 *   - `undefined` when invalid or empty
 */
export function resolveEffortArg(arg) {
  const v = String(arg || '').trim().toLowerCase();
  if (!v) return undefined;
  if (v === 'default' || v === 'auto' || v === 'reset') return null;
  if (EFFORT_VALUES.has(v)) return v;
  return undefined;
}

/**
 * Resolve `/model <arg>` against the selectable model catalog.
 * Returns:
 *   - `null` for default/reset/auto (revert to agent default)
 *   - `{ id, displayName, ... }` for exact or partial match on id / displayName
 *   - `undefined` when empty or no match
 */
export function resolveModelArg(arg, catalog = []) {
  const v = String(arg || '').trim().toLowerCase();
  if (!v) return undefined;
  if (v === 'default' || v === 'reset' || v === 'auto') return null;
  const list = Array.isArray(catalog) ? catalog : [];
  const exact = list.find(
    (m) => String(m.id || '').toLowerCase() === v || String(m.displayName || '').toLowerCase() === v,
  );
  if (exact) return exact;
  return list.find(
    (m) => String(m.id || '').toLowerCase().includes(v) || String(m.displayName || '').toLowerCase().includes(v),
  );
}
