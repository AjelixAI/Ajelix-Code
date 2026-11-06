// Playbook UI directives — the agent's system prompt owns the full contract
// (ConfigurableAgentPrompt <playbook_user_actions>); the chat only ships these
// tagged one-liners and renders them as chips instead of raw text bubbles.
// Detect: returns { kind: 'create' } | { kind: 'play', name } | null.
export function parsePlaybookTag(text) {
  if (typeof text !== 'string') return null;
  if (text.startsWith('[PLAYBOOK_CREATE]')) return { kind: 'create' };
  const play = text.match(/^\[PLAYBOOK_PLAY\]\s*Play the playbook "([^"]+)"/);
  if (play) return { kind: 'play', name: play[1] };
  return null;
}
