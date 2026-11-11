import { computed, ref } from 'vue';
import { defineStore } from 'pinia';
import { invoke } from '@tauri-apps/api/core';

/** Local account/session adapter. It preserves the Cloud Chat session store's
 * public shape while identity comes from the native OIDC flow and projects
 * from the local workspace registry. */
export const useSessionStore = defineStore('session', () => {
  const status = ref('loading');           // 'loading' | 'authed' | 'unauthed' | 'error'
  const user = ref(null);
  const orgs = ref([]);
  const currentOrgId = ref('');
  const orgsLoaded = ref(false);
  const switching = ref(false);
  const workspaces = ref([]);
  const currentWorkspaceId = ref('local');
  const canCreateWorkspace = ref(true);
  const switchingWs = ref(false);

  async function init() {
    status.value = 'loading';
    try {
      const auth = await invoke('auth_status');
      if (auth?.signedIn) {
        user.value = auth.account || { displayName: 'Ajelix account' };
        currentOrgId.value = auth.account?.org || '';
        orgs.value = currentOrgId.value ? [{ id: currentOrgId.value, name: currentOrgId.value, isEnabled: true }] : [];
        status.value = 'authed';
      } else {
        user.value = null;
        status.value = 'unauthed';
      }
      await loadWorkspaces();
    } catch {
      status.value = 'error';
    }
  }

  async function retry() {
    await init();
    return status.value === 'authed';
  }

  async function logout() {
    await invoke('auth_sign_out');
    user.value = null;
    status.value = 'unauthed';
    window.location.reload();
  }

  async function loadOrgs() {
    orgsLoaded.value = true;
  }

  /** Workspaces are instruction scopes owned by the native host (name +
   * instructions today, with agents/skills/playbooks stored under the same
   * workspace root). The store keeps its Cloud Chat shape for consumers. */
  async function loadWorkspaces() {
    try {
      const rows = await invoke('workspace_get');
      if (rows) {
        workspaces.value = [{
          id: rows.id, name: rows.name, instructions: rows.instructions || '',
          isDefault: true, isPrivate: true, myAction: 'manage',
        }];
        currentWorkspaceId.value = rows.id;
      }
    } catch {
      // A failed read must not blank the shell; the switcher hides itself when
      // the list is empty.
    }
  }

  async function switchOrg(orgId) {
    if (!orgId || orgId === currentOrgId.value) return;
    switching.value = true;
    try {
      // A native account has one active tenant at a time. The API accepts the
      // same tenant header on the next request; reauthorization is not needed.
      currentOrgId.value = orgId;
      window.location.reload();
    } finally { switching.value = false; }
  }

  async function switchWorkspace(workspaceId) {
    if (!workspaceId || workspaceId === currentWorkspaceId.value || switchingWs.value) return;
    switchingWs.value = true;
    try {
      currentWorkspaceId.value = workspaceId;
      window.location.reload();
    } finally { switchingWs.value = false; }
  }

  const activeWorkspace = computed(() => workspaces.value.find(workspace => workspace.id === currentWorkspaceId.value) || workspaces.value[0] || null);

  return {
    status, user, init, retry, logout,
    orgs, currentOrgId, orgsLoaded, switching, loadOrgs, switchOrg,
    workspaces, currentWorkspaceId, activeWorkspace, canCreateWorkspace,
    loadWorkspaces,
    switchWorkspace, switchingWs,
  };
});
