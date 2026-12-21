<!--
  AboutPanel — app identity, updates, and diagnostics.
  Renders embedded inside SettingsDialog (clean card layout) or standalone.
-->
<script setup>
import { ref, computed, onMounted } from 'vue';
import { getAppVersion, getDiagnosticsPath, getDiagnosticsTail, revealDiagnostics } from '../utils/desktopApi.js';
import { useUpdater } from '../utils/updater.js';
import WsPanel from '../panels/WsPanel.vue';
import { WsButton } from '../ui/index.js';
import { useToast } from '../ui/toast.js';

const props = defineProps({
  embedded: { type: Boolean, default: false },
});
const open = defineModel('open', { type: Boolean, default: true });
const toast = useToast();
const updater = useUpdater();

const logPath = ref('');
const appVersion = ref('');

const statusText = computed(() => {
  const st = updater.state.value;
  const ver = updater.availableVersion.value;
  if (st === 'checking') return 'Checking…';
  if (st === 'available') return `Update v${ver} available`;
  if (st === 'downloading') return `Downloading v${ver}…`;
  if (st === 'uptodate') return 'Up to date';
  if (st === 'installed') return `v${ver} ready (restart to apply)`;
  if (st === 'error') return updater.errorMessage.value || 'Update check failed';
  return 'Check for the latest release';
});

async function load() {
  logPath.value = await getDiagnosticsPath().catch(() => '');
  appVersion.value = await getAppVersion().catch(() => '');
}

onMounted(load);

async function checkForUpdates() {
  await updater.checkForUpdate({ silent: false });
}

async function installUpdate() {
  await updater.installAvailableUpdate(toast);
}

async function copyDiagnostics() {
  try {
    const tail = await getDiagnosticsTail(300);
    if (!tail) {
      toast.add({ severity: 'info', summary: 'Log is empty', detail: 'Nothing has been recorded yet.', life: 4000 });
      return;
    }
    await navigator.clipboard.writeText(tail);
    toast.add({ severity: 'success', summary: 'Diagnostics copied', detail: 'Paste it into your report.', life: 4000 });
  } catch (e) {
    toast.add({ severity: 'error', summary: 'Could not copy', detail: e?.message || 'Try opening the log folder instead.', life: 5000 });
  }
}

async function showLogFolder() {
  try {
    await revealDiagnostics();
  } catch {
    /* path is already visible */
  }
}
</script>

<template>
  <component :is="props.embedded ? 'div' : WsPanel"
             v-bind="props.embedded
               ? { class: 'about-root about-root--embedded' }
               : { open, 'onUpdate:open': (v) => { open = v; }, panelId: 'about', title: 'About', noSearch: true, tabLabel: 'About panel' }">
    <!-- Brand & version identity card -->
    <div class="about-hero">
      <div class="about-brand">
        <img src="../assets/ajelixcode-logo-light-bg.png" alt="AjelixCode" class="about-logo about-logo--light" />
        <img src="../assets/ajelixcode-logo-dark-bg.png" alt="AjelixCode" class="about-logo about-logo--dark" aria-hidden="true" />
        <div class="about-meta">
          <span class="about-pill">v{{ appVersion || '0.0.0' }}</span>
          <span class="about-meta-chip">Apache-2.0</span>
        </div>
      </div>
    </div>

    <!-- Updates -->
    <section class="about-group">
      <div class="about-label">Updates</div>
      <div class="about-card">
        <div class="about-card-row">
          <span class="about-status" :class="{ 'is-error': updater.state.value === 'error', 'is-ok': updater.state.value === 'uptodate' || updater.state.value === 'installed' || updater.state.value === 'available' }">
            {{ statusText }}
          </span>
          <WsButton
            v-if="updater.state.value === 'available' || updater.state.value === 'downloading'"
            variant="primary"
            size="sm"
            :disabled="updater.state.value === 'downloading'"
            @click="installUpdate"
          >
            {{ updater.state.value === 'downloading' ? 'Installing…' : 'Install update' }}
          </WsButton>
          <WsButton
            v-else
            variant="secondary"
            size="sm"
            :disabled="updater.state.value === 'checking' || updater.state.value === 'installed'"
            @click="checkForUpdates"
          >
            {{ updater.state.value === 'checking' ? 'Checking…' : updater.state.value === 'installed' ? 'Restart to apply' : 'Check for updates' }}
          </WsButton>
        </div>
      </div>
    </section>

    <!-- Diagnostics -->
    <section class="about-group">
      <div class="about-label">Diagnostics log</div>
      <div class="about-card about-card--stack">
        <div class="about-path" :title="logPath">{{ logPath || 'Log file unavailable' }}</div>
        <div class="about-actions">
          <WsButton variant="secondary" size="sm" @click="copyDiagnostics">Copy log tail</WsButton>
          <WsButton variant="ghost" size="sm" @click="showLogFolder">Open log folder</WsButton>
        </div>
      </div>
    </section>
  </component>
</template>

<style scoped>
.about-root { display: flex; flex-direction: column; gap: 18px; padding: 12px 14px; font-family: var(--ws-font-ui); }
.about-root--embedded { padding: 0; }

.about-hero {
  display: flex; flex-direction: column; gap: 8px;
  padding: 14px 16px;
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg);
  background: var(--ws-surface-50);
}
.about-brand { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
.about-logo { height: 22px; width: auto; object-fit: contain; }
.about-logo--dark { display: none; }
:global(.app-dark) .about-logo--light { display: none; }
:global(.app-dark) .about-logo--dark { display: inline-block; }

.about-pill {
  font-family: var(--ws-font-mono);
  font-size: var(--ws-fs-12);
  font-weight: 500;
  color: var(--ws-primary);
  background: var(--ws-primary-light);
  padding: 2px 8px;
  border-radius: var(--ws-radius-sm);
}
.about-tagline {
  margin: 0;
  font-size: var(--ws-fs-13);
  line-height: 1.5;
  color: var(--ws-muted);
}
.about-meta { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.about-meta-chip {
  font-size: var(--ws-fs-11);
  color: var(--ws-muted);
  background: var(--ws-surface);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-sm);
  padding: 2px 8px;
}

.about-group { display: flex; flex-direction: column; gap: 8px; }
.about-label {
  font-size: var(--ws-fs-11);
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: .04em;
  color: var(--ws-muted);
}

.about-card {
  padding: 12px 14px;
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-md);
  background: var(--ws-surface);
}
.about-card--stack { display: flex; flex-direction: column; gap: 10px; }
.about-card-row {
  display: flex; align-items: center; justify-content: space-between;
  gap: 12px; flex-wrap: wrap;
}

.about-status {
  font-size: var(--ws-fs-12);
  color: var(--ws-muted);
  line-height: 1.45;
}
.about-status.is-ok { color: var(--ws-ink); font-weight: 500; }
.about-status.is-error { color: var(--ws-error); }

.about-path {
  padding: 8px 10px;
  border-radius: var(--ws-radius-sm);
  background: var(--ws-code-bg);
  border: 1px solid var(--ws-border);
  font-family: var(--ws-font-mono);
  font-size: var(--ws-fs-12);
  color: var(--ws-muted);
  word-break: break-all;
}
.about-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
</style>
