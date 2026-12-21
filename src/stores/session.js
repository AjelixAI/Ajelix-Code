import { computed, ref } from 'vue';
import { defineStore } from 'pinia';
import { invoke } from '@tauri-apps/api/core';

/** Local account/session adapter. It preserves the Cloud Chat session store's
 * public shape while identity comes from the native OIDC flow and projects
 * from the local workspace registry. */
export const useSessionStore = defineStore('session', () => {
  const status = ref('loading');           // 'loading' | 'authed' | 'unauthed' | 'needs_billing' | 'error'
  const user = ref(null);
  const billing = ref(null);
  const orgs = ref([]);
  const currentOrgId = ref('');
  const orgsLoaded = ref(false);
  const switching = ref(false);
  const workspaces = ref([]);
  const currentWorkspaceId = ref('local');
  const canCreateWorkspace = ref(false);
  const switchingWs = ref(false);

  // What the owner of a single local workspace can do. Kept in one place so a
  // new admin surface does not have to guess whether the flag exists.
  const LOCAL_CAPABILITIES = {
    'connection:manage': true,   // MCP servers: add, remove
    'tool:manage': true,         // skills, playbooks: create, delete
    'agent:manage': true,        // agent definitions
  };

  function isBillingBlocked(b) {
    if (!b) return false;
    // Canonical backend truth (BillingAccessState).
    if (typeof b.canUseAi === 'boolean') return !b.canUseAi;
    if (String(b.billingMode || '').toLowerCase() === 'banktransfer') return false;
    const hasCredits = Number(b.creditBalanceUsd ?? 0) > 0;
    const st = String(b.billingStatus || '').toLowerCase();
    if (st === 'pastdue') return true;
    if (hasCredits && (st === 'pendingsetup' || st === 'canceled')) return false;
    if (b.needsSubscriptionSetup) return true;
    return st === 'canceled';
  }

  const billingStatus = computed(() => String(billing.value?.billingStatus || '').toLowerCase());
  const billingBlocked = computed(() => isBillingBlocked(billing.value));

  let lastBillingRefreshAt = 0;
  async function refreshBilling() {
    const sub = user.value?.subject || '';
    if (!sub || sub === 'local-provider' || sub.startsWith('byok:')) return;
    const now = Date.now();
    if (now - lastBillingRefreshAt < 3000) return;
    lastBillingRefreshAt = now;
    try {
      billing.value = await invoke('auth_billing_summary');
    } catch {
      // Best-effort refresh; keep last known state on transient network hiccups.
    }
  }

  async function init() {
    status.value = 'loading';
    try {
      const auth = await invoke('auth_status');
      if (auth?.signedIn) {
        // The native account carries no `capabilities` map, so every panel that
        // gated an admin action on `capabilities['x:manage']` hid that action
        // FOREVER — a skill had no Delete button, and an MCP server could not be
        // removed. There is one local workspace and this account owns it, so the
        // capabilities are granted here rather than being absent.
        user.value = auth.account || { displayName: 'Ajelix account' };
        user.value = {
          ...user.value,
          capabilities: { ...(user.value.capabilities || {}), ...LOCAL_CAPABILITIES },
        };
        currentOrgId.value = auth.account?.org || '';
        orgs.value = currentOrgId.value ? [{ id: currentOrgId.value, name: currentOrgId.value, isEnabled: true }] : [];
        // For Ajelix Cloud accounts (not local/BYOK), check whether Stripe billing
        // requires setup, reactivation, or payment update.
        billing.value = null;
        const sub = auth.account?.subject || '';
        const isCloudAccount = !!sub && sub !== 'local-provider' && !sub.startsWith('byok:');
        if (isCloudAccount) {
          try {
            billing.value = await invoke('auth_billing_summary');
          } catch {
            billing.value = null;
          }
        }
        let hasLocalProvider = false;
        if (isBillingBlocked(billing.value)) {
          try {
            const overview = await invoke('providers_list');
            hasLocalProvider = Array.isArray(overview?.providers)
              && overview.providers.some((p) => p && p.enabled !== false);
          } catch {
            hasLocalProvider = false;
          }
        }
        status.value = isBillingBlocked(billing.value) && !hasLocalProvider ? 'needs_billing' : 'authed';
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
    status, user, billing, billingStatus, billingBlocked, init, retry, refreshBilling, logout,
    orgs, currentOrgId, orgsLoaded, switching, loadOrgs, switchOrg,
    workspaces, currentWorkspaceId, activeWorkspace, canCreateWorkspace,
    loadWorkspaces,
    switchWorkspace, switchingWs,
  };
});
