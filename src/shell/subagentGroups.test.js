import { describe, it, expect } from 'vitest';
import { isChildChat, topLevelChats, liveSubagentsByParent, pick } from './subagentGroups.js';

const userChat = { id: 'c1', topic: 'Fix the build', parentChatId: undefined };
const childChat = { id: 'c2', topic: 'audit-auth', parentChatId: 'c1' };
const legacyChild = { Id: 'c3', Topic: 'audit-net', ParentChatId: 'c1' };

describe('sidebar subagent grouping', () => {
  it('recognises a chat spawned by a subagent, in either casing', () => {
    expect(isChildChat(userChat)).toBe(false);
    expect(isChildChat(childChat)).toBe(true);
    // Older payloads are PascalCase; a miss here would list a child as a session.
    expect(isChildChat(legacyChild)).toBe(true);
  });

  it('keeps subagent chats out of the top-level list', () => {
    const rows = topLevelChats([userChat, childChat, legacyChild], '', null);
    expect(rows.map((c) => pull(c))).toEqual(['c1']);
  });

  it('still applies multi-term search to top-level chats locally and trusts server matches', () => {
    const rows = topLevelChats([userChat, { id: 'c9', topic: 'other' }], 'build fix', null);
    expect(rows).toHaveLength(1);
    expect(pull(rows[0])).toBe('c1');

    // Server content matches (whose topic does not contain the term) pass through intact.
    const contentHit = { id: 'c10', topic: 'Weekly check', matchSnippet: '…redis lease reaper…' };
    const serverRows = topLevelChats([userChat], 'redis lease', [contentHit, childChat]);
    expect(serverRows.map((c) => pull(c))).toEqual(['c10']);
  });

  it('groups only RUNNING agents under their parent', () => {
    const agents = [
      { name: 'audit-auth', parentChatId: 'c1', status: 'running' },
      { name: 'audit-net', parentChatId: 'c1', status: 'finished' },
      { name: 'audit-billing', parentChatId: 'c1', status: 'interrupting' },
      { name: 'orphan', parentChatId: '', status: 'running' },
    ];
    const grouped = liveSubagentsByParent(agents);
    const under = grouped.get('c1').map((a) => a.name);
    // A finished child must NOT linger: a long session would accumulate them.
    expect(under).toEqual(['audit-auth', 'audit-billing']);
    // An agent with no parent is a DATA problem, not a reason to hide it. It is
    // bucketed under "" so the UI can surface it; dropping the row silently is
    // how a running subagent became invisible in the field.
    expect(grouped.get('')).toHaveLength(1);
    expect(grouped.get('')[0].name).toBe('orphan');
  });

  it('returns an empty grouping when nothing is running', () => {
    expect(liveSubagentsByParent([]).size).toBe(0);
    expect(liveSubagentsByParent(undefined).size).toBe(0);
  });
});

function pull(chat) {
  return pick(chat, 'id');
}
