// Panel registry — the ONE source of truth for right-dock destinations.
// Panels are EXCLUSIVE: at most one docked at a time (shell.dockPanel holds
// the active name). FilePreview keeps its own slot beside the dock zone.
// Components stay lazy: `load` is only invoked when the panel first docks
// (defineAsyncComponent in WsAppShell), so the initial bundle carries none
// of the seven panels.
// Every entry may carry `hidden: true` — the panel stays registered and its
// component still loads on demand, it just does not appear in the rail (and so
// cannot be docked). Flip the flag back to expose it; nothing else changes.
export const PANELS = [
  { name: 'files', label: 'Workspace', icon: 'folder', load: () => import('../components/FilePanel.vue') },
  { name: 'changes', label: 'Changes', icon: 'history', load: () => import('../components/ChangesPanel.vue') },
  { name: 'tasks', label: 'Tasks', icon: 'check-circle', load: () => import('../components/TasksPanel.vue') },
  { name: 'skills', label: 'Skills', icon: 'bolt', load: () => import('../components/SkillsPanel.vue') },
  { name: 'playbooks', label: 'Playbooks', icon: 'book', load: () => import('../components/PlaybooksPanel.vue') },
  // Knowledge bases are NOT shipping yet. The panel, its API, the agent
  // "knowledge" tool tab and the kb:<id> tool wiring all stay in place — this
  // flag only keeps the surface out of the rail until the feature lands.
  // Remove `hidden: true` to expose it again.
  { name: 'knowledge', label: 'Knowledge', icon: 'database', hidden: true, load: () => import('../components/KnowledgeBasePanel.vue') },
  { name: 'mcp', label: 'MCP', icon: 'server', load: () => import('../components/McpPanel.vue') },
  { name: 'agents', label: 'Agents', icon: 'users', load: () => import('../components/AgentsPanel.vue') },
  { name: 'permissions', label: 'Permissions', icon: 'lock', load: () => import('../components/PermissionsPanel.vue') },
];

/// Panels the UI may show — the registry minus anything flagged `hidden`.
export const VISIBLE_PANELS = PANELS.filter(p => !p.hidden);
