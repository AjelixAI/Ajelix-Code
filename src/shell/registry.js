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
  // Plugins sit beside Skills because they are the INSTALL unit behind it:
  // a plugin ships one or more skills. Keeping it as a corner of the Skills
  // plus-menu made the feature unfindable.
  { name: 'plugins', label: 'Plugins', icon: 'box', load: () => import('../components/PluginsPanel.vue') },
  { name: 'playbooks', label: 'Playbooks', icon: 'book', load: () => import('../components/PlaybooksPanel.vue') },
  { name: 'mcp', label: 'MCP', icon: 'server', load: () => import('../components/McpPanel.vue') },
  { name: 'agents', label: 'Agents', icon: 'users', load: () => import('../components/AgentsPanel.vue') },
];

/// Panels the UI may show — the registry minus anything flagged `hidden`.
export const VISIBLE_PANELS = PANELS.filter(p => !p.hidden);
