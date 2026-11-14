<!--
  PermissionsPanel — external directory grants.

  Everything inside a project is scoped to that folder. An agent that needs to
  read reference material elsewhere (a spec repo, ~/reference) is DENIED until
  the user grants that directory, and reads are read-only: a grant lets the
  agent consult a folder, never modify it.

  This is opencode's `external_directory` permission, minus the prompt: grants
  are explicit and durable, so the agent cannot widen its own reach by asking
  repeatedly mid-run.
-->
<script setup>
import { ref, onMounted, computed, watch } from 'vue';
import { api, ApiUnauthorized } from '../utils/api.js';
import { invoke } from '@tauri-apps/api/core';
import { check } from '@tauri-apps/plugin-updater';
import { chooseProjectFolder } from '../utils/api.js';
import WsPanel from '../panels/WsPanel.vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';
import { WsIcon, WsButton } from '../ui/index.js';
import { useToast } from 'primevue/usetoast';
import { useChatStore } from '../stores/chat.js';

const open = defineModel('open', { type: Boolean, default: true });
const emit = defineEmits(['preview', 'editai']);

const toast = useToast();
const chat = useChatStore();
const projectName = computed(() => chat.activeProject?.name || '');
const grants = ref([]);
const shellApprovals = ref([]);
const shellMode = ref('auto');
const logPath = ref('');
const updateState = ref('idle');   // idle | checking | available | uptodate | error
const updateVersion = ref('');
const updateError = ref('');
const busy = ref(false);
const loading = ref(false);
const error = ref('');

async function load() {
  loading.value = true;
  error.value = '';
  try {
    const [dirs, shells] = await Promise.all([
      api('/api/permissions/external-directories'),
      api('/api/permissions/shell-approvals').catch(() => []),
    ]);
    grants.value = dirs;
    shellApprovals.value = shells;
    const pid = chat.activeProject?.id;
    shellMode.value = pid
      ? await invoke('shell_approval_mode', { projectId: pid }).catch(() => 'auto')
      : 'auto';
    logPath.value = await invoke('diagnostics_path').catch(() => '');
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) error.value = e?.message || 'Could not load permissions.';
  } finally {
    loading.value = false;
  }
}

async function addGrant(access = 'read') {
  if (busy.value) return;
  try {
    const dir = await chooseProjectFolder();
    if (!dir) return;
    busy.value = true;
    const saved = await api('/api/permissions/external-directories', {
      method: 'POST',
      body: { directory: dir, access },
    });
    await load();
    toast.add({
      severity: 'success',
      summary: 'Directory allowed',
      detail: saved.access === 'write'
        ? `${saved.directory} is now readable AND writable by the agent.`
        : `${saved.directory} is now readable by the agent (read-only).`,
      life: 4000,
    });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({ severity: 'error', summary: 'Could not allow that directory', detail: e?.message || 'Please try again.', life: 5000 });
    }
  } finally {
    busy.value = false;
  }
}

/**
 * Switch between running shell commands freely and being asked each time.
 *
 * Default is `auto`. The gate cannot contain a shell — a command runs with the
 * user's own authority either way — so it is a comfort setting, and asking on
 * every `ls` only teaches people to dismiss prompts unread.
 */
async function setShellMode(mode) {
  if (mode === shellMode.value) return;
  const previous = shellMode.value;
  shellMode.value = mode;
  try {
    const pid = chat.activeProject?.id;
    if (!pid) throw new Error('No project is open.');
    await invoke('shell_approval_mode_set', { projectId: pid, mode });
    toast.add({
      severity: 'success',
      summary: mode === 'auto' ? 'Commands run automatically' : 'Commands ask first',
      detail: mode === 'auto'
        ? 'No more approval prompts in this project.'
        : 'You will confirm each shell command.',
      life: 4000,
    });
  } catch (e) {
    shellMode.value = previous;   // reflect what is actually stored
    toast.add({ severity: 'error', summary: 'Could not save', detail: e?.message || 'Try again.', life: 5000 });
  }
}

/**
 * Check the signed release feed for a newer build.
 *
 * Manual only from here: an unattended background install would replace the
 * running binary while a run is in flight. The check is one HTTP GET; the
 * INSTALL is the user's decision, taken from this button.
 */
async function checkForUpdates() {
  if (updateState.value === 'checking') return;
  updateState.value = 'checking';
  updateError.value = '';
  try {
    const update = await check();
    if (!update) {
      updateState.value = 'uptodate';
      return;
    }
    updateVersion.value = update.version;
    updateState.value = 'available';
    await update.downloadAndInstall((event) => {
      if (event.event === 'Finished') {
        // The new binary replaces the running one on reload.
        toast.add({
          severity: 'success',
          summary: 'Update installed',
          detail: `AjelixCode ${update.version} is ready. Restart to use it.`,
          life: 8000,
        });
      }
    });
    updateState.value = 'installed';
  } catch (e) {
    updateState.value = 'error';
    updateError.value = e?.message || 'Update check failed.';
  }
}

/** Copy the log tail — the thing a support ticket actually needs. */
async function copyDiagnostics() {
  try {
    const tail = await invoke('diagnostics_tail', { lines: 300 });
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
    await invoke('diagnostics_reveal');
  } catch {
    /* the path is already on screen — nothing more to do */
  }
}

async function revokeShell(pattern) {
  busy.value = true;
  try {
    await api(`/api/permissions/shell-approvals/${encodeURIComponent(pattern)}`, { method: 'DELETE' });
    await load();
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({ severity: 'error', summary: 'Could not revoke that command', detail: e?.message || 'Please try again.', life: 5000 });
    }
  } finally {
    busy.value = false;
  }
}

async function revoke(dir) {
  busy.value = true;
  try {
    await api(`/api/permissions/external-directories/${encodeURIComponent(dir)}`, { method: 'DELETE' });
    await load();
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({ severity: 'error', summary: 'Could not revoke access', detail: e?.message || 'Please try again.', life: 5000 });
    }
  } finally {
    busy.value = false;
  }
}

// Grants belong to the ACTIVE project; switching projects must not show the
// previous project's list.
watch(() => chat.activeProject?.id, load);
onMounted(load);
</script>

<template>
  <WsPanel v-model:open="open" panel-id="permissions" title="Permissions"
           :count="grants.length ? String(grants.length) : ''"
           :busy="loading" :error="error" :no-search="true"
           tab-label="Permissions panel" @retry="load">
    <template #actions>
      <!-- Two explicit actions rather than a checkbox: granting WRITE outside
           the project is a different decision from granting read. -->
      <button type="button" class="perm-add" title="Allow reading a directory"
              aria-label="Allow reading a directory" :disabled="busy" @click="addGrant('read')">
        <WsIcon name="folder-open" :size="14" />
      </button>
      <button type="button" class="perm-add perm-add--write" title="Allow reading and writing a directory"
              aria-label="Allow reading and writing a directory" :disabled="busy" @click="addGrant('write')">
        <WsIcon name="pen-to-square" :size="13" />
      </button>
    </template>

    <p class="perm-note">
      Applies to <strong>{{ projectName || 'this project' }}</strong> only.
      The agent can read and write anywhere inside the project folder; anything
      outside it is denied until you allow the directory here. <strong>read</strong>
      lets the agent consult a folder; <strong>write</strong> also lets it change
      files there.
    </p>

    <ul v-if="grants.length" class="perm-list">
      <li v-for="grant in grants" :key="grant.path" class="perm-row">
        <WsIcon :name="grant.access === 'write' ? 'pen-to-square' : 'folder-open'" :size="14" class="perm-ico" />
        <span class="perm-path" :title="grant.path">{{ grant.path }}</span>
        <span class="perm-level" :class="{ 'is-write': grant.access === 'write' }">{{ grant.access }}</span>
        <button type="button" class="perm-revoke" :aria-label="'Revoke access to ' + grant.path"
                :title="'Revoke access to ' + grant.path" :disabled="busy" @click="revoke(grant.path)">
          <WsIcon name="times" :size="12" />
        </button>
      </li>
    </ul>

    <p class="perm-note perm-note--tight">Shell commands</p>
    <div class="perm-actions">
      <WsButton :variant="shellMode === 'auto' ? 'secondary' : 'ghost'" size="sm"
                @click="setShellMode('auto')">Run automatically</WsButton>
      <WsButton :variant="shellMode === 'ask' ? 'secondary' : 'ghost'" size="sm"
                @click="setShellMode('ask')">Ask first</WsButton>
    </div>
    <p class="perm-explain">
      A shell command runs with your own permissions. The prompt is a speed bump, not a
      sandbox, so "Run automatically" is the default — asking on every <code>ls</code> only
      teaches you to dismiss prompts without reading.
    </p>

    <template v-if="shellApprovals.length">
      <p class="perm-note perm-note--tight">Allowed shell commands</p>
      <ul class="perm-list">
        <li v-for="pattern in shellApprovals" :key="pattern" class="perm-row">
          <WsIcon name="code" :size="13" class="perm-ico" />
          <span class="perm-path">{{ pattern }}</span>
          <button type="button" class="perm-revoke" :aria-label="'Revoke ' + pattern"
                  :title="'Revoke ' + pattern" :disabled="busy" @click="revokeShell(pattern)">
            <WsIcon name="times" :size="12" />
          </button>
        </li>
      </ul>
    </template>

    <WsPanelEmpty v-if="!grants.length && !shellApprovals.length" icon="lock" label="Nothing granted"
                  hint="Everything the agent can reach lives inside the project folder." />

    <!-- Diagnostics: the log is the only artefact support can act on, so it
         must be reachable by the USER. Webview console output is not. -->
    <p class="perm-note perm-note--tight">Updates</p>
    <div class="perm-actions">
      <WsButton variant="secondary" size="sm" :disabled="updateState === 'checking'"
                @click="checkForUpdates">
        {{ updateState === 'checking' ? 'Checking…' : 'Check for updates' }}
      </WsButton>
      <span v-if="updateState === 'uptodate'" class="perm-update">Up to date</span>
      <span v-else-if="updateState === 'installed'" class="perm-update">Installed {{ updateVersion }} — restart</span>
      <span v-else-if="updateState === 'error'" class="perm-update perm-update--error" :title="updateError">
        {{ updateError }}
      </span>
    </div>

    <p class="perm-note perm-note--tight">Diagnostics</p>
    <p class="perm-logpath" :title="logPath">{{ logPath || 'unavailable' }}</p>
    <div class="perm-actions">
      <WsButton variant="secondary" size="sm" @click="copyDiagnostics">Copy log</WsButton>
      <WsButton variant="ghost" size="sm" @click="showLogFolder">Show folder</WsButton>
    </div>
  </WsPanel>
</template>

<style scoped>
.perm-add {
  width: 24px; height: 24px; min-height: 0;
  border: 0; border-radius: var(--ws-radius-md);
  background: none; color: var(--ws-muted);
  display: inline-grid; place-items: center; cursor: pointer;
}
.perm-add:hover:not(:disabled) { background: var(--ws-surface-50); color: var(--ws-ink); }
.perm-add--write:hover:not(:disabled) { color: var(--ws-error); }
.perm-add:disabled { opacity: .4; cursor: not-allowed; }

.perm-note--tight { padding-top: 10px; border-bottom: 0; }
.perm-note {
  margin: 0; padding: 8px 12px 10px;
  font-size: var(--ws-fs-12); line-height: 1.5; color: var(--ws-muted);
  border-bottom: 1px solid var(--ws-border);
}
.perm-list { list-style: none; margin: 0; padding: 4px 0; }
.perm-row {
  display: flex; align-items: center; gap: 7px;
  padding: 5px 12px;
  font-family: var(--ws-font-mono); font-size: var(--ws-fs-12);
  color: var(--ws-ink);
}
.perm-ico { flex: none; color: var(--ws-muted); }
.perm-path {
  flex: 1; min-width: 0;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  direction: ltr;
}
.perm-level {
  flex: none; font-family: var(--ws-font-ui); font-size: var(--ws-fs-10);
  text-transform: uppercase; letter-spacing: .04em;
  color: var(--ws-muted);
}
.perm-level.is-write { color: var(--ws-error); font-weight: 600; }
.perm-revoke {
  flex: none; width: 20px; height: 20px; min-height: 0;
  display: grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-sm); background: none;
  color: var(--ws-muted); cursor: pointer;
  opacity: 0; transition: opacity .12s ease, background var(--ws-dur-fast) ease;
}
.perm-row:hover .perm-revoke, .perm-revoke:focus-visible { opacity: 1; }
.perm-revoke:hover { background: var(--ws-surface-150); color: var(--ws-error); }
</style>
