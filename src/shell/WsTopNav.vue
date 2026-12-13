<!--
  WsTopNav — the stage header (replaces ChatHeader.vue).

  Reference anatomy: h48, px20, hairline bottom. Left: burger (≤900px) +
  project·topic breadcrumb (project muted · topic ink 500, 13px). Right:
  agent picker (muted, hover wash, angle-down) + workspace pill (22px
  primary circle initial + name) opening the profile menu — workspace
  switcher rows first (check + Private badge), New workspace, Manage
  workspaces, org row (multi-org only), identity footer, Log out (red).

  Ported verbatim from ChatHeader.vue with two fixed bugs: wsSaving resets
  after a successful RENAME (the old code only reset on error paths), and
  the dead ApiUnauthorized guards in the dialog error slots are gone (an
  unauthorized response navigates to login before any error slot renders).

  Store-bound leaf: reads the chat + session stores. Dock summoners go
  through the shell (openDock); "Manage agents" still dispatches the
  aj:open-agents-panel window event (the page owns that listener).
-->
<script setup>
import { ref, computed, watch, useId } from 'vue';
import { invoke } from '@tauri-apps/api/core';
import { useToast } from '../ui/toast.js';
import { useChatStore } from '../stores/chat.js';
import { useSessionStore } from '../stores/session.js';
import { api as apiFetch } from '../utils/api.js';
import { WsMenu, WsMenuItem, WsMenuDivider, WsDialog, WsInput, WsButton, WsIcon } from '../ui/index.js';
import WorkspaceMembersDialog from '../components/WorkspaceMembersDialog.vue';
import { useShell } from './useShell.js';
import { PANELS as PANEL_ITEMS } from './registry.js';

const chat = useChatStore();
const session = useSessionStore();
const toast = useToast();
const shell = useShell();

const agentBtnId = useId();
const profileBtnId = useId();
const orgBtnId = useId();
const panelsBtnId = useId();

// ── Breadcrumb ──
const projectName = computed(() => chat.activeProject?.name || 'My workspace');

// ── Agent picker ──
const agentLabel = computed(() => {
  if (!chat.activeAgent) return 'Select agent';
  const a = chat.agents.find(x => x.key === chat.activeAgent);
  return a ? (a.name || a.key) : 'Select agent';
});
// The store blocks switchAgent mid-run anyway — the trigger just reflects it.
const agentMenuItems = computed(() => {
  const rows = chat.agents.map((a) => ({
    key: a.key, label: a.name || a.key, agent: a,
    selected: chat.activeAgent === a.key,
  }));
  if (!rows.length) rows.push({ key: '__none__', label: 'No agents defined yet', disabled: true });
  return rows;
});
// "Manage agents" opens the right-rail Agents panel through the SAME window
// event the header always used — the page listens and opens the dock.
function manageAgents() { window.dispatchEvent(new CustomEvent('aj:open-agents-panel')); }

// ── Mobile panels menu (≤900px: the rail is hidden, destinations move here)
// The registry carries metadata only — panel components stay lazy.
const panelItems = PANEL_ITEMS;
function openPanel(name) { shell.openDock(name); }

// ── Profile menu: the workspace pill opens the account menu ──
// The avatar = the WORKSPACE identity (Slack model): the tile shows the
// workspace initial and the menu carries the switcher — user identity is the
// menu's footer block, not the avatar.
const currentWorkspace = computed(() =>
  session.workspaces.find(w => w.id === session.currentWorkspaceId)
  || session.workspaces.find(w => w.isDefault)
  || session.workspaces[0] || null);
const workspaceInitial = computed(() => ((currentWorkspace.value?.name || 'W')).charAt(0).toUpperCase());
const workspaceName = computed(() => currentWorkspace.value?.name || 'Workspace');
const profileOpen = ref(false);
// Identity footer: NAME on top, EMAIL beneath. /api/me returns both —
// `userName` is the IdP display name (ClaimTypes.GivenName/Name, falling back
// to the email) and `email` is the address. Reading only userName rendered the
// display name on BOTH lines instead of name + email.
const userName = computed(() => (session.user && (session.user.userName || session.user.name || session.user.email)) || '');
const userEmail = computed(() => (session.user && session.user.email) || '');
const isCloudSignedIn = computed(() => Boolean(
  session.user?.subject
  && session.user.subject !== 'local-provider'
  && !session.user.subject.startsWith('byok:'),
));
async function openConsole() {
  const url = 'https://console.ajelix.com';
  try {
    await invoke('open_external_url', { url });
  } catch {
    window.open(url, '_blank', 'noopener');
  }
}
/** True when the second line would repeat the first — don't print it twice. */
const showEmail = computed(() => !!userEmail.value && userEmail.value !== userName.value);
function openWorkspaces() { profileOpen.value = false; manageWsOpen.value = true; }
function openNewWorkspace() {
  profileOpen.value = false;
  wsDialogMode.value = 'create'; wsDialogTarget.value = null;
  wsName.value = '';
  wsDialogOpen.value = true;
}
// Workspace switching = aj_ws cookie + full reload (session store owns it).
async function switchTo(w) {
  profileOpen.value = false;
  try { await session.switchWorkspace(w.id); }
  catch { toast.add({ severity: 'error', summary: 'Switch failed', detail: 'Could not switch workspace. Please try again.', life: 4000 }); }
}

// ── Org switcher (inside the account menu; multi-org users only) ──
// Portal-BFF parity: /api/auth/orgs + switch-org + aj_org cookie. Single-org
// users never see the section (the chrome stays invisible unless it does
// something). Load the membership list when the menu first opens (cheap,
// cached after).
const orgOpen = ref(false);
watch(orgOpen, (v) => { if (v && !session.orgsLoaded) session.loadOrgs(); });
const currentOrgName = computed(() => {
  const o = session.orgs.find(x => x.id === session.currentOrgId);
  return o?.name || '';
});
const orgMenuItems = computed(() => session.orgs
  .filter(o => o.isEnabled)
  .map(o => ({ key: o.id, label: o.name, orgId: o.id, selected: o.id === session.currentOrgId, disabled: session.switching })));
async function pickOrg(orgId) {
  orgOpen.value = false;
  try { await session.switchOrg(orgId); } // full reload on success
  catch { toast.add({ severity: 'error', summary: 'Switch failed', detail: 'Could not switch organization. Please try again.', life: 4000 }); }
}

// ── Workspace create/rename dialog (ONE form, one motion) ──
const wsDialogOpen = ref(false);
const wsDialogMode = ref('create');          // 'create' | 'rename'
const wsDialogTarget = ref(null);            // workspace being renamed
const wsDialogTitle = computed(() => wsDialogMode.value === 'create' ? 'New workspace' : 'Rename workspace');
const wsName = ref('');
const wsSaving = ref(false);
const wsError = ref('');
async function saveWorkspace() {
  if (wsSaving.value) return;
  const name = wsName.value.trim();
  if (!name) return;
  wsSaving.value = true;
  wsError.value = '';
  try {
    if (wsDialogMode.value === 'create') {
      // No `isPrivate`: every workspace is owned by whoever creates it, and
      // sharing is a separate act (invite people after). The flag only ever
      // existed to choose between "mine" and "the org's".
      const w = await apiFetch('/api/workspaces', { method: 'POST', body: { name } });
      // Optimistic: append to the local list (no reload to render it).
      session.workspaces = [...session.workspaces, { id: w.id || w.Id, name: w.name || name, isPrivate: false, isDefault: false, myAction: 'manage' }];
      // Optimistic switch: cookie + reload boots into the new workspace.
      try { await session.switchWorkspace(w.id || w.Id); }
      catch {
        toast.add({ severity: 'warn', summary: 'Workspace created', detail: 'Switching failed — pick it from the list above.', life: 5000 });
        wsDialogOpen.value = false;
        wsName.value = '';
      }
    } else {
      await apiFetch(`/api/workspaces/${wsDialogTarget.value.id}`, { method: 'PUT', body: { name } });
      // Optimistic rename: mutate the row in place — zero flicker.
      session.workspaces = session.workspaces.map(w => w.id === wsDialogTarget.value.id ? { ...w, name } : w);
      wsDialogOpen.value = false;
      wsName.value = '';
    }
  } catch (e) {
    // (No ApiUnauthorized special case: an unauthorized response navigates
    // to login before this error slot could ever render — the old check
    // was dead weight.)
    wsError.value = e?.message || (wsDialogMode.value === 'create'
      ? 'Could not create the workspace. Please try again.'
      : 'Could not rename the workspace. Please try again.');
  } finally {
    // FIX over the old file: the rename success path never reset wsSaving —
    // the dialog closed but the button stayed dead for the NEXT open.
    wsSaving.value = false;
  }
}

// ── Manager dialog: explicit entry, settings-table grammar — per-row
//    rename/delete/switch + members expansion ──
const manageWsOpen = ref(false);
// Per-row manage gated on myAction — a viewer sees nothing; self-created
// (Manage) sees both.
const canManageRow = (w) => w.myAction === 'manage' || w.myAction === 'edit';
const wsDeleteTarget = ref(null);
const wsDeleting = ref(false);
async function confirmDeleteWorkspace() {
  if (!wsDeleteTarget.value || wsDeleting.value) return;
  wsDeleting.value = true;
  try {
    await apiFetch(`/api/workspaces/${wsDeleteTarget.value.id}`, { method: 'DELETE' });
    session.workspaces = session.workspaces.filter(w => w.id !== wsDeleteTarget.value.id);
    wsDeleteTarget.value = null;
  } catch (e) {
    wsError.value = e?.message || 'Could not delete the workspace. Please try again.';
  } finally { wsDeleting.value = false; }
}

// ── Workspace members ──
// Lives in WorkspaceMembersDialog.vue. This used to be an accordion inside the
// manager (a chevron per row expanded an inline member manager with nested
// pickers), which made the modal grow and shift. It is now its own dialog.
const membersDialog = ref(null);
function openMembers(w) { membersDialog.value?.open(w); }
</script>


<template>
  <header class="ws-topnav">
    <!-- burger: ≤900px only — the sidebar becomes a drawer -->
    <button v-if="shell.isMobile.value" type="button" class="tn-burger ws-press"
            aria-label="Open chats" title="Open chats"
            @click="shell.sidebarOpen.value = true">
      <WsIcon name="bars" :size="20" />
    </button>

    <!-- Reopen affordance: shown only while the sidebar is collapsed
         (the old app's mini-logo slot). PanelLeft-style icon per the mockup's
         quiet icon language; native title tooltip. -->
    <button v-if="!shell.isMobile.value && !shell.sidebarOpen.value" type="button"
            class="tn-sb-open ws-press" aria-label="Open sidebar"
            title="Open sidebar (Ctrl+B)" @click="shell.sidebarOpen.value = true">
      <WsIcon name="sidebar" :size="14" />
    </button>
    <div class="tn-crumbs">
      <!-- desktop: two-row breadcrumb + agent picker -->
      <template v-if="!shell.isMobile.value">
        <div class="tn-crumbs-row">
          <span class="tn-crumb-proj ws-truncate">{{ projectName }}</span>
          <span class="tn-crumb-dot" aria-hidden="true">·</span>
          <span class="tn-crumb-topic ws-truncate">{{ chat.activeTopic }}</span>
        </div>
        <WsMenu align="left">
          <template #trigger="{ toggle: tgl, open: mo }">
            <button type="button" class="tn-agent" :id="agentBtnId" aria-label="Select agent"
                    :aria-expanded="mo" :disabled="chat.isStreaming || undefined"
                    :title="chat.isStreaming ? 'Agent is working — switching is blocked mid-run' : null"
                    @click="tgl">
              <span class="tn-agent-label ws-truncate">{{ agentLabel }}</span>
              <WsIcon name="chevron-down" :size="12" />
            </button>
          </template>
          <template #default="{ close }">
            <WsMenuItem v-for="a in agentMenuItems" :key="a.key" :disabled="a.disabled"
                        @click="!a.disabled && (chat.switchAgent(a.agent), close())">
              <template #icon><WsIcon v-if="a.selected" name="check" :size="12" class="tn-check" /><span v-else class="tn-check-spacer" /></template>
              {{ a.label }}
            </WsMenuItem>
            <WsMenuDivider />
            <WsMenuItem icon="cog" @click="close(); manageAgents()">Manage agents</WsMenuItem>
          </template>
        </WsMenu>
      </template>
      <!-- mobile: topic only; switching lives in the panels menu -->
      <span v-else class="tn-topic-mobile ws-truncate">{{ chat.activeTopic }}</span>
    </div>

    <div class="tn-right">
      <!-- panels menu (≤900px): the rail's destinations open docks directly -->
      <WsMenu v-if="shell.isMobile.value" align="right">
        <template #trigger="{ toggle: tgl, open: mo }">
          <button type="button" class="tn-panels" :id="panelsBtnId" aria-label="Panels"
                  :aria-expanded="mo" @click="tgl">
            <WsIcon name="columns-2" :size="14" />
          </button>
        </template>
        <template #default="{ close }">
          <WsMenuItem v-for="p in panelItems" :key="p.name" :icon="p.icon"
                      @click="close(); openPanel(p.name)">{{ p.label }}</WsMenuItem>
        </template>
      </WsMenu>

      <!-- The workspace pill IS the identity (Slack model): 22px primary
           circle initial + name; the menu carries user identity + switchers -->
      <WsMenu v-model:open="profileOpen" align="right">
        <template #trigger="{ toggle: tgl, open: mo }">
          <button type="button" class="tn-pill" :id="profileBtnId"
                  :aria-label="'Workspace menu — ' + workspaceName"
                  :aria-expanded="mo" @click="tgl">
            <span class="tn-pill-avatar">{{ workspaceInitial }}</span>
            <span v-if="!shell.isMobile.value" class="tn-pill-name ws-truncate">{{ workspaceName }}</span>
            <WsIcon v-if="!shell.isMobile.value" name="chevron-down" :size="12" class="tn-pill-chev" />
          </button>
        </template>
        <template #default="{ close: cMenu }">
          <!-- THE SWITCHER IS THE MENU (Slack anatomy): workspace rows first,
               current on top with the check. No identity header. -->
          <button v-for="w in session.workspaces" :key="w.id" type="button"
                  class="tn-ws-row" :class="{ 'is-current': w.id === session.currentWorkspaceId }"
                  :aria-pressed="w.id === session.currentWorkspaceId"
                  @click="switchTo(w)">
            <span class="tn-ws-tile">{{ (w.name || 'W').charAt(0).toUpperCase() }}</span>
            <span class="tn-ws-name ws-truncate">{{ w.name || 'Workspace' }}</span>
            <WsIcon v-if="w.id === session.currentWorkspaceId" name="check" :size="12" class="tn-check" />
          </button>
          <button v-if="session.canCreateWorkspace" type="button" class="tn-ws-row tn-ws-row--quiet"
                  @click="cMenu(); openNewWorkspace()">
            <span class="tn-ws-tile tn-ws-tile--dashed"><WsIcon name="plus" :size="12" /></span>
            <span class="tn-ws-name">New workspace</span>
          </button>
          <!-- Management is an EXPLICIT, discoverable act: one entry point. -->
          <button v-if="session.workspaces.some(canManageRow)" type="button" class="tn-ws-row tn-ws-row--quiet"
                  @click="cMenu(); openWorkspaces()">
            <span class="tn-ws-tile tn-ws-tile--muted"><WsIcon name="sliders-h" :size="14" /></span>
            <span class="tn-ws-name">Manage workspaces</span>
          </button>
          <!-- Multi-org users only: the org is a rare, settings-class act. -->
          <button v-if="session.orgs.length > 1" type="button" :id="orgBtnId"
                  class="tn-ws-row tn-ws-row--quiet tn-ws-row--spread"
                  aria-haspopup="menu" aria-label="Switch organization"
                  @click="orgOpen = !orgOpen">
            <span class="tn-ws-name ws-truncate">{{ currentOrgName || 'Organization' }}</span>
            <WsIcon name="chevron-down" :size="12" class="tn-pill-chev" />
          </button>
          <!-- nested org submenu: rendered inside the same menu card -->
          <div v-if="orgOpen && session.orgs.length > 1" class="tn-org-list">
            <button v-for="o in orgMenuItems" :key="o.key" type="button"
                    class="tn-ws-row tn-org-row" :disabled="o.disabled || undefined"
                    @click="pickOrg(o.orgId)">
              <span class="tn-check-spacer"></span>
              <span class="tn-ws-name ws-truncate">{{ o.label }}</span>
              <WsIcon v-if="o.selected" name="check" :size="12" class="tn-check" />
            </button>
          </div>
          <!-- Identity as a quiet footer row — not the menu's headline. -->
          <div class="tn-identity">
            <p class="tn-id-name ws-truncate">{{ userName }}</p>
            <p v-if="showEmail" class="tn-id-mail ws-truncate">{{ userEmail }}</p>
          </div>
          <WsMenuDivider />
          <WsMenuItem icon="sliders-h" @click="cMenu(); shell.openSettings('general')">Settings</WsMenuItem>
          <WsMenuItem v-if="isCloudSignedIn" icon="external-link" @click="cMenu(); openConsole()">Account &amp; billing</WsMenuItem>
          <!-- shell is a plain object holding refs: nested members do NOT
               auto-unwrap in templates — read .value explicitly (the missing
               .value made this item permanently 'Dark mode' and the click a
               no-op while dark). -->
          <WsMenuItem :icon="shell.resolvedTheme.value === 'dark' ? 'sun' : 'moon'"
                      @click="shell.setTheme(shell.resolvedTheme.value === 'dark' ? 'light' : 'dark'); cMenu()">
            {{ shell.resolvedTheme.value === 'dark' ? 'Light mode' : 'Dark mode' }}
          </WsMenuItem>
          <WsMenuItem icon="sign-out" class="tn-logout" @click="cMenu(); session.logout()">Sign out</WsMenuItem>
        </template>
      </WsMenu>
    </div>
  </header>

  <!-- Unified workspace dialog: create (Private/Team cards) + rename (name
       only). ONE form, ONE motion — the same surface learns both jobs. -->
  <WsDialog :open="wsDialogOpen" :title="wsDialogTitle" width="384px"
            :dismissible="!wsSaving" @close="wsDialogOpen = false; wsError = ''">
    <div class="dlg-field">
      <label class="ws-microlabel" for="ws-name">Name</label>
      <WsInput id="ws-name" v-model="wsName" placeholder="e.g. Marketing" aria-label="Workspace name"
               @keydown.enter="saveWorkspace" />
    </div>
    <p v-if="wsError" class="dlg-error">{{ wsError }}</p>
    <template #footer>
      <WsButton variant="ghost" size="lg" @click="wsDialogOpen = false">Cancel</WsButton>
      <WsButton variant="primary" size="lg" :disabled="!wsName.trim() || wsSaving" @click="saveWorkspace">
        {{ wsSaving ? 'Saving…' : (wsDialogMode === 'create' ? 'Create workspace' : 'Rename') }}
      </WsButton>
    </template>
  </WsDialog>

  <!-- MANAGER: explicit entry, standard settings grammar — every action
       visible, per-row rename/delete/switch + members management. -->
  <WsDialog :open="manageWsOpen" title="Workspaces" width="520px"
            :dismissible="!wsDeleting" @close="manageWsOpen = false; wsError = ''">
    <template #header-actions>
      <WsButton v-if="session.canCreateWorkspace" variant="primary" size="sm"
                @click="wsDialogMode = 'create'; wsDialogTarget = null; wsName = ''; wsDialogOpen = true">
        <WsIcon name="plus" :size="14" />
        New workspace
      </WsButton>
    </template>
    <div class="mgr-list">
      <div v-for="w in session.workspaces" :key="w.id" class="mgr-row"
           :class="{ 'is-current': w.id === session.currentWorkspaceId }">
        <div class="mgr-row-main">
          <span class="mgr-tile">{{ (w.name || 'W').charAt(0).toUpperCase() }}</span>
          <span class="mgr-name-line">
            <span class="mgr-name ws-truncate">{{ w.name || 'Workspace' }}</span>
            <span v-if="w.id === session.currentWorkspaceId" class="mgr-badge mgr-badge--current">Current</span>
          </span>
          <!-- ONE primary action (Switch) + ONE kebab for everything else.
               Four buttons per row read as a pile of functions; the rest of the
               app puts secondary row actions in a single menu (same pattern as
               the file panel). -->
          <WsButton v-if="w.id !== session.currentWorkspaceId"
                    variant="secondary" size="sm" @click="session.switchWorkspace(w.id)">Switch</WsButton>
          <WsMenu v-if="canManageRow(w)" align="right">
            <template #trigger="{ toggle, open: menuOpen }">
              <button type="button" class="row-kebab" title="Workspace options"
                      :aria-expanded="String(menuOpen)" aria-haspopup="menu"
                      aria-label="Workspace options" @click.stop="toggle">
                <svg viewBox="0 0 24 24" width="14" height="14" fill="currentColor"><circle cx="12" cy="5" r="1.6"/><circle cx="12" cy="12" r="1.6"/><circle cx="12" cy="19" r="1.6"/></svg>
              </button>
            </template>
            <WsMenuItem @click="wsDialogMode = 'rename'; wsDialogTarget = w; wsName = w.name; wsDialogOpen = true">
              Rename workspace
            </WsMenuItem>
            <WsMenuItem v-if="!w.isDefault" @click="wsDeleteTarget = w">Delete workspace</WsMenuItem>
          </WsMenu>
        </div>
      </div>
      <p v-if="wsError" class="dlg-error mgr-error">{{ wsError }}</p>
    </div>
  </WsDialog>

  <!-- Delete confirmation -->
  <WsDialog :open="!!wsDeleteTarget" title="Delete workspace?" width="384px"
            :dismissible="!wsDeleting" @close="wsDeleteTarget = null">
    <p class="dlg-copy">“{{ wsDeleteTarget?.name }}” will be removed. Projects and members inside are not deleted.</p>
    <p v-if="wsError" class="dlg-error">{{ wsError }}</p>
    <template #footer>
      <WsButton variant="ghost" size="lg" @click="wsDeleteTarget = null">Cancel</WsButton>
      <WsButton variant="danger" size="lg" :disabled="wsDeleting" @click="confirmDeleteWorkspace">
        {{ wsDeleting ? 'Deleting…' : 'Delete workspace' }}
      </WsButton>
    </template>
  </WsDialog>

  <WorkspaceMembersDialog ref="membersDialog" />
</template>

<style scoped>
/* Same kebab affordance as the file panel: a quiet 24px button that only tints
   on hover, so the row's text stays primary. */
.row-kebab {
  flex: none; width: 24px; height: 24px; display: grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-sm); background: none;
  color: var(--ws-muted); cursor: pointer;
}
.row-kebab:hover { background: var(--ws-surface-alt, #f4f4f5); color: var(--ws-ink); }

.ws-topnav {
  height: var(--ws-topnav-h); flex: none;
  padding: 0 20px 0 12px;
  border-bottom: 1px solid var(--ws-border);
  background: var(--ws-surface);
  display: flex; align-items: center; gap: 8px;
  position: relative; z-index: var(--ws-z-topnav);
  min-width: 0;
}
.tn-burger {
  flex: none; width: 36px; height: 36px;
  display: grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-md);
  background: none; color: var(--ws-muted); cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.tn-burger:hover { background: var(--ws-surface-50); color: var(--ws-ink); }

.tn-sb-open {
  flex: none; width: 28px; height: 28px; margin-right: 8px;
  display: grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-md); background: none;
  color: var(--ws-muted); cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.tn-sb-open:hover { background: var(--ws-surface-50); color: var(--ws-ink); }

/* Two stacked rows (breadcrumb + agent picker) measure ~44px inside the 48px
   bar — only 2px of air above and below, so the block read as jammed against
   the top edge. Drop the extra row gap and tighten the picker's top margin so
   the block centres with real breathing room. */
.tn-crumbs { flex: 1; min-width: 0; display: flex; flex-direction: column; justify-content: center; align-items: flex-start; gap: 0; padding: 2px 0; }
.tn-crumbs-row { display: flex; align-items: center; gap: 6px; font-size: var(--ws-fs-13); line-height: 1.2; min-width: 0; max-width: 100%; }
.tn-crumb-proj { color: var(--ws-muted); max-width: 140px; }
.tn-crumb-dot { color: var(--ws-muted); flex: none; }
.tn-crumb-topic { color: var(--ws-ink); font-weight: 500; max-width: 240px; }
.tn-topic-mobile { font-size: var(--ws-fs-17); font-weight: 600; color: var(--ws-ink); letter-spacing: -.01em; max-width: 100%; }

/* agent picker: muted text row with angle-down; disabled while streaming */
.tn-agent {
  display: inline-flex; align-items: center; gap: 4px;
  margin-top: 0;
  padding: 2px 6px; border: 0; border-radius: var(--ws-radius-sm);
  background: none; cursor: pointer;
  color: var(--ws-muted); font-size: var(--ws-fs-12); line-height: 1.2;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
  min-width: 0; max-width: 100%;
}
.tn-agent:hover:not(:disabled) { background: var(--ws-surface-50); color: var(--ws-ink); }
.tn-agent:disabled { opacity: .5; cursor: not-allowed; }
.tn-agent-label { max-width: 220px; }
.tn-check { color: var(--ws-primary); flex-shrink: 0; }
.tn-check-spacer { display: inline-block; width: 12px; height: 12px; flex-shrink: 0; }

.tn-right { display: flex; align-items: center; gap: 8px; flex: none; }
.tn-panels {
  width: 36px; height: 36px;
  display: grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-md);
  background: none; color: var(--ws-muted); cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.tn-panels:hover { background: var(--ws-surface-50); color: var(--ws-ink); }

/* workspace pill: 22px primary circle initial + name */
.tn-pill {
  display: flex; align-items: center; gap: 6px;
  padding: 4px 8px; border: 0; border-radius: 999px;
  background: none; cursor: pointer;
  transition: background var(--ws-dur-fast) ease;
  min-width: 0;
}
.tn-pill:hover { background: var(--ws-surface-50); }
/* Workspace mark = tinted square tile (matches sb-tile--project and
   tn-ws-tile — one shape AND one treatment for one semantic object). */
.tn-pill-avatar {
  width: 22px; height: 22px; flex: none;
  border-radius: var(--ws-radius-md);
  background: color-mix(in srgb, var(--ws-primary) 12%, transparent);
  color: var(--ws-primary-hover);
  display: grid; place-items: center;
  font-size: var(--ws-fs-12); font-weight: 600;
}
.tn-pill-name { font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); max-width: 130px; }
.tn-pill-chev { color: var(--ws-muted); flex: none; }

/* profile menu custom rows (WsMenu's card hosts them) */
.tn-ws-row {
  width: 100%;
  display: flex; align-items: center; gap: 10px;
  padding: 8px 8px;
  border: 0; border-radius: var(--ws-radius-md);
  background: none; cursor: pointer;
  font-size: var(--ws-fs-13); color: var(--ws-muted); text-align: left;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.tn-ws-row:hover:not(:disabled) { background: var(--ws-surface-50); color: var(--ws-ink); }
.tn-ws-row:disabled { opacity: .5; cursor: not-allowed; }
.tn-ws-row.is-current { background: color-mix(in srgb, var(--ws-primary) 6%, transparent); color: var(--ws-ink); }
.tn-ws-row--quiet { color: var(--ws-muted); }
.tn-ws-row--spread { justify-content: space-between; }
.tn-ws-tile {
  width: 24px; height: 24px; flex: none;
  border-radius: var(--ws-radius-md);
  background: color-mix(in srgb, var(--ws-primary) 12%, transparent);
  color: var(--ws-primary-hover);
  display: grid; place-items: center;
  font-size: var(--ws-fs-12); font-weight: 600;
}
.tn-ws-tile--dashed { background: none; border: 1px dashed var(--ws-border); color: var(--ws-muted); }
.tn-ws-tile--muted { background: var(--ws-surface-100); color: var(--ws-muted); }
.tn-ws-name { flex: 1; min-width: 0; text-align: left; }
.tn-org-list { display: flex; flex-direction: column; gap: 1px; padding-left: 14px; margin: 2px 0; }
.tn-org-row { padding: 6px 8px; }
.tn-identity { margin-top: 4px; padding: 8px 8px; border-top: 1px solid var(--ws-border); }
.tn-id-name { margin: 0; font-size: var(--ws-fs-12); font-weight: 500; color: var(--ws-ink); max-width: 184px; }
.tn-id-mail { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-muted); max-width: 184px; }
.tn-logout { color: var(--ws-error); }
.tn-logout :deep(.ws-menu-item-icon) { color: var(--ws-error); }
.tn-chev { color: var(--ws-muted); flex-shrink: 0; transition: transform var(--ws-dur-base) ease; }
.tn-chev.open { transform: rotate(90deg); }

/* ── dialog body helpers ── */
.dlg-field { display: flex; flex-direction: column; gap: 6px; }
.dlg-field .ws-microlabel { color: var(--ws-muted); }
.dlg-cards { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
.dlg-card {
  display: flex; flex-direction: column; align-items: flex-start; gap: 4px;
  padding: 12px; text-align: left;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
  background: none; cursor: pointer;
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.dlg-card:hover { background: var(--ws-surface-50); }  /* wash, not a heavy border */
.dlg-card.is-picked {
  border-color: var(--ws-primary);
  background: color-mix(in srgb, var(--ws-primary) 6%, transparent);
}
.dlg-card-head { display: flex; align-items: center; gap: 6px; }
.dlg-card-ico { color: var(--ws-muted); }
.dlg-card-ico--on { color: var(--ws-primary); }
.dlg-card-title { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); }
.dlg-card-title.is-on { color: var(--ws-primary-hover); }
.dlg-card-desc { font-size: var(--ws-fs-13); color: var(--ws-muted); }
.dlg-error { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-error); }
.dlg-copy { margin: 0; font-size: var(--ws-fs-13); color: var(--ws-muted); line-height: 1.5; }

/* ── manager dialog ── */
.mgr-list { display: flex; flex-direction: column; gap: 8px; }
.mgr-row {
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.mgr-row:hover { background: var(--ws-surface-50); }  /* wash, not a heavy border */
.mgr-row.is-current {
  border-color: color-mix(in srgb, var(--ws-primary) 30%, transparent);
  background: color-mix(in srgb, var(--ws-primary) 4%, transparent);
}
.mgr-row-main { display: flex; align-items: center; gap: 10px; padding: 8px 10px; min-width: 0; }
.mgr-tile {
  width: 32px; height: 32px; flex: none;
  border-radius: var(--ws-radius-md);
  background: color-mix(in srgb, var(--ws-primary) 12%, transparent);
  color: var(--ws-primary-hover);
  display: grid; place-items: center;
  font-size: var(--ws-fs-12); font-weight: 600;
}
.mgr-name-btn { flex: 1; min-width: 0; border: 0; background: none; padding: 0; cursor: pointer; text-align: left; }
.mgr-name-line { display: flex; align-items: center; gap: 6px; min-width: 0; flex: 1; }
.mgr-name { font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); }
.mgr-badge {
  flex: none; padding: 0 6px; border-radius: 999px;
  background: var(--ws-surface-100); color: var(--ws-muted);
  font-size: var(--ws-fs-12); font-weight: 600; line-height: 16px;
}
.mgr-badge--current { background: color-mix(in srgb, var(--ws-primary) 12%, transparent); color: var(--ws-primary-hover); }
.mgr-badge--team { background: color-mix(in srgb, var(--ws-primary) 8%, transparent); color: var(--ws-primary-hover); padding: 0 4px; }
.mgr-members { padding: 10px 12px 12px; border-top: 1px solid var(--ws-border); }
.mgr-add-row { display: flex; align-items: center; gap: 6px; }
.mgr-select {
  height: 32px; padding: 0 8px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease;
}
.mgr-select:focus { border-color: var(--ws-primary); outline: none; }  /* WsInput focus convention */
.mgr-select:disabled { background: var(--ws-surface-50); color: var(--ws-muted); }
.mgr-select--wide { flex: 1; min-width: 0; }
/* WsMenu-based pickers: trigger keeps the input box grammar; the overlay
   rides the standard .ws-menu chrome (radius, shadow, wash rows). */
.mgr-select { display: flex; align-items: center; justify-content: space-between; gap: 6px; cursor: pointer; }
.mgr-select:disabled { cursor: default; }
.mgr-picker-label { flex: 1; min-width: 0; text-align: left; }
.mgr-picker-label.is-placeholder { color: var(--ws-muted); }
.mgr-picker-chev { color: var(--ws-muted); flex: none; }
.mgr-picker-group { padding: 8px 10px 2px; }
.mgr-picker-empty { padding: 8px 10px; font-size: var(--ws-fs-13); color: var(--ws-muted); }
.ws-menu .is-picked { background: var(--ws-surface-100); font-weight: 500; }
.mgr-select--role { width: 112px; flex: none; }
.mgr-sec-label { margin: 12px 0 4px; color: var(--ws-muted); }
.mgr-people { list-style: none; margin: 8px 0 0; padding: 0; display: flex; flex-direction: column; gap: 2px; }
.mgr-person {
  display: flex; align-items: center; gap: 8px;
  padding: 6px 6px; border-radius: var(--ws-radius-md);
}
.mgr-person:hover { background: var(--ws-surface-50); }
.mgr-avatar {
  width: 24px; height: 24px; flex: none;
  border-radius: 999px; background: var(--ws-surface-100);
  display: grid; place-items: center;
  font-size: var(--ws-fs-12); font-weight: 600; color: var(--ws-muted);
}
.mgr-person-name { flex: 1; min-width: 0; font-size: var(--ws-fs-13); color: var(--ws-ink); }
.mgr-hint { margin: 6px 0 0; font-size: var(--ws-fs-12); color: var(--ws-muted); }
.mgr-hint--center { text-align: center; padding: 10px 0; }
.mgr-error { padding: 0 8px; }

/* ≤640px: selects stack to one column (thumb zone) */
@media (max-width: 640px) {
  .mgr-add-row { flex-wrap: wrap; }
  .mgr-select--wide { flex: 1 1 100%; }
  .mgr-select--role { flex: 1; }
}
</style>
