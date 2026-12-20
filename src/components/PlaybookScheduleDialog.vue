<!--
  PlaybookScheduleDialog — focused schedule configuration modal for a Playbook.
  Uses WsDialog's pinned #footer band, shared Switch.vue toggles, ModelPickerMenu,
  and WsMenu popovers (zero raw OS <select> elements).
-->
<script setup>
import { computed, ref, watch } from 'vue';
import { invoke } from '@tauri-apps/api/core';
import { useChatStore } from '../stores/chat.js';
import { useToast } from '../ui/toast.js';
import { WsDialog, WsButton, WsIcon, WsMenu, WsMenuItem, WsMenuDivider } from '../ui/index.js';
import Switch from './Switch.vue';
import ModelPickerMenu from './ModelPickerMenu.vue';

const props = defineProps({
  playbook: { type: Object, default: null },
});
const emit = defineEmits(['close', 'saved', 'run-now', 'run-in-chat', 'open-runs']);

const chat = useChatStore();
const toast = useToast();

const PRESETS = [
  { label: 'Every 15m', cron: '*/15 * * * *' },
  { label: 'Hourly', cron: '0 * * * *' },
  { label: 'Daily 9:00', cron: '0 9 * * *' },
  { label: 'Weekdays 9:00', cron: '0 9 * * 1-5' },
  { label: 'Weekly Mon 9:00', cron: '0 9 * * 1' },
];

const NOTIFY_OPTIONS = [
  { id: 'on_significant', label: 'Significant only', desc: 'AI calls notify_user only when something matters' },
  { id: 'always', label: 'Every run', desc: 'Notify after each completed run' },
  { id: 'on_error', label: 'Errors only', desc: 'Notify only if the run fails' },
  { id: 'never', label: 'Silent', desc: 'Log only, never show a desktop notification' },
];

const isAgentic = (m) => String(m?.category || '').trim().toLowerCase() === 'agentic';

const enabled = ref(false);
const cron = ref('0 * * * *');
const mode = ref('agent'); // 'agent' | 'script'
const scriptCommand = ref('');
const escalateToAi = ref(true);
const projectId = ref('');
const agentId = ref('');
const model = ref('');
const notifyPolicy = ref('on_significant');
const runOnMissed = ref(false);

const nextRunText = ref('');
const cronError = ref('');
const saving = ref(false);

const projects = computed(() => chat.projects || []);
const customAgents = computed(() =>
  (chat.agents || []).filter((a) => {
    const k = String(a?.key || a?.id || '').toLowerCase();
    return k && k !== 'general-agent' && k !== 'general';
  }),
);
const hasUnlistedAgent = computed(() => {
  const cur = agentId.value.trim();
  if (!cur) return false;
  const low = cur.toLowerCase();
  if (low === 'general-agent' || low === 'general') return false;
  return !customAgents.value.some((a) => String(a?.key || a?.id || '').toLowerCase() === low);
});
const selectedAgentLabel = computed(() => {
  const cur = agentId.value.trim();
  if (!cur) return 'General agent (default)';
  const found = customAgents.value.find((a) => String(a?.key || a?.id || '').toLowerCase() === cur.toLowerCase());
  return found ? (found.displayName || found.name || found.key || found.id) : cur;
});

// Match AgentEditorDialog: show agentic models (plus BYOK/uncategorized custom
// models) with friendly displayName and provider grouping via ModelPickerMenu.
const modelOptions = computed(() =>
  (chat.modelCatalog || [])
    .filter((m) => isAgentic(m) || (!m.official && !m.category) || m.id === model.value)
    .map((m) => ({
      id: m.id,
      displayName: m.displayName || m.name || m.id,
      official: m.official === true,
      providerName: m.providerName || (m.official ? 'Ajelix Cloud' : ''),
    })),
);
const selectedModelLabel = computed(() => {
  const cur = model.value.trim();
  if (!cur) return 'Default model';
  const found = modelOptions.value.find((m) => m.id === cur);
  return found ? found.displayName : cur;
});

const selectedProjectLabel = computed(() => {
  const found = projects.value.find((pr) => pr.id === projectId.value);
  return found?.name || 'Select a project';
});

const isOpen = computed(() => Boolean(props.playbook));
const usesAi = computed(() => mode.value === 'agent' || escalateToAi.value);

function formatDateTime(iso) {
  if (!iso) return '';
  try {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    return d.toLocaleString(undefined, {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
    });
  } catch {
    return iso;
  }
}

let previewSeq = 0;
async function refreshCronPreview(expr) {
  const seq = ++previewSeq;
  const trimmed = String(expr || '').trim();
  if (!trimmed) {
    nextRunText.value = '';
    cronError.value = enabled.value ? 'Enter a 5-field cron expression.' : '';
    return;
  }
  try {
    const nextIso = await invoke('playbook_cron_preview', { cron: trimmed });
    if (seq !== previewSeq) return;
    cronError.value = '';
    nextRunText.value = formatDateTime(nextIso);
  } catch (e) {
    if (seq !== previewSeq) return;
    nextRunText.value = '';
    cronError.value = typeof e === 'string' ? e : (e?.message || 'Invalid cron expression');
  }
}

watch(() => props.playbook, (pb) => {
  if (!pb) return;
  if (!chat.modelCatalog?.length) chat.loadModelCatalog?.();
  const s = pb.schedule || null;
  enabled.value = Boolean(s?.enabled);
  cron.value = s?.cron || '0 * * * *';
  mode.value = s?.mode === 'script' ? 'script' : 'agent';
  scriptCommand.value = s?.scriptCommand || '';
  escalateToAi.value = s?.escalateToAi ?? true;
  projectId.value = s?.projectId || chat.activeProject?.id || projects.value[0]?.id || '';
  const rawAgent = String(s?.agentId || '').trim();
  agentId.value = (rawAgent.toLowerCase() === 'general-agent' || rawAgent.toLowerCase() === 'general') ? '' : rawAgent;
  model.value = s?.model || '';
  notifyPolicy.value = s?.notifyPolicy || 'on_significant';
  runOnMissed.value = Boolean(s?.runOnMissed);
  void refreshCronPreview(cron.value);
}, { immediate: true });

watch(cron, (v) => { void refreshCronPreview(v); });

function pickPreset(expr) {
  cron.value = expr;
  if (!enabled.value) enabled.value = true;
}

function buildSchedulePayload() {
  return {
    enabled: enabled.value,
    cron: cron.value.trim(),
    mode: mode.value,
    scriptCommand: mode.value === 'script' ? scriptCommand.value.trim() : null,
    escalateToAi: mode.value === 'script' ? escalateToAi.value : false,
    projectId: projectId.value || null,
    agentId: usesAi.value ? (agentId.value || null) : null,
    model: usesAi.value ? (model.value || null) : null,
    notifyPolicy: notifyPolicy.value,
    runOnMissed: runOnMissed.value,
    lastRunAt: props.playbook?.schedule?.lastRunAt || null,
    lastStatus: props.playbook?.schedule?.lastStatus || null,
  };
}

async function saveSchedule() {
  if (!props.playbook?.id || saving.value) return;
  if (enabled.value && cronError.value) return;
  if (enabled.value && mode.value === 'script' && !scriptCommand.value.trim()) {
    toast.add({ severity: 'error', summary: 'Script command required', detail: 'Enter a shell command to run for Script mode.', life: 4000 });
    return;
  }
  saving.value = true;
  try {
    await invoke('playbook_schedule_save', { id: props.playbook.id, schedule: buildSchedulePayload() });
    toast.add({
      severity: 'success',
      summary: enabled.value ? 'Schedule saved' : 'Schedule paused',
      detail: enabled.value && nextRunText.value ? `Next run: ${nextRunText.value}` : props.playbook.name,
      life: 3500,
    });
    emit('saved');
    emit('close');
  } catch (e) {
    toast.add({
      severity: 'error',
      summary: 'Could not save schedule',
      detail: typeof e === 'string' ? e : (e?.message || 'Please check your cron expression.'),
      life: 5000,
    });
  } finally {
    saving.value = false;
  }
}

async function runNow() {
  if (!props.playbook?.id || saving.value) return;
  if (mode.value === 'script' && !scriptCommand.value.trim()) {
    toast.add({ severity: 'error', summary: 'Script command required', detail: 'Enter a shell command to run for Script mode.', life: 4000 });
    return;
  }
  saving.value = true;
  try {
    const payload = buildSchedulePayload();
    if (!enabled.value && cronError.value) payload.cron = '';
    await invoke('playbook_schedule_save', { id: props.playbook.id, schedule: payload });
    emit('saved');
    emit('run-now', props.playbook);
  } catch (e) {
    toast.add({
      severity: 'error',
      summary: 'Could not save schedule',
      detail: typeof e === 'string' ? e : (e?.message || 'Please check your schedule settings.'),
      life: 5000,
    });
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <WsDialog :open="isOpen" width="560px" @close="emit('close')">
    <template #title>
      <span>{{ playbook?.name || 'Playbook' }}</span>
      <span class="sch-sub">Runs in the background while AjelixCode is open</span>
    </template>
    <template #header-actions>
      <button type="button" class="sch-runs-link" @click="emit('open-runs', playbook)">
        View runs →
      </button>
    </template>

    <div class="sch-body">
      <div class="sch-toggle" @click="enabled = !enabled">
        <div class="sch-toggle-copy">
          <span class="sch-title">Enable schedule</span>
          <span class="sch-desc">Automatically run this playbook on a recurring cron schedule.</span>
        </div>
        <Switch v-model="enabled" aria-label="Enable schedule" @click.stop />
      </div>

      <div class="sch-field">
        <span class="sch-label">Frequency</span>
        <div class="sch-presets">
          <button v-for="p in PRESETS" :key="p.cron" type="button"
                  class="sch-preset" :class="{ active: cron.trim() === p.cron }"
                  @click="pickPreset(p.cron)">
            {{ p.label }}
          </button>
        </div>
        <div class="sch-cron-row">
          <input v-model="cron" type="text" class="sch-input sch-mono" placeholder="0 * * * *" aria-label="Cron expression" />
          <span v-if="nextRunText && !cronError" class="sch-next">Next: {{ nextRunText }}</span>
        </div>
        <span v-if="cronError" class="sch-err">{{ cronError }}</span>
        <span v-else class="sch-hint">5-field cron in local time (min hour day month weekday).</span>
      </div>

      <div class="sch-field">
        <span class="sch-label">Execution mode</span>
        <div class="sch-seg">
          <button type="button" class="sch-seg-btn" :class="{ active: mode === 'agent' }" @click="mode = 'agent'">
            AI Playbook
          </button>
          <button type="button" class="sch-seg-btn" :class="{ active: mode === 'script' }" @click="mode = 'script'">
            Script / Hybrid
          </button>
        </div>
        <template v-if="mode === 'script'">
          <input v-model="scriptCommand" type="text" class="sch-input sch-mono"
                 placeholder="e.g. node scripts/check-inbox.mjs" aria-label="Shell script command" />
          <div class="sch-toggle sch-toggle-compact" @click="escalateToAi = !escalateToAi">
            <div class="sch-toggle-copy">
              <span class="sch-title-sm">Escalate to AI playbook on output</span>
              <span class="sch-desc">Run AI only when script prints output or exits non-zero (0 tokens when idle).</span>
            </div>
            <Switch v-model="escalateToAi" aria-label="Escalate to AI playbook on output" @click.stop />
          </div>
        </template>
      </div>

      <div class="sch-field">
        <span class="sch-label">Notifications</span>
        <div class="sch-notify-grid">
          <button v-for="opt in NOTIFY_OPTIONS" :key="opt.id" type="button"
                  class="sch-notify-card" :class="{ active: notifyPolicy === opt.id }"
                  @click="notifyPolicy = opt.id">
            <span class="sch-title">{{ opt.label }}</span>
            <span class="sch-desc">{{ opt.desc }}</span>
          </button>
        </div>
      </div>

      <div v-if="usesAi" class="sch-row-equal">
        <div class="sch-field">
          <span class="sch-label">AI Agent</span>
          <div class="sch-menu-full">
            <WsMenu align="left">
              <template #trigger="{ toggle, open }">
                <button type="button" class="sch-select" :aria-expanded="open" aria-label="AI Agent" @click="toggle">
                  <span class="ws-truncate">{{ selectedAgentLabel }}</span>
                  <WsIcon name="chevron-down" :size="13" class="sch-select-chev" />
                </button>
              </template>
              <template #default="{ close }">
                <div class="sch-menu-list">
                  <WsMenuItem icon="users" @click="agentId = ''; close()">
                    <span>General agent (default)</span>
                    <template #trailing>
                      <WsIcon v-if="!agentId" name="check" :size="12" />
                    </template>
                  </WsMenuItem>
                  <WsMenuDivider v-if="customAgents.length || hasUnlistedAgent" />
                  <WsMenuItem v-if="hasUnlistedAgent" icon="users" @click="close()">
                    <span>{{ agentId }}</span>
                    <template #trailing>
                      <WsIcon name="check" :size="12" />
                    </template>
                  </WsMenuItem>
                  <WsMenuItem v-for="a in customAgents" :key="a.key || a.id" icon="users"
                              @click="agentId = a.key || a.id; close()">
                    <span class="ws-truncate">{{ a.displayName || a.name || a.key || a.id }}</span>
                    <template #trailing>
                      <WsIcon v-if="agentId === (a.key || a.id)" name="check" :size="12" />
                    </template>
                  </WsMenuItem>
                </div>
              </template>
            </WsMenu>
          </div>
        </div>

        <div class="sch-field">
          <span class="sch-label">Model</span>
          <ModelPickerMenu
            :models="modelOptions"
            :model-value="model"
            allow-reset
            reset-label="Default model"
            reset-hint="Agent / workspace default"
            align="right"
            full-width
            @select="id => { model = id || ''; }"
          >
            <template #trigger="{ toggle, open }">
              <button type="button" class="sch-select" :aria-expanded="open" aria-label="Model" @click="toggle">
                <span class="ws-truncate">{{ selectedModelLabel }}</span>
                <WsIcon name="chevron-down" :size="13" class="sch-select-chev" />
              </button>
            </template>
          </ModelPickerMenu>
        </div>
      </div>

      <div class="sch-field">
        <span class="sch-label">Project (inherits permissions)</span>
        <div class="sch-menu-full">
          <WsMenu align="left">
            <template #trigger="{ toggle, open }">
              <button type="button" class="sch-select" :aria-expanded="open" aria-label="Project" @click="toggle">
                <span class="ws-truncate">{{ selectedProjectLabel }}</span>
                <WsIcon name="chevron-down" :size="13" class="sch-select-chev" />
              </button>
            </template>
            <template #default="{ close }">
              <div class="sch-menu-list">
                <WsMenuItem v-for="pr in projects" :key="pr.id" icon="folder"
                            @click="projectId = pr.id; close()">
                  <span class="ws-truncate">{{ pr.name }}</span>
                  <template #trailing>
                    <WsIcon v-if="projectId === pr.id" name="check" :size="12" />
                  </template>
                </WsMenuItem>
              </div>
            </template>
          </WsMenu>
        </div>
      </div>

      <div class="sch-toggle sch-toggle-compact" @click="runOnMissed = !runOnMissed">
        <div class="sch-toggle-copy">
          <span class="sch-title-sm">Run once on wake if missed</span>
          <span class="sch-desc">Catch up with a single run if your computer was asleep during a scheduled window.</span>
        </div>
        <Switch v-model="runOnMissed" aria-label="Run once on wake if missed" @click.stop />
      </div>
    </div>

    <template #footer>
      <WsButton variant="secondary" size="lg" :disabled="saving" @click="runNow">
        Run now
      </WsButton>
      <WsButton variant="ghost" size="lg" :disabled="saving" @click="emit('run-in-chat', playbook)">
        Run in new chat
      </WsButton>
      <span class="sch-foot-spacer" />
      <WsButton variant="secondary" size="lg" @click="emit('close')">Cancel</WsButton>
      <WsButton variant="primary" size="lg" :disabled="saving || (enabled && !!cronError)" @click="saveSchedule">
        {{ saving ? 'Saving…' : 'Save schedule' }}
      </WsButton>
    </template>
  </WsDialog>
</template>

<style scoped>
.sch-sub { display: block; font-size: var(--ws-fs-12); font-weight: 400; color: var(--ws-muted); margin-top: 2px; }
.sch-runs-link {
  flex: none; border: 0; background: none; padding: 4px 8px; border-radius: var(--ws-radius-sm);
  font-size: var(--ws-fs-12); font-weight: 500; color: var(--ws-primary);
  cursor: pointer; white-space: nowrap;
}
.sch-runs-link:hover { background: var(--ws-surface-100); }
.sch-body { display: flex; flex-direction: column; gap: 14px; }
.sch-toggle {
  display: flex; align-items: center; justify-content: space-between; gap: 12px; width: 100%;
  padding: 10px 12px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); text-align: left; cursor: pointer;
  transition: background var(--ws-dur-fast) ease;
}
.sch-toggle:hover { background: var(--ws-surface-50); }
.sch-toggle-compact { padding: 8px 12px; }
.sch-toggle-copy { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.sch-title { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); }
.sch-title-sm { font-size: var(--ws-fs-12); font-weight: 600; color: var(--ws-ink); }
.sch-desc { font-size: var(--ws-fs-11); color: var(--ws-muted); line-height: 1.4; }
.sch-field { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
.sch-label { font-size: var(--ws-fs-11); font-weight: 600; text-transform: uppercase; letter-spacing: .04em; color: var(--ws-muted); }
.sch-presets { display: flex; flex-wrap: wrap; gap: 6px; }
.sch-preset {
  padding: 4px 10px; border: 1px solid var(--ws-border); border-radius: 999px;
  background: var(--ws-surface); color: var(--ws-ink); font-size: var(--ws-fs-12); cursor: pointer;
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.sch-preset:hover { background: var(--ws-surface-50); }
.sch-preset.active { border-color: var(--ws-primary); background: var(--ws-primary-light); color: var(--ws-primary); font-weight: 500; }
.sch-cron-row { display: flex; align-items: center; gap: 10px; }
.sch-cron-row > .sch-input { flex: 1; width: auto; }
.sch-input {
  width: 100%; min-width: 0; height: 34px; padding: 0 10px; border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-md); background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); transition: border-color var(--ws-dur-fast) ease;
}
.sch-input:focus { border-color: var(--ws-primary); outline: none; }
.sch-mono { font-family: var(--ws-font-mono); font-size: var(--ws-fs-12); }

.sch-menu-full { display: flex; width: 100%; }
.sch-menu-full :deep(.ws-menu-anchor) { display: flex; width: 100%; }
.sch-select {
  display: flex; align-items: center; justify-content: space-between; gap: 8px;
  width: 100%; min-width: 0; height: 34px; padding: 0 10px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); font-family: var(--ws-font-ui); text-align: left;
  cursor: pointer; transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.sch-select:hover { background: var(--ws-surface-50); }
.sch-select:focus-visible,
.sch-select[aria-expanded="true"] { border-color: var(--ws-primary); outline: none; }
.sch-select-chev { flex: none; color: var(--ws-muted); }
.sch-menu-list { max-height: 240px; overflow-y: auto; min-width: 220px; }

.sch-next { font-size: var(--ws-fs-11); color: var(--ws-primary); white-space: nowrap; font-variant-numeric: tabular-nums; }
.sch-hint { font-size: var(--ws-fs-11); color: var(--ws-muted); }
.sch-err { font-size: var(--ws-fs-11); color: var(--ws-error); }
.sch-seg {
  display: inline-grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 4px;
  padding: 3px; border-radius: var(--ws-radius-md); background: var(--ws-surface-100);
  border: 1px solid var(--ws-border); max-width: 280px;
}
.sch-seg-btn {
  padding: 6px 10px; border: 0; border-radius: var(--ws-radius-sm); background: transparent;
  color: var(--ws-muted); font-size: var(--ws-fs-12); font-weight: 500; cursor: pointer;
}
.sch-seg-btn.active { background: var(--ws-surface); color: var(--ws-ink); box-shadow: var(--ws-shadow-1); }
.sch-notify-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 6px; }
.sch-notify-card {
  display: flex; flex-direction: column; gap: 2px; padding: 8px 10px; text-align: left;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md); background: var(--ws-surface); cursor: pointer;
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.sch-notify-card:hover { background: var(--ws-surface-50); }
.sch-notify-card.active { border-color: var(--ws-primary); background: var(--ws-primary-light); }
.sch-row-equal { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
.sch-foot-spacer { flex: 1; }
</style>
