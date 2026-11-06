<!--
  WorkspaceMembersDialog — who has access to ONE workspace, and adding/removing them.

  This used to be an accordion INSIDE the Workspaces manager: a chevron per row
  expanded an inline member manager with its own nested pickers, so the modal
  grew and shifted as you clicked. A dedicated dialog gives each concern its own
  surface and keeps the manager a plain list.

  Imperative API: const d = useTemplateRef('d'); d.value?.open(workspace).
-->
<script setup>
import { ref, computed } from 'vue';
import { WsDialog, WsButton, WsIcon, WsIconButton, WsMenu, WsMenuItem } from '../ui/index.js';
import { api as apiFetch, friendlyError } from '../utils/api.js';
import { useToast } from 'primevue/usetoast';

const toast = useToast();

const visible = ref(false);
const workspace = ref(null);

const members = ref([]);                    // [{ subjectType, subjectId, name }]
const membersLoading = ref(false);
const memberBusy = ref('');

const candidates = ref({ members: [], teams: [] });
const candidatesLoading = ref(false);
const sharePick = ref('');

// Display label for the merged people+teams picker.
const sharePickLabel = computed(() => {
  if (!sharePick.value) return 'Add people or teams…';
  const [type, ...rest] = sharePick.value.split(':');
  const id = rest.join(':');
  const src = type === 'user' ? candidates.value.members : candidates.value.teams;
  return src.find(x => String(x.id) === id)?.name || 'Add people or teams…';
});

// Candidates already in the workspace are filtered out, so the picker never
// offers a duplicate add.
const availablePeople = computed(() =>
  candidates.value.members.filter(x => !members.value.some(m => m.subjectType === 'user' && m.subjectId === x.id)));
const availableTeams = computed(() =>
  candidates.value.teams.filter(x => !members.value.some(m => m.subjectType === 'team' && m.subjectId === x.id)));
const everybodyAdded = computed(() => !availablePeople.value.length && !availableTeams.value.length);

async function loadMembers(w) {
  membersLoading.value = true;
  try {
    members.value = await apiFetch(`/api/workspaces/${w.id}/members`) || [];
  } catch (e) {
    toast.add({ severity: 'error', summary: 'Could not load members', detail: friendlyError(e, 'Please contact your administrator.'), life: 4000 });
  } finally { membersLoading.value = false; }
}

async function loadCandidates(w) {
  candidatesLoading.value = true;
  candidates.value = { members: [], teams: [] };
  sharePick.value = '';
  try {
    candidates.value = await apiFetch(`/api/workspaces/${w.id}/candidates`) || { members: [], teams: [] };
  } catch {
    // Silent: a failed directory read just leaves empty lists, which the UI
    // already renders as a disabled picker.
  } finally { candidatesLoading.value = false; }
}

async function addMemberCandidate(w, subjectType, subjectId) {
  if (!subjectId || memberBusy.value) return;
  memberBusy.value = subjectId;
  try {
    await apiFetch(`/api/workspaces/${w.id}/members`, {
      method: 'POST',
      // No role: workspace access is binary (in or out).
      body: { subjectType, subjectId },
    });
    sharePick.value = '';
    await loadMembers(w);
    toast.add({ severity: 'success', summary: subjectType === 'team' ? 'Team added' : 'Member added', detail: 'They now have access to this workspace', life: 4000 });
  } catch (e) {
    toast.add({ severity: 'error', summary: 'Add failed', detail: friendlyError(e, 'Could not add — please try again.'), life: 4000 });
  } finally { memberBusy.value = ''; }
}

function addSharePick(w) {
  if (!sharePick.value) return;
  const sep = sharePick.value.indexOf(':');
  addMemberCandidate(w, sharePick.value.slice(0, sep), sharePick.value.slice(sep + 1));
}

async function removeMember(w, m) {
  if (memberBusy.value) return;
  memberBusy.value = m.subjectId;
  try {
    await apiFetch(`/api/workspaces/${w.id}/members?subjectType=${encodeURIComponent(m.subjectType)}&subjectId=${encodeURIComponent(m.subjectId)}`, { method: 'DELETE' });
    members.value = members.value.filter(x => x.subjectId !== m.subjectId);
    toast.add({ severity: 'success', summary: `${m.name} removed`, life: 4000 });
  } catch (e) {
    toast.add({ severity: 'error', summary: 'Remove failed', detail: friendlyError(e, 'Could not remove the member — please contact your administrator.'), life: 4000 });
  } finally { memberBusy.value = ''; }
}

function open(w) {
  workspace.value = w;
  visible.value = true;
  members.value = [];
  sharePick.value = '';
  void loadMembers(w);
  void loadCandidates(w);
}

defineExpose({ open });
</script>

<template>
  <WsDialog :open="visible" :title="`Members — ${workspace?.name || 'Workspace'}`" width="480px"
            :dismissible="!memberBusy" @close="visible = false">
    <div class="mem-col">
      <div v-if="!candidatesLoading" class="mem-add">
        <div class="mem-picker">
          <WsMenu align="left">
          <template #trigger="{ toggle, open: menuOpen }">
            <button type="button" class="mem-select" :aria-expanded="String(menuOpen)"
                    aria-haspopup="menu" aria-label="Add people or teams"
                    :disabled="!!memberBusy || candidatesLoading"
                    @keydown.enter.prevent="sharePick && addSharePick(workspace)" @click="toggle">
              <span class="mem-picker-label ws-truncate" :class="{ 'is-placeholder': !sharePick }">{{ sharePickLabel }}</span>
              <WsIcon name="chevron-down" :size="12" />
            </button>
          </template>
          <template #default="{ close }">
            <div class="mem-group ws-microlabel">People</div>
            <WsMenuItem v-for="c in availablePeople" :key="'u' + c.id"
                        @click="sharePick = `user:${c.id}`; close()">
              {{ c.name }}
            </WsMenuItem>
            <div v-if="availableTeams.length" class="mem-group ws-microlabel">Teams</div>
            <WsMenuItem v-for="t in availableTeams" :key="'t' + t.id"
                        @click="sharePick = `team:${t.id}`; close()">
              {{ t.name }}
            </WsMenuItem>
            <div v-if="everybodyAdded" class="mem-empty">Everyone is already in this workspace</div>
          </template>
        </WsMenu>
        </div>
        <WsButton variant="primary" :disabled="!sharePick || !!memberBusy || candidatesLoading"
                  @click="addSharePick(workspace)">Add</WsButton>
      </div>
      <p v-if="candidatesLoading" class="mem-hint">Loading directory…</p>

      <div v-if="membersLoading" class="mem-hint">Loading members…</div>
      <template v-else>
        <p v-if="members.length" class="ws-microlabel">People with access ({{ members.length }})</p>
        <ul v-if="members.length" class="mem-people">
          <li v-for="m in members" :key="m.subjectId" class="mem-person">
            <span class="mem-avatar">{{ (m.name || '?').charAt(0).toUpperCase() }}</span>
            <span class="mem-name ws-truncate">
              {{ m.name }}
              <span v-if="m.subjectType === 'team'" class="mem-badge">Team</span>
            </span>
            <WsIconButton icon="times" label="Remove member" small danger
                          :disabled="memberBusy === m.subjectId"
                          @click="removeMember(workspace, m)" />
          </li>
        </ul>
        <p v-if="!members.length" class="mem-hint">No one has access yet — add the first person or team above.</p>
      </template>
    </div>
  </WsDialog>
</template>

<style scoped>
.mem-col { display: flex; flex-direction: column; gap: 12px; }
/* Picker takes every pixel the Add button does not use. WsMenu renders a
   <span class="ws-menu-anchor">, so it needs display:block and an explicit
   width before flex can stretch it; the button then sizes to the remainder. */
.mem-add { display: flex; gap: 8px; align-items: center; }
/* The wrapper div is the flex item (it takes the row minus the Add button).
   WsMenu's <span class="ws-menu-anchor"> is inline by default and will not
   stretch, so force it to block+100% through the wrapper. */
.mem-picker { flex: 1 1 0%; min-width: 0; display: block; }
.mem-picker :deep(.ws-menu-anchor) { display: block; width: 100%; }
.mem-add > :last-child { flex: none; }
.mem-select {
  width: 100%; display: flex; align-items: center; justify-content: space-between; gap: 8px;
  padding: 8px 12px; font-size: var(--ws-fs-13); font-family: var(--ws-font-ui);
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink); cursor: pointer;
  transition: border-color var(--ws-dur-fast) ease;
}
.mem-select:focus { border-color: var(--ws-primary); outline: none; }
.mem-picker-label.is-placeholder { color: var(--ws-muted); }
.mem-group { padding: 6px 10px 2px; }
.mem-empty { padding: 8px 10px; font-size: var(--ws-fs-12); color: var(--ws-muted); }
.mem-hint { font-size: var(--ws-fs-12); color: var(--ws-muted); margin: 0; }
.mem-people { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; }
.mem-person { display: flex; align-items: center; gap: 10px; padding: 6px 0; }
.mem-avatar {
  width: 24px; height: 24px; border-radius: 50%; flex: none;
  display: inline-flex; align-items: center; justify-content: center;
  background: var(--ws-surface-alt, #f4f4f5); color: var(--ws-muted);
  font-size: var(--ws-fs-11); font-weight: 600;
}
.mem-name { flex: 1; min-width: 0; font-size: var(--ws-fs-13); color: var(--ws-ink); display: inline-flex; align-items: center; gap: 6px; }
.mem-badge {
  font-size: var(--ws-fs-10); padding: 1px 5px; border-radius: 4px;
  background: var(--ws-surface-alt, #f4f4f5); color: var(--ws-muted);
}
</style>
