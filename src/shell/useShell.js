// Shell state singleton — sidebar, rail, dock, theme, breakpoints.
// One composable instance created by WsAppShell and provide()'d as 'ws-shell';
// children (TopNav, Sidebar, Rail, panels) inject it via useShell().
import { computed, inject, ref, watch } from 'vue';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { persisted } from '../utils/persist.js';

const KEY = 'ws.shell';

export function createShellState() {
  const prefs = persisted(KEY, { sidebarOpen: true, theme: 'system' });

  const sidebarOpen = ref(prefs.value.sidebarOpen !== false);
  watch(sidebarOpen, v => { prefs.value = { ...prefs.value, sidebarOpen: v }; });

  // ── responsive stage ──
  const mqRailIcons = ref(null);
  const mqMobile = ref(null);
  const isRailIcons = ref(false);   // ≤1100px: rail shows icons only
  const isMobile = ref(false);      // ≤900px: drawer sidebar, sheet docks
  function syncMq() {
    isRailIcons.value = window.matchMedia('(max-width: 1100px)').matches;
    isMobile.value = window.matchMedia('(max-width: 900px)').matches;
  }
  if (typeof window !== 'undefined') {
    syncMq();
    window.addEventListener('resize', syncMq, { passive: true });
  }

  // ── right dock (exclusive panel) ──
  const dockPanel = ref(null);      // registry name | null
  const settingsOpen = ref(false);
  const settingsTab = ref('general'); // 'general' | 'providers' | 'permissions' | 'about'

  function openSettings(tab = 'general') {
    settingsTab.value = tab || 'general';
    settingsOpen.value = true;
  }
  function closeSettings() {
    settingsOpen.value = false;
  }
  function openDock(name) {
    if (name === 'providers' || name === 'permissions' || name === 'about' || name === 'settings') {
      openSettings(name === 'settings' ? 'general' : name);
      return;
    }
    dockPanel.value = dockPanel.value === name ? null : name;
  }
  function closeDock() { dockPanel.value = null; }

  // ── theme ──
  const theme = ref(prefs.value.theme || 'system'); // light | dark | system
  const prefersDark = ref(window.matchMedia('(prefers-color-scheme: dark)').matches);
  window.matchMedia('(prefers-color-scheme: dark)').addEventListener?.('change', e => { prefersDark.value = e.matches; });
  const resolvedTheme = computed(() => theme.value === 'system' ? (prefersDark.value ? 'dark' : 'light') : theme.value);
  watch(resolvedTheme, t => {
    const isDark = t === 'dark';
    document.documentElement.classList.toggle('app-dark', isDark);
    document.documentElement.classList.toggle('dark', isDark);
    document.documentElement.style.colorScheme = isDark ? 'dark' : 'light';
  }, { immediate: true });
  watch(theme, t => { prefs.value = { ...prefs.value, theme: t }; });
  function setTheme(t) { theme.value = t; }

  // ── auto-compaction threshold (synced with native settings) ──
  const autoCompactionPercent = ref(90);
  function setAutoCompactionPercent(pct) {
    const n = Math.round(Number(pct));
    if (Number.isFinite(n)) autoCompactionPercent.value = Math.min(95, Math.max(50, n));
  }
  invoke('settings_get')
    .then((s) => { if (s?.autoCompactionPercent != null) setAutoCompactionPercent(s.autoCompactionPercent); })
    .catch(() => {});

  // ── live running scheduled playbooks (shared by WsRail + PlaybooksPanel) ──
  const runningPlaybookIds = ref([]);
  invoke('playbook_running_list')
    .then((ids) => { if (Array.isArray(ids)) runningPlaybookIds.value = ids; })
    .catch(() => {});
  listen('playbook-run-state', ({ payload }) => {
    if (Array.isArray(payload?.runningIds)) {
      runningPlaybookIds.value = payload.runningIds;
    }
  }).catch(() => {});

  function toggleSidebar() { sidebarOpen.value = !sidebarOpen.value; }

  // ── global keys ──
  window.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'b') { e.preventDefault(); toggleSidebar(); }
    if ((e.ctrlKey || e.metaKey) && e.key === ',') { e.preventDefault(); settingsOpen.value = !settingsOpen.value; }
  });

  return {
    sidebarOpen, toggleSidebar,
    isRailIcons, isMobile,
    dockPanel, openDock, closeDock,
    settingsOpen, settingsTab, openSettings, closeSettings,
    theme, resolvedTheme, setTheme,
    autoCompactionPercent, setAutoCompactionPercent,
    runningPlaybookIds,
  };
}

export function useShell() {
  return inject('ws-shell');
}
