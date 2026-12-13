<!--
  PermissionsPanel — per-project external directory grants and shell command
  approval policy. Used inside SettingsDialog (embedded) or standalone.
-->
<script setup>
import { ref, onMounted, computed, watch } from 'vue';
import { api, ApiUnauthorized, chooseProjectFolder } from '../utils/api.js';
import { getShellApprovalMode, setShellApprovalMode } from '../utils/desktopApi.js';
import WsPanel from '../panels/WsPanel.vue';
import { WsIcon, WsButton } from '../ui/index.js';
import { useToast } from '../ui/toast.js';
import { useChatStore } from '../stores/chat.js';
import { prettyPath } from '../utils/paths.js';

const props = defineProps({
  embedded: { type: Boolean, default: false },
});
const open = defineModel('open', { type: Boolean, default: true });

const toast = useToast();
const chat = useChatStore();

const projectId = computed(() => chat.activeProject?.id || '');
const projectName = computed(() => chat.activeProject?.name || '');
const grants = ref([]);
const shellApprovals = ref([]);
const shellMode = ref('auto');
const busy = ref(false);
const loading = ref(false);
const error = ref('');

async function load() {
  if (!projectId.value) {
    grants.value = [];
    shellApprovals.value = [];
    shellMode.value = 'auto';
    error.value = '';
    return;
  }
  loading.value = true;
  error.value = '';
  try {
    const [dirs, shells, mode] = await Promise.all([
      api('/api/permissions/external-directories'),
      api('/api/permissions/shell-approvals').catch(() => []),
      getShellApprovalMode(projectId.value).catch(() => 'auto'),
    ]);
    grants.value = Array.isArray(dirs) ? dirs : [];
    shellApprovals.value = Array.isArray(shells) ? shells : [];
    shellMode.value = mode === 'ask' ? 'ask' : 'auto';
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      error.value = e?.message || 'Could not load permissions.';
    }
  } finally {
    loading.value = false;
  }
}

async function addGrant(access = 'read') {
  if (busy.value || !projectId.value) return;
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
      summary: 'Folder access granted',
      detail: saved.access === 'write'
        ? `${prettyPath(saved.directory || dir, chat.homeDir)} is now readable and writable.`
        : `${prettyPath(saved.directory || dir, chat.homeDir)} is now read-only.`,
      life: 4000,
    });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({
        severity: 'error',
        summary: 'Could not allow folder',
        detail: e?.message || 'Please try again.',
        life: 5000,
      });
    }
  } finally {
    busy.value = false;
  }
}

async function setShellMode(mode) {
  if (mode === shellMode.value || !projectId.value || busy.value) return;
  const previous = shellMode.value;
  shellMode.value = mode;
  try {
    await setShellApprovalMode(projectId.value, mode);
    toast.add({
      severity: 'success',
      summary: mode === 'auto' ? 'Shell commands run automatically' : 'Shell commands ask first',
      detail: mode === 'auto'
        ? `No approval prompts in ${projectName.value || 'this project'}.`
        : `You will confirm each shell command in ${projectName.value || 'this project'}.`,
      life: 4000,
    });
  } catch (e) {
    shellMode.value = previous;
    toast.add({
      severity: 'error',
      summary: 'Could not update shell policy',
      detail: e?.message || 'Try again.',
      life: 5000,
    });
  }
}

async function revokeShell(pattern) {
  if (busy.value) return;
  busy.value = true;
  try {
    await api(`/api/permissions/shell-approvals/${encodeURIComponent(pattern)}`, { method: 'DELETE' });
    await load();
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({
        severity: 'error',
        summary: 'Could not revoke command',
        detail: e?.message || 'Please try again.',
        life: 5000,
      });
    }
  } finally {
    busy.value = false;
  }
}

async function setGrantAccess(grant, access) {
  if (busy.value || grant.access === access) return;
  busy.value = true;
  try {
    await api(`/api/permissions/external-directories/${encodeURIComponent(grant.path)}`, {
      method: 'PATCH',
      body: { access },
    });
    await load();
    toast.add({
      severity: 'success',
      summary: access === 'write' ? 'Access set to read & write' : 'Access set to read-only',
      detail: prettyPath(grant.path, chat.homeDir),
      life: 4000,
    });
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({
        severity: 'error',
        summary: 'Could not change access',
        detail: e?.message || 'Try again.',
        life: 5000,
      });
    }
  } finally {
    busy.value = false;
  }
}

async function revoke(dir) {
  if (busy.value) return;
  busy.value = true;
  try {
    await api(`/api/permissions/external-directories/${encodeURIComponent(dir)}`, { method: 'DELETE' });
    await load();
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      toast.add({
        severity: 'error',
        summary: 'Could not revoke folder',
        detail: e?.message || 'Please try again.',
        life: 5000,
      });
    }
  } finally {
    busy.value = false;
  }
}

watch(projectId, load);
onMounted(load);
</script>

<template>
  <component :is="props.embedded ? 'div' : WsPanel"
             v-bind="props.embedded
               ? { class: 'perm-root perm-root--embedded' }
               : { open, 'onUpdate:open': (v) => { open = v; }, panelId: 'permissions', title: 'Permissions', count: grants.length ? String(grants.length) : '', busy: loading, error, noSearch: true, tabLabel: 'Permissions panel', onRetry: load }">
    <!-- No active project state -->
    <div v-if="!projectId" class="perm-card perm-card--muted">
      <p class="perm-note">
        Open a project folder first to manage its external folder grants and shell command approvals.
      </p>
    </div>

    <template v-else>
      <!-- Inline error banner when embedded in Settings -->
      <div v-if="props.embedded && error" class="perm-error" role="alert">
        <span>{{ error }}</span>
        <WsButton variant="secondary" size="sm" @click="load">Retry</WsButton>
      </div>

      <!-- Active project badge -->
      <div class="perm-project-bar">
        <WsIcon name="folder" :size="13" class="perm-ico" />
        <span class="perm-project-name">{{ projectName || 'Active project' }}</span>
        <span class="perm-project-sub">Project scope</span>
      </div>

      <!-- External folder grants -->
      <section class="perm-group">
        <div class="perm-group-head">
          <div class="perm-label">External folders</div>
          <div class="perm-actions">
            <WsButton variant="secondary" size="sm" :disabled="busy || loading" @click="addGrant('read')">
              Add read-only
            </WsButton>
            <WsButton variant="ghost" size="sm" :disabled="busy || loading" @click="addGrant('write')">
              Add read &amp; write
            </WsButton>
          </div>
        </div>

        <ul v-if="grants.length" class="perm-list">
          <li v-for="grant in grants" :key="grant.path" class="perm-row">
            <WsIcon :name="grant.access === 'write' ? 'pen-to-square' : 'folder-open'" :size="14" class="perm-ico" />
            <span class="perm-path" :title="prettyPath(grant.path, chat.homeDir)">
              {{ prettyPath(grant.path, chat.homeDir) }}
            </span>
            <button type="button" class="perm-level" :class="{ 'is-write': grant.access === 'write' }"
                    :disabled="busy"
                    :title="grant.access === 'write' ? 'Click to switch to read-only' : 'Click to allow writing'"
                    @click="setGrantAccess(grant, grant.access === 'write' ? 'read' : 'write')">
              {{ grant.access === 'write' ? 'Read & write' : 'Read-only' }}
            </button>
            <button type="button" class="perm-revoke"
                    :aria-label="'Revoke access to ' + prettyPath(grant.path, chat.homeDir)"
                    title="Revoke access" :disabled="busy" @click="revoke(grant.path)">
              <WsIcon name="times" :size="12" />
            </button>
          </li>
        </ul>

        <div v-else class="perm-empty-card">
          <WsIcon name="lock" :size="13" class="perm-ico" />
          <span>No external folders allowed.</span>
        </div>
      </section>

      <!-- Shell command approval policy -->
      <section class="perm-group">
        <div class="perm-label">Shell commands</div>
        <div class="perm-mode-grid" role="radiogroup" aria-label="Shell command approval">
          <button type="button" role="radio" :aria-checked="shellMode === 'auto'"
                  class="perm-mode-card" :class="{ active: shellMode === 'auto' }"
                  :disabled="busy || loading" @click="setShellMode('auto')">
            <span class="perm-mode-title">Run automatically</span>
            <span class="perm-mode-desc">No confirmation prompts</span>
          </button>
          <button type="button" role="radio" :aria-checked="shellMode === 'ask'"
                  class="perm-mode-card" :class="{ active: shellMode === 'ask' }"
                  :disabled="busy || loading" @click="setShellMode('ask')">
            <span class="perm-mode-title">Ask first</span>
            <span class="perm-mode-desc">Confirm before running</span>
          </button>
        </div>
      </section>

      <!-- Saved shell command prefixes -->
      <section v-if="shellApprovals.length" class="perm-group">
        <div class="perm-label">Always-allowed commands</div>
        <ul class="perm-list">
          <li v-for="pattern in shellApprovals" :key="pattern" class="perm-row">
            <WsIcon name="code" :size="13" class="perm-ico" />
            <span class="perm-path">{{ pattern }}</span>
            <button type="button" class="perm-revoke" :aria-label="'Revoke ' + pattern"
                    title="Revoke" :disabled="busy" @click="revokeShell(pattern)">
              <WsIcon name="times" :size="12" />
            </button>
          </li>
        </ul>
      </section>
    </template>
  </component>
</template>

<style scoped>
.perm-root { display: flex; flex-direction: column; gap: 18px; padding: 12px 14px; }
.perm-root--embedded { padding: 0; }

.perm-error {
  display: flex; align-items: center; justify-content: space-between; gap: 10px;
  padding: 9px 12px; border-radius: var(--ws-radius-md);
  background: color-mix(in srgb, var(--ws-error) 10%, transparent);
  color: var(--ws-error); font-size: var(--ws-fs-12);
}

.perm-project-bar {
  display: flex; align-items: center; gap: 8px; flex-wrap: wrap;
  padding: 8px 11px; border-radius: var(--ws-radius-md);
  border: 1px solid var(--ws-border); background: var(--ws-surface-50);
  font-size: var(--ws-fs-12);
}
.perm-project-name { font-weight: 600; color: var(--ws-ink); }
.perm-project-sub { color: var(--ws-muted); margin-left: auto; font-size: var(--ws-fs-11); }

.perm-group { display: flex; flex-direction: column; gap: 8px; }
.perm-group-head {
  display: flex; align-items: flex-start; justify-content: space-between;
  gap: 12px; flex-wrap: wrap;
}
.perm-label {
  font-size: var(--ws-fs-11); font-weight: 600; text-transform: uppercase;
  letter-spacing: .04em; color: var(--ws-muted);
}
.perm-sub { margin: 2px 0 0; font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 1.45; }
.perm-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }

.perm-empty-card {
  display: flex; align-items: center; gap: 8px;
  padding: 10px 12px; border-radius: var(--ws-radius-md);
  border: 1px dashed var(--ws-border); background: var(--ws-surface-50);
  font-size: var(--ws-fs-12); color: var(--ws-muted);
}

.perm-list {
  list-style: none; margin: 0; padding: 0;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  overflow: hidden;
}
.perm-row {
  display: flex; align-items: center; gap: 8px;
  padding: 8px 11px;
  border-bottom: 1px solid var(--ws-border);
  font-family: var(--ws-font-mono); font-size: var(--ws-fs-12);
  color: var(--ws-ink);
}
.perm-row:last-child { border-bottom: 0; }
.perm-ico { flex: none; color: var(--ws-muted); }
.perm-path {
  flex: 1 1 auto; min-width: 96px;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}

.perm-level {
  flex: none; font-family: var(--ws-font-ui); font-size: var(--ws-fs-11);
  color: var(--ws-muted);
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-sm);
  background: var(--ws-surface); padding: 2px 8px; cursor: pointer;
  transition: color var(--ws-dur-fast) ease, border-color var(--ws-dur-fast) ease;
}
.perm-level:hover:not(:disabled) { color: var(--ws-ink); border-color: var(--ws-muted); }
.perm-level.is-write {
  color: var(--ws-primary);
  border-color: color-mix(in srgb, var(--ws-primary) 45%, transparent);
  background: var(--ws-primary-light);
}

.perm-revoke {
  flex: none; width: 22px; height: 22px;
  border: 0; border-radius: var(--ws-radius-sm);
  background: none; color: var(--ws-muted);
  display: inline-grid; place-items: center; cursor: pointer;
}
.perm-revoke:hover:not(:disabled) { color: var(--ws-error); background: var(--ws-surface-50); }
.perm-revoke:disabled, .perm-level:disabled { opacity: .45; cursor: not-allowed; }

.perm-mode-grid {
  display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 8px;
}
.perm-mode-card {
  display: flex; flex-direction: column; gap: 2px;
  padding: 10px 12px; border-radius: var(--ws-radius-md);
  border: 1px solid var(--ws-border); background: var(--ws-surface);
  text-align: left; cursor: pointer;
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.perm-mode-card:hover:not(:disabled) { background: var(--ws-surface-50); }
.perm-mode-card.active { border-color: var(--ws-primary); background: var(--ws-primary-light); }
.perm-mode-title { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); }
.perm-mode-desc { font-size: var(--ws-fs-11); color: var(--ws-muted); }

.perm-hint { margin: 0; font-size: var(--ws-fs-11); color: var(--ws-muted); line-height: 1.5; }
.perm-card--muted {
  padding: 12px; border-radius: var(--ws-radius-md);
  border: 1px solid var(--ws-border); background: var(--ws-surface-50);
}
.perm-note { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 1.5; }
</style>
