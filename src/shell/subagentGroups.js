// Subagent grouping for the sidebar's third level.
//
// Extracted so the rule can be tested as behaviour rather than asserted by
// reading the template. Two decisions live here, and both are user-visible:
//
// 1. A chat spawned by a subagent belongs to its PARENT session, so it must not
//    appear as a sibling of the user's own sessions.
// 2. Only RUNNING subagents are shown. A long session spawns many; a list of
//    finished children is noise, and their transcripts stay reachable from the
//    parent session.

/**
 * Did a subagent tool spawn this chat?
 *
 * The parent link is the reliable signal. A LEGACY subagent chat predates that
 * field, and its topic still carries the "subagent: " prefix the old code wrote
 * — recognising it keeps such a chat out of the user's own session list instead
 * of leaving it as a confusing sibling that cannot be nested anywhere.
 */
export function isChildChat(chat) {
  if (pick(chat, 'parentChatId')) return true;
  return String(pick(chat, 'topic') || '').startsWith('subagent: ');
}

/** Field names arrive camelCase from Tauri and PascalCase from older payloads. */
export function pick(object, key) {
  if (!object) return undefined;
  const pascal = key.charAt(0).toUpperCase() + key.slice(1);
  return object[key] ?? object[pascal];
}

/**
 * Top-level sessions: the user's own chats, never a subagent's.
 * @param {Array} chats every chat the server returned
 * @param {string} query lowercased search term, or ''
 * @param {Array|null} serverResults server-side matches, or null when unused
 */
export function topLevelChats(chats, query, serverResults) {
  const base = (serverResults ?? chats ?? []).filter((chat) => !isChildChat(chat));
  if (!query || serverResults != null) return base;
  const terms = query.split(/\s+/).filter(Boolean);
  if (!terms.length) return base;
  return base.filter((chat) => {
    const topic = String(pick(chat, 'topic') || '').toLowerCase();
    return terms.every((term) => topic.includes(term));
  });
}

/**
 * Running subagents grouped by the chat that spawned them.
 * @param {Array} agents rows from `live_agents`
 * @returns {Map<string, Array>} parent chat id -> running agents
 */
export function liveSubagentsByParent(agents) {
  const grouped = new Map();
  for (const agent of agents || []) {
    if (agent.status === 'finished') continue;
    // An agent with no recorded parent is a data problem, not a reason to hide
    // it: it is bucketed under "" so the UI can still show it rather than
    // dropping the row on the floor.
    const parent = agent.parentChatId || '';
    if (!grouped.has(parent)) grouped.set(parent, []);
    grouped.get(parent).push(agent);
  }
  return grouped;
}
