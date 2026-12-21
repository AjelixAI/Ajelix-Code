<!--
  SettingsDialog — unified native 2-pane Settings modal for AjelixCode.

  Consolidates app-level configuration (General, Models & Providers,
  Permissions, About) out of the right workspace rail so the rail stays
  focused on active workspace/agent tools.
-->
<script setup>
import { computed, defineAsyncComponent, ref, watch } from 'vue';
import { invoke } from '@tauri-apps/api/core';
import WsDialog from '../ui/WsDialog.vue';
import WsIcon from '../ui/WsIcon.vue';
import { useShell } from '../shell/useShell.js';
import { useChatStore } from '../stores/chat.js';
import { useUpdater } from '../utils/updater.js';

const ProviderPanel = defineAsyncComponent(() => import('./ProviderPanel.vue'));
const PermissionsPanel = defineAsyncComponent(() => import('./PermissionsPanel.vue'));
const AboutPanel = defineAsyncComponent(() => import('./AboutPanel.vue'));

const shell = useShell();
const chat = useChatStore();
const updater = useUpdater();

const TABS = [
  { id: 'general', label: 'General', icon: 'sliders-h' },
  { id: 'providers', label: 'Models', icon: 'key' },
  { id: 'permissions', label: 'Permissions', icon: 'lock' },
  { id: 'about', label: 'About', icon: 'info-circle' },
];

const THEME_OPTIONS = [
  { id: 'system', label: 'System' },
  { id: 'light', label: 'Light' },
  { id: 'dark', label: 'Dark' },
];

const MODE_OPTIONS = [
  { id: 'code', label: 'Code', desc: 'Edit files and run tools' },
  { id: 'plan', label: 'Plan', desc: 'Read-only planning' },
];

const SHORTCUTS = [
  { keys: 'Ctrl + ,', action: 'Settings' },
  { keys: 'Ctrl + B', action: 'Toggle sidebar' },
  { keys: 'Shift + Tab', action: 'Switch Code / Plan' },
  { keys: '/', action: 'Slash commands' },
];

const COMPACT_MIN = 50;
const COMPACT_MAX = 95;
const COMPACT_DEFAULT = 90;

const activeTab = computed(() => TABS.find((t) => t.id === shell.settingsTab.value) || TABS[0]);
const gitCoAuthor = ref(true);
const savingCoAuthor = ref(false);
const notifyOnComplete = ref(true);
const notifyTaskbarBadge = ref(true);
const savingNotify = ref(false);
const testingNotify = ref(false);
const autoCompactionPercent = ref(COMPACT_DEFAULT);
const savingCompaction = ref(false);

const compactionFillPct = computed(() => {
  const pct = Math.min(COMPACT_MAX, Math.max(COMPACT_MIN, Number(autoCompactionPercent.value) || COMPACT_DEFAULT));
  return ((pct - COMPACT_MIN) / (COMPACT_MAX - COMPACT_MIN)) * 100;
});

function clampCompaction(val) {
  const n = Math.round(Number(val));
  if (!Number.isFinite(n)) return COMPACT_DEFAULT;
  return Math.min(COMPACT_MAX, Math.max(COMPACT_MIN, n));
}

async function loadGeneralSettings() {
  try {
    const s = await invoke('settings_get');
    gitCoAuthor.value = s?.gitCoAuthor !== false;
    notifyOnComplete.value = s?.notifyOnComplete !== false;
    notifyTaskbarBadge.value = s?.notifyTaskbarBadge !== false;
    const pct = s?.autoCompactionPercent != null
      ? clampCompaction(s.autoCompactionPercent)
      : COMPACT_DEFAULT;
    autoCompactionPercent.value = pct;
    shell.setAutoCompactionPercent?.(pct);
  } catch {
    gitCoAuthor.value = true;
    notifyOnComplete.value = true;
    notifyTaskbarBadge.value = true;
    autoCompactionPercent.value = COMPACT_DEFAULT;
  }
}

async function toggleNotifySetting(key) {
  if (savingNotify.value) return;
  const target = key === 'notifyOnComplete' ? notifyOnComplete : notifyTaskbarBadge;
  const next = !target.value;
  target.value = next;
  savingNotify.value = true;
  try {
    const current = (await invoke('settings_get').catch(() => ({}))) || {};
    await invoke('settings_save', { settings: { ...current, [key]: next } });
  } catch {
    target.value = !next;
  } finally {
    savingNotify.value = false;
  }
}

async function sendTestNotification() {
  if (testingNotify.value) return;
  testingNotify.value = true;
  try {
    await invoke('notification_test');
  } catch {
    // ignore if notifications are blocked at OS level
  } finally {
    testingNotify.value = false;
  }
}

async function saveAutoCompaction(val) {
  const next = clampCompaction(val);
  autoCompactionPercent.value = next;
  shell.setAutoCompactionPercent?.(next);
  savingCompaction.value = true;
  try {
    const current = (await invoke('settings_get').catch(() => ({}))) || {};
    await invoke('settings_save', { settings: { ...current, autoCompactionPercent: next } });
  } catch {
    // keep local display; next open re-reads persisted value
  } finally {
    savingCompaction.value = false;
  }
}

async function toggleGitCoAuthor() {
  if (savingCoAuthor.value) return;
  const next = !gitCoAuthor.value;
  gitCoAuthor.value = next;
  savingCoAuthor.value = true;
  try {
    const current = (await invoke('settings_get').catch(() => ({}))) || {};
    await invoke('settings_save', { settings: { ...current, gitCoAuthor: next } });
  } catch {
    gitCoAuthor.value = !next;
  } finally {
    savingCoAuthor.value = false;
  }
}

watch(() => shell.settingsOpen.value, (open) => {
  if (open) void loadGeneralSettings();
}, { immediate: true });

function selectTab(id) {
  shell.settingsTab.value = id;
}

function setMode(mode) {
  if (typeof chat.setRunMode === 'function') {
    chat.setRunMode(mode);
  } else {
    chat.runMode = mode;
  }
}
</script>

<template>
  <WsDialog :open="shell.settingsOpen.value" title="Settings" width="760px"
            @close="shell.closeSettings()">
    <div class="set-layout">
      <nav class="set-nav" aria-label="Settings sections">
        <button v-for="t in TABS" :key="t.id" type="button"
                class="set-nav-item" :class="{ active: shell.settingsTab.value === t.id }"
                :aria-current="shell.settingsTab.value === t.id ? 'page' : undefined"
                @click="selectTab(t.id)">
          <WsIcon :name="t.icon" :size="14" class="set-nav-ico" />
          <span class="set-nav-label">{{ t.label }}</span>
          <span v-if="t.id === 'about' && updater.hasUpdate.value" class="set-nav-dot" aria-label="Update available"></span>
        </button>
      </nav>

      <section class="set-pane" :aria-label="activeTab.label">
        <header class="set-pane-head">
          <h2 class="set-pane-title">{{ activeTab.label }}</h2>
        </header>

        <div class="set-pane-body">
          <!-- General tab -->
          <div v-if="shell.settingsTab.value === 'general'" class="set-general">
            <div class="set-group">
              <span class="set-label">Appearance</span>
              <div class="set-seg" role="radiogroup" aria-label="Theme">
                <button v-for="opt in THEME_OPTIONS" :key="opt.id" type="button"
                        role="radio" :aria-checked="shell.theme.value === opt.id"
                        class="set-seg-btn" :class="{ active: shell.theme.value === opt.id }"
                        @click="shell.setTheme(opt.id)">
                  {{ opt.label }}
                </button>
              </div>
            </div>

            <div class="set-group">
              <span class="set-label">Default mode</span>
              <div class="set-mode-grid" role="radiogroup" aria-label="Agent mode">
                <button v-for="opt in MODE_OPTIONS" :key="opt.id" type="button"
                        role="radio" :aria-checked="(chat.runMode || 'code') === opt.id"
                        class="set-mode-card" :class="{ active: (chat.runMode || 'code') === opt.id }"
                        @click="setMode(opt.id)">
                  <span class="set-mode-title">{{ opt.label }}</span>
                  <span class="set-mode-desc">{{ opt.desc }}</span>
                </button>
              </div>
            </div>

            <div class="set-group">
              <div class="set-group-head">
                <span class="set-label">Context</span>
                <button
                  v-if="autoCompactionPercent !== COMPACT_DEFAULT"
                  type="button"
                  class="set-reset-btn"
                  :disabled="savingCompaction"
                  @click="saveAutoCompaction(COMPACT_DEFAULT)"
                >
                  Reset to {{ COMPACT_DEFAULT }}%
                </button>
              </div>
              <div class="set-slider-card">
                <div class="set-slider-top">
                  <div class="set-toggle-copy">
                    <span class="set-mode-title">Auto-compaction threshold</span>
                    <span class="set-mode-desc">Summarizes older turns automatically when context reaches this fill level.</span>
                  </div>
                  <span class="set-slider-value">{{ autoCompactionPercent }}%</span>
                </div>
                <input
                  type="range"
                  class="set-range"
                  :min="COMPACT_MIN"
                  :max="COMPACT_MAX"
                  step="5"
                  :value="autoCompactionPercent"
                  :style="{ '--fill': compactionFillPct + '%' }"
                  aria-label="Auto-compaction threshold percentage"
                  @input="autoCompactionPercent = clampCompaction($event.target.value); shell.setAutoCompactionPercent?.(autoCompactionPercent)"
                  @change="saveAutoCompaction($event.target.value)"
                />
                <div class="set-slider-scale" aria-hidden="true">
                  <span>50% · Earlier</span>
                  <span>75%</span>
                  <span>90% · Default</span>
                  <span>95%</span>
                </div>
              </div>
            </div>

            <div class="set-group">
              <div class="set-group-head">
                <span class="set-label">Notifications</span>
                <button
                  v-if="notifyOnComplete || notifyTaskbarBadge"
                  type="button"
                  class="set-reset-btn"
                  :disabled="testingNotify"
                  @click="sendTestNotification"
                >
                  Test
                </button>
              </div>
              <div class="set-toggle-stack">
                <button
                  type="button"
                  role="switch"
                  :aria-checked="notifyOnComplete"
                  :disabled="savingNotify"
                  class="set-toggle-row set-toggle-row--stacked"
                  @click="toggleNotifySetting('notifyOnComplete')"
                >
                  <span class="set-toggle-copy">
                    <span class="set-mode-title">Desktop notification</span>
                    <span class="set-mode-desc">Show a system notification when the agent finishes in the background.</span>
                  </span>
                  <span class="set-switch" :class="{ active: notifyOnComplete }" aria-hidden="true">
                    <span class="set-switch-knob" />
                  </span>
                </button>
                <button
                  type="button"
                  role="switch"
                  :aria-checked="notifyTaskbarBadge"
                  :disabled="savingNotify"
                  class="set-toggle-row set-toggle-row--stacked"
                  @click="toggleNotifySetting('notifyTaskbarBadge')"
                >
                  <span class="set-toggle-copy">
                    <span class="set-mode-title">Taskbar icon badge</span>
                    <span class="set-mode-desc">Show a notification dot on the app icon until you return to AjelixCode.</span>
                  </span>
                  <span class="set-switch" :class="{ active: notifyTaskbarBadge }" aria-hidden="true">
                    <span class="set-switch-knob" />
                  </span>
                </button>
              </div>
            </div>

            <div class="set-group">
              <span class="set-label">Git commits</span>
              <button
                type="button"
                role="switch"
                :aria-checked="gitCoAuthor"
                :disabled="savingCoAuthor"
                class="set-toggle-row"
                @click="toggleGitCoAuthor"
              >
                <span class="set-toggle-copy">
                  <span class="set-mode-title">Include "Co-Authored-By: Ajelix" trailer</span>
                  <span class="set-mode-desc">Adds Co-Authored-By: Ajelix &lt;noreply@ajelix.com&gt; to agent git commits.</span>
                </span>
                <span class="set-switch" :class="{ active: gitCoAuthor }" aria-hidden="true">
                  <span class="set-switch-knob" />
                </span>
              </button>
            </div>

            <div class="set-group">
              <span class="set-label">Shortcuts</span>
              <ul class="set-keys">
                <li v-for="s in SHORTCUTS" :key="s.keys" class="set-key-row">
                  <span class="set-key-action">{{ s.action }}</span>
                  <kbd class="set-kbd">{{ s.keys }}</kbd>
                </li>
              </ul>
            </div>
          </div>

          <!-- Models & Providers tab -->
          <ProviderPanel v-else-if="shell.settingsTab.value === 'providers'" embedded />

          <!-- Permissions tab -->
          <PermissionsPanel v-else-if="shell.settingsTab.value === 'permissions'" embedded />

          <!-- About tab -->
          <AboutPanel v-else-if="shell.settingsTab.value === 'about'" embedded />
        </div>
      </section>
    </div>
  </WsDialog>
</template>

<style scoped>
.set-layout {
  display: grid;
  grid-template-columns: 188px minmax(0, 1fr);
  min-height: 460px;
  max-height: 68dvh;
  margin: -20px;
  font-family: var(--ws-font-ui);
}

.set-nav {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 12px 10px;
  border-right: 1px solid var(--ws-border);
  background: var(--ws-surface-50);
}

.set-nav-item {
  display: flex;
  align-items: center;
  gap: 9px;
  width: 100%;
  padding: 8px 10px;
  border: 0;
  border-radius: var(--ws-radius-md);
  background: none;
  color: var(--ws-muted);
  font-family: inherit;
  font-size: var(--ws-fs-13);
  text-align: left;
  cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}

.set-nav-item:hover {
  background: var(--ws-surface-100);
  color: var(--ws-ink);
}

.set-nav-item.active {
  background: var(--ws-surface);
  color: var(--ws-ink);
  font-weight: 500;
  box-shadow: var(--ws-shadow-1);
}

.set-nav-ico { flex: none; color: inherit; }
.set-nav-label { min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.set-nav-dot {
  margin-left: auto;
  width: 7px;
  height: 7px;
  border-radius: 999px;
  background: #f59e0b;
  flex: none;
}

.set-pane {
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
}

.set-pane-head {
  padding: 16px 20px 12px;
  border-bottom: 1px solid var(--ws-border);
}

.set-pane-title {
  margin: 0;
  font-size: var(--ws-fs-15);
  font-weight: 600;
  color: var(--ws-ink);
}

.set-pane-sub {
  margin: 2px 0 0;
  font-size: var(--ws-fs-12);
  color: var(--ws-muted);
}

.set-pane-body {
  flex: 1;
  overflow-y: auto;
  padding: 16px 20px 20px;
}

.set-general {
  display: flex;
  flex-direction: column;
  gap: 20px;
}

.set-group {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.set-group-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 8px;
}

.set-label {
  font-size: var(--ws-fs-11);
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: .04em;
  color: var(--ws-muted);
}

.set-hint {
  font-size: var(--ws-fs-11);
  color: var(--ws-muted);
}

.set-seg {
  display: inline-grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 4px;
  padding: 3px;
  border-radius: var(--ws-radius-md);
  background: var(--ws-surface-100);
  border: 1px solid var(--ws-border);
  max-width: 280px;
}

.set-seg-btn {
  padding: 6px 10px;
  border: 0;
  border-radius: var(--ws-radius-sm);
  background: transparent;
  color: var(--ws-muted);
  font-size: var(--ws-fs-12);
  font-weight: 500;
  cursor: pointer;
  transition: all var(--ws-dur-fast) ease;
}

.set-seg-btn:hover { color: var(--ws-ink); }
.set-seg-btn.active {
  background: var(--ws-surface);
  color: var(--ws-ink);
  box-shadow: var(--ws-shadow-1);
}

.set-mode-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 8px;
}

.set-mode-card {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 10px 12px;
  border-radius: var(--ws-radius-md);
  border: 1px solid var(--ws-border);
  background: var(--ws-surface);
  text-align: left;
  cursor: pointer;
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}

.set-mode-card:hover { background: var(--ws-surface-50); }
.set-mode-card.active {
  border-color: var(--ws-primary);
  background: var(--ws-primary-light);
}

.set-mode-title { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); }
.set-mode-desc { font-size: var(--ws-fs-11); color: var(--ws-muted); }

.set-keys {
  list-style: none;
  margin: 0;
  padding: 0;
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-md);
  overflow: hidden;
}

.set-key-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 8px 12px;
  font-size: var(--ws-fs-12);
  color: var(--ws-ink);
  border-bottom: 1px solid var(--ws-border);
}

.set-key-row:last-child { border-bottom: 0; }

.set-kbd {
  font-family: var(--ws-font-mono);
  font-size: var(--ws-fs-11);
  padding: 2px 7px;
  border-radius: var(--ws-radius-sm);
  border: 1px solid var(--ws-border);
  background: var(--ws-code-bg);
  color: var(--ws-muted);
}

.set-toggle-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  width: 100%;
  padding: 10px 12px;
  text-align: left;
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-md);
  background: var(--ws-surface);
  cursor: pointer;
  transition: border-color var(--ws-dur-fast) var(--ws-ease-out), background var(--ws-dur-fast) var(--ws-ease-out);
}
.set-toggle-row:hover { background: var(--ws-surface-50); }
.set-toggle-stack {
  display: flex;
  flex-direction: column;
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-md);
  overflow: hidden;
  background: var(--ws-surface);
}
.set-toggle-row--stacked {
  border: 0;
  border-radius: 0;
  border-bottom: 1px solid var(--ws-border);
}
.set-toggle-row--stacked:last-child { border-bottom: 0; }
.set-toggle-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.set-switch {
  position: relative;
  flex-shrink: 0;
  width: 34px;
  height: 20px;
  border-radius: 999px;
  background: var(--ws-border-strong, #d4d4d8);
  transition: background var(--ws-dur-fast) var(--ws-ease-out);
}
.set-switch.active { background: var(--ws-primary); }
.set-switch-knob {
  position: absolute;
  top: 2px;
  left: 2px;
  width: 16px;
  height: 16px;
  border-radius: 999px;
  background: #fff;
  transition: transform var(--ws-dur-fast) var(--ws-ease-out);
}
.set-switch.active .set-switch-knob { transform: translateX(14px); }

.set-reset-btn {
  padding: 0;
  border: 0;
  background: none;
  color: var(--ws-primary);
  font-family: inherit;
  font-size: var(--ws-fs-11);
  font-weight: 500;
  cursor: pointer;
}
.set-reset-btn:hover { text-decoration: underline; }
.set-reset-btn:disabled { opacity: 0.5; cursor: default; }

.set-slider-card {
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 12px 14px;
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-md);
  background: var(--ws-surface);
}

.set-slider-top {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 14px;
}

.set-slider-value {
  flex: none;
  padding: 2px 8px;
  border-radius: var(--ws-radius-sm);
  border: 1px solid var(--ws-border);
  background: var(--ws-surface-50);
  color: var(--ws-ink);
  font-family: var(--ws-font-mono);
  font-size: var(--ws-fs-12);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  line-height: 1.4;
}

.set-range {
  -webkit-appearance: none;
  appearance: none;
  width: 100%;
  height: 5px;
  margin: 2px 0;
  border-radius: 999px;
  background: linear-gradient(
    to right,
    var(--ws-primary) 0%,
    var(--ws-primary) var(--fill, 88.8%),
    var(--ws-surface-100) var(--fill, 88.8%),
    var(--ws-surface-100) 100%
  );
  outline: none;
  cursor: pointer;
}

.set-range::-webkit-slider-thumb {
  -webkit-appearance: none;
  appearance: none;
  width: 16px;
  height: 16px;
  border-radius: 999px;
  background: var(--ws-surface);
  border: 2px solid var(--ws-primary);
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.16);
  transition: transform var(--ws-dur-fast) ease, box-shadow var(--ws-dur-fast) ease;
}

.set-range::-webkit-slider-thumb:hover {
  transform: scale(1.08);
  box-shadow: 0 0 0 4px color-mix(in srgb, var(--ws-primary) 16%, transparent);
}

.set-range:focus-visible::-webkit-slider-thumb {
  box-shadow: 0 0 0 4px color-mix(in srgb, var(--ws-primary) 24%, transparent);
}

.set-range::-moz-range-thumb {
  width: 16px;
  height: 16px;
  border-radius: 999px;
  background: var(--ws-surface);
  border: 2px solid var(--ws-primary);
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.16);
  transition: transform var(--ws-dur-fast) ease, box-shadow var(--ws-dur-fast) ease;
}

.set-slider-scale {
  display: flex;
  align-items: center;
  justify-content: space-between;
  font-size: var(--ws-fs-11);
  color: var(--ws-muted);
  font-variant-numeric: tabular-nums;
}

@media (max-width: 640px) {
  .set-layout {
    grid-template-columns: 1fr;
    max-height: 76vh;
  }
  .set-nav {
    flex-direction: row;
    overflow-x: auto;
    border-right: 0;
    border-bottom: 1px solid var(--ws-border);
  }
  .set-nav-item { width: auto; flex: none; }
}
</style>
