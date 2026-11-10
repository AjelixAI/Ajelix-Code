<!--
  AgentEditorDialog — create / edit a custom agent definition. WsDialog
  chrome (the app's widest tier, 832px) with underline tabs (2px primary
  active indicator; hand-rolled — no PrimeVue Tabs) across Profile / Tools /
  Capabilities / Knowledge / MCP / Skills / Advanced. Each concern gets a
  full panel: tools/skills become searchable checkbox rows with VISIBLE
  descriptions (not hover-only chips), model a real select, prompt mode a
  segmented control. Skills attach instantly (own endpoints); tools and
  model changes ride the single Save.

  Backend contract (BFF-proxied /api → /cloud/v1/agent-definitions):
  GET  /api/agent-definitions/tools     → {tools:[{name,description,category,displayName?}]}
                                          categories: capability | built-in | knowledge (kb:<id>) | mcp (mcp:<name>)
  GET  /api/agent-definitions/guardrails → {guardrails:[{name,description,phase,enableKey,config}]}
  PUT  /api/agent-definitions/{key}      → upsert (create = PUT with a fresh key; there is no POST)
  Save = PUT. Create derives the key from the display name (slug; 409-collision
  bumps a -2/-3 suffix). Success: emit 'saved' + broadcast 'aj:agents-changed'
  so the header picker and the panel refresh. Output-schema fields are not
  editable here — they pass through untouched on edit.
-->
<script setup>
import { ref, computed, watch } from 'vue';
import { useToast } from 'primevue/usetoast';
import { useConfirm } from 'primevue/useconfirm';
import { useChatStore } from '../stores/chat.js';
import { api, ApiError, ApiUnauthorized, friendlyError } from '../utils/api.js';
import { WsChip, WsDialog, WsIcon, WsInput, WsButton , WsPanelEmpty } from '../ui/index.js';
import Switch from './Switch.vue';

const chat = useChatStore();

const props = defineProps({
  // AgentDefinitionView when editing; null = create
  agent: { type: Object, default: null },
  // Keys already in the panel list — create slugs around them (server 409s are
  // still handled with a suffix retry for keys outside this list).
  existingKeys: { type: Array, default: () => [] },
});
const emit = defineEmits(['saved']);
const open = defineModel('open', { type: Boolean, default: false });

const toast = useToast();
const confirmSvc = useConfirm();

// Delete (edit mode only): confirm → DELETE → close. The editor is the
// management home; the panel rows carry no destructive controls.
const deleting = ref(false);
function removeAgent() {
  if (!props.agent || saving.value || deleting.value) return;
  confirmSvc.require({
    header: 'Delete agent',
    message: `Delete "${form.value.displayName || props.agent.key}"? Chats using it fall back to the workspace agent. This cannot be undone.`,
    acceptLabel: 'Delete', rejectLabel: 'Cancel',
    accept: async () => {
      deleting.value = true;
      try {
        await api(`/api/agent-definitions/me/${encodeURIComponent(props.agent.key)}`, { method: 'DELETE' });
        window.dispatchEvent(new CustomEvent('aj:agents-changed'));
        open.value = false;
        toast.add({ severity: 'success', summary: 'Agent deleted', life: 4000 });
      } catch (e) {
        if (e instanceof ApiUnauthorized) return;
        toast.add({ severity: 'error', summary: 'Delete failed', detail: friendlyError(e, 'Could not delete the agent — please try again.'), life: 5000 });
      } finally { deleting.value = false; }
    },
  });
}

const form = ref(null);            // seeded on open
const catalogLoading = ref(false);
// Agent's own skills (agent/{key}/.ajelix/skills/) — only manageable when
// editing an existing agent (create has no key yet). Loaded from the skills
// API with the agent's key; attach copies the directory entry into the
// agent's own storage scope.
const agentSkills = ref([]);        // [{ name, fileCount }]
const skillsLoading = ref(false);
// Shown when the installed-skills read fails: attach state is UNKNOWN, which is
// not the same as "no skills attached".
const skillsError = ref('');
const skillQuery = ref('');
const catalogSkills = ref([]);      // directory rows [{ id, name, description }]
const formError = ref('');
const saving = ref(false);
const activeTab = ref('profile');
const toolsCatalog = ref([]);      // [{name, description, category, displayName?}]
const guardrailsCatalog = ref([]); // [{name, description, phase, enableKey, config}]
// Raw-token selection state: plain names + kb:<id> / mcp:<name> tokens persist as-is.
const toolSel = ref({});           // token → checked
const guardSel = ref({});          // guardrail name → checked
const configObj = ref({});         // parsed guardrailConfigJson — only enableKeys are touched
// Config input binding (template-visible): read/write individual keys in the
// guardrail config object. The save path serializes configObj into
// guardrailConfigJson — these helpers just keep the map fresh as the user types.
const configValue = (key) => configObj.value[key] ?? '';
const setConfigValue = (key, value) => {
  const v = value.trim();
  if (v) configObj.value[key] = v;
  else delete configObj.value[key];   // empty input removes the key
};

watch(open, (o) => { if (o) reset(); });

// Header tile: primary square + first letter (the project-tile pattern).
const tileLetter = computed(() => (form.value?.displayName || 'A').charAt(0).toUpperCase());

function reset() {
  const a = props.agent;
  form.value = {
    displayName: a?.displayName || '',
    description: a?.description || '',
    model: a?.model || '',
    enabled: a ? a.enabled !== false : true,
    systemPrompt: a?.systemPromptAppend || '',
    promptMode: a?.promptMode === 'custom' ? 'custom' : 'append',
    temperature: a?.temperature ?? '',
    topP: a?.topP ?? '',
    maxOutputTokens: a?.maxOutputTokens ?? '',
    maxContextTokens: a?.maxContextTokens ?? '',
    reasoningEffort: a?.reasoningEffort || '',
    background: a ? a.backgroundCompletion !== false : false,
  };
  toolSel.value = Object.fromEntries((a?.tools || []).map(t => [t, true]));
  guardSel.value = Object.fromEntries((a?.guardrails || []).map(g => [g, true]));
  // Existing config JSON is preserved verbatim; only enableKeys flip below.
  let cfg = {};
  if (a?.guardrailConfigJson) {
    try {
      const p = JSON.parse(a.guardrailConfigJson);
      if (p && typeof p === 'object' && !Array.isArray(p)) cfg = { ...p };
    } catch { /* malformed stored JSON → start from a clean map */ }
  }
  configObj.value = cfg;
  formError.value = '';
  saving.value = false;
  activeTab.value = 'profile';
  skillQuery.value = '';
  skillSel.value = {};
  catQueries.value = { 'built-in': '', capability: '', knowledge: '', mcp: '' };
  loadCatalogs();
  loadAgentSkills(a?.key);
  if (!chat.modelCatalog.length) chat.loadModelCatalog();
}

async function loadCatalogs() {
  catalogLoading.value = true;
  try {
    const [t, g] = await Promise.all([
      api('/api/agent-definitions/tools').catch(() => null),
      api('/api/agent-definitions/guardrails').catch(() => null),
    ]);
    toolsCatalog.value = Array.isArray(t?.tools) ? t.tools : [];
    guardrailsCatalog.value = Array.isArray(g?.guardrails) ? g.guardrails : [];
  } finally { catalogLoading.value = false; }
}

async function loadAgentSkills(key) {
  agentSkills.value = [];
  catalogSkills.value = [];
  skillsError.value = '';
  // CREATE mode has no key yet, but the DIRECTORY does not depend on the agent:
  // it is the org catalog. Loading it here too is what lets the skills tab work
  // before the agent exists — it used to bail on `!key` and leave the tab with
  // nothing but "Skills attach after the agent exists".
  if (!key) {
    skillsLoading.value = true;
    try {
      const dir = await api('/api/skills/directory?limit=200').catch(() => null);
      catalogSkills.value = Array.isArray(dir) ? dir : (dir?.items ?? []);
      seedSkillDraft();
    } finally { skillsLoading.value = false; }
    return;
  }
  skillsLoading.value = true;
  try {
    // A FAILED installed-list read must NOT be treated as "this agent has no
    // skills". Empty is a meaningful answer; unreachable is not. Conflating them
    // made every catalog row render as an "orphan" (the "Removed" chip) with its
    // toggle still ON — the agent looked like it had lost all its skills
    // (reported 2026-10-25). The installed read 403s when the key does not
    // resolve in the ACTIVE workspace, which is easy to hit because the same key
    // exists once per workspace.
    let inst = [];
    let skillsUnavailable = false;
    const [instResult, dir] = await Promise.all([
      api(`/api/skills/agent/${encodeURIComponent(key)}/installed`).catch(() => { skillsUnavailable = true; return null; }),
      api('/api/skills/directory?limit=200').catch(() => null),
    ]);
    if (Array.isArray(instResult)) inst = instResult;
    skillsError.value = skillsUnavailable
      ? 'Could not read this agent’s installed skills, so attach state is unknown. Reopen the editor from the agent’s own workspace.'
      : '';
    agentSkills.value = inst;
    catalogSkills.value = Array.isArray(dir) ? dir : (dir?.items ?? []);
    seedSkillDraft();
  } finally { skillsLoading.value = false; }
}

const agentSkillNames = computed(() => new Set(agentSkills.value.map(s => s.name)));
// ONE list = the directory, annotated with attach state; attached rows first.
const skillRows = computed(() => {
  const attached = (s) => agentSkillNames.value.has(s.name);
  const rows = [...catalogSkills.value];
  // Orphans: skills attached to the agent but no longer in the directory
  // (the catalog row was deleted). They must still render — otherwise the
  // switch vanishes and there is NO way to detach a dead skill.
  const known = new Set(rows.map((r) => r.name));
  for (const name of agentSkillNames.value) {
    if (!known.has(name)) rows.push({ id: null, name, description: null, orphan: true });
  }
  return rows.sort((a, b) => (attached(b) ? 1 : 0) - (attached(a) ? 1 : 0));
});
const filteredSkillRows = computed(() => {
  const q = skillQuery.value.trim().toLowerCase();
  if (!q) return skillRows.value;
  return skillRows.value.filter(s =>
    s.name.toLowerCase().includes(q) || (s.description || '').toLowerCase().includes(q));
});

// Skill selection is a DRAFT (checkbox, same as every pick list) applied on
// Save: PUT the agent, then diff desired vs attached and run the
// install/uninstall calls. One mental model for every tab: pick, then Save.
const skillSel = ref({});           // name → checked (draft)
function seedSkillDraft() {
  skillSel.value = Object.fromEntries(agentSkills.value.map(s => [s.name, true]));
}
async function applySkillDelta(key) {
  const desired = new Set(Object.keys(skillSel.value).filter(n => skillSel.value[n]));
  const attached = new Set(agentSkills.value.map(s => s.name));
  const toAttach = [...desired].filter(n => !attached.has(n));
  const toRemove = [...attached].filter(n => !desired.has(n));
  // ONE request with the desired END STATE. The per-skill endpoints were
  // read-modify-write on the same CSV column, so firing them in parallel lost
  // updates — 4 toggles on, 2 saved (reported 2026-11-09).
  let failed = 0;
  if (toAttach.length || toRemove.length) {
    try {
      await api(`/api/skills/agent/${encodeURIComponent(key)}/skills`, {
        method: 'PUT',
        body: { names: [...desired] },
      });
      // Reflect the server's canonical list so a second Save in the same
      // dialog does not re-send a delta computed from stale state.
      agentSkills.value = [...desired].map(name => ({ name, fileCount: 0 }));
      seedSkillDraft();
    } catch { failed = 1; }
  }
  if (toAttach.length || toRemove.length) window.dispatchEvent(new CustomEvent('aj:skills-changed'));
  if (failed) toast.add({ severity: 'warn', summary: 'Skills could not be saved', detail: 'Reopen the agent and try again.', life: 5000 });
}

// ── Pick-list model: one tab per resource KIND ────────────────────────────
// Tools/Capabilities are the agent's own toolset; Knowledge and MCP are ORG
// resources the agent borrows (they live in their own panels too). Separate
// tabs make each a first-class concept instead of one checkbox dump.
const CATEGORIES = [
  { key: 'built-in', tab: 'tools', label: 'tools', hint: 'Selected tools are the only ones this agent can run.' },
  { key: 'capability', tab: 'capability', label: 'capabilities', hint: 'Higher-level skills — image generation, memory, OCR.' },
  { key: 'knowledge', tab: 'knowledge', label: 'knowledge bases', hidden: true, hint: 'Selected knowledge bases are searched for grounded answers.' },
  { key: 'mcp', tab: 'mcp', label: 'MCP servers', hint: 'A selected server grants all its tools at run time. It must also be enabled in the MCP panel.' },
];
// `hidden: true` on a category keeps its picker OUT of the editor while the
// underlying tool wiring (kb:<id> tokens) stays intact. Knowledge bases are not
// shipping yet — the Knowledge panel is hidden in shell/registry.js and this
// tab follows it, so nobody can attach a KB they have no way to create.
const TABS = [
  { id: 'profile', label: 'Profile' },
  ...CATEGORIES.filter(c => !c.hidden).map(c => ({ id: c.tab, label: c.label[0].toUpperCase() + c.label.slice(1), kind: c.key })),
  { id: 'skills', label: 'Skills' },
  { id: 'advanced', label: 'Advanced' },
];
const catQueries = ref({ 'built-in': '', capability: '', knowledge: '', mcp: '' });
// Rows for one category, narrowed by that tab's search query.
function rowsFor(catKey) {
  const q = (catQueries.value[catKey] || '').trim().toLowerCase();
  return toolsCatalog.value.filter(t => {
    if ((t.category || 'built-in') !== catKey) return false;
    if (!q) return true;
    return t.name.toLowerCase().includes(q)
      || (t.description || '').toLowerCase().includes(q)
      || toolLabel(t).toLowerCase().includes(q);
  });
}
// Selected count within one category (drives the tab badge).
function selCount(catKey) {
  return toolsCatalog.value.filter(t =>
    (t.category || 'built-in') === catKey && toolSel.value[t.name]).length;
}
// Select/clear ALL rows visible on the tab (the filtered view — standard).
function setAll(catKey, on) {
  for (const t of rowsFor(catKey)) toolSel.value[t.name] = on;
}

function toolLabel(t) {
  if (t.category === 'mcp') return t.displayName || t.name.replace(/^mcp:/, '');
  if (t.category === 'knowledge') return t.displayName || t.name.replace(/^kb:/, 'Knowledge base: ');
  return t.name;
}


// Vocabulary: off (explicit disable) / low / high / max. Stored verbatim;
// the orchestrator normalizes legacy values and maps 'off' → disable on the wire.
const EFFORT_OPTIONS = ['off', 'low', 'high', 'max'];
// Model options for the select: catalog ids (official entries marked), with
// an explicit "workspace default" empty row so clearing is a first-class pick.
const modelOptions = computed(() => [
  { id: '', displayName: 'Workspace default' },
  ...chat.modelCatalog.map(m => ({ id: m.id, displayName: m.displayName || m.id, official: !!m.official })),
]);

function numOrNull(v) {
  const s = String(v ?? '').trim();
  if (!s) return null;
  const n = Number(s);
  return Number.isFinite(n) ? n : null;
}

function slugify(name) {
  const s = name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 48);
  return s || 'agent';
}
function nextKey(base, taken) {
  let key = base, n = 2;
  while (taken.has(key)) key = `${base}-${n++}`;
  return key;
}

async function save() {
  if (saving.value) return;
  const f = form.value;
  const name = f.displayName.trim();
  if (!name) { formError.value = 'Display name is required.'; activeTab.value = 'profile'; return; }


  // Flipping a guardrail switch writes its enableKey into the config JSON
  // (the orchestrator's activation flag); every other key is preserved.
  const cfg = { ...configObj.value };
  for (const g of guardrailsCatalog.value) {
    if (!g.enableKey) continue;
    if (guardSel.value[g.name]) cfg[g.enableKey] = true;
    else delete cfg[g.enableKey];
  }
  const guardrailConfigJson = Object.keys(cfg).length ? JSON.stringify(cfg) : null;

  const editing = !!props.agent?.key;   // staged template = key:null = create
  const body = {
    displayName: name,
    description: f.description.trim() || null,
    baseEngine: 'configurable',
    model: f.model || null,
    tools: Object.keys(toolSel.value).filter(k => toolSel.value[k]),
    systemPromptAppend: f.systemPrompt || null,
    promptMode: f.promptMode,
    temperature: numOrNull(f.temperature),
    topP: numOrNull(f.topP),
    maxOutputTokens: numOrNull(f.maxOutputTokens),
    maxContextTokens: numOrNull(f.maxContextTokens),
    reasoningEffort: f.reasoningEffort || null,
    guardrails: Object.keys(guardSel.value).filter(k => guardSel.value[k]),
    guardrailConfigJson,
    enabled: f.enabled,
    backgroundCompletion: f.background,
  };
  // Output-schema fields have no editor here — pass the stored values through.
  if (editing) {
    body.outputSchemaJson = props.agent.outputSchemaJson ?? null;
    body.outputName = props.agent.outputName ?? null;
    body.outputMaxRepairAttempts = props.agent.outputMaxRepairAttempts ?? 2;
  }
  const key = editing ? props.agent.key : nextKey(slugify(name), new Set(props.existingKeys));
  formError.value = '';
  saving.value = true;
  try {
    const taken = new Set(props.existingKeys);
    let finalKey = key;
    for (let attempt = 0; ; attempt++) {
      try {
        await api(`/api/agent-definitions/me/${encodeURIComponent(finalKey)}`, { method: 'PUT', body });
        break;
      } catch (e) {
        // Create raced into an existing key (server-side 409): bump the suffix.
        if (!editing && e instanceof ApiError && e.status === 409 && attempt < 4) {
          finalKey = nextKey(`${slugify(name)}-${attempt + 2}`, taken);
          continue;
        }
        throw e;
      }
    }
    // Apply on CREATE as well: the PUT above already minted the key, and the
    // skills draft is independent of it. Gating this on `editing` is why the
    // skills tab could only be used after a second visit.
    await applySkillDelta(finalKey);
    window.dispatchEvent(new CustomEvent('aj:agents-changed'));
    emit('saved');
    open.value = false;
    toast.add({
      severity: 'success',
      summary: editing ? 'Agent saved' : 'Agent created',
      detail: `${name} is ready — switch to it from the header.`,
      life: 4000,
    });
  } catch (e) {
    if (e instanceof ApiUnauthorized) return;
    formError.value = e instanceof ApiError ? e.message : friendlyError(e, 'Could not save the agent — please try again.');
  } finally { saving.value = false; }
}
</script>

<template>
  <WsDialog :open="open" :dismissible="!saving" width="832px" @close="!saving && (open = false)">
    <template #title>
      <span class="head-row">
        <span class="head-tile">{{ tileLetter }}</span>
        <span class="head-text">
          <span class="head-name">{{ agent?.key ? 'Edit agent' : 'New agent' }}</span>
          <span v-if="agent?.key" class="head-key ws-truncate">{{ agent.key }}</span>
        </span>
      </span>
    </template>
    <template #header-actions>
      <!-- Card-level status belongs in the card header — visible from every
           tab, not buried as a profile field. -->
      <label v-if="form" class="enabled-toggle" for="agent-enabled">
        <Switch :modelValue="form.enabled" @update:modelValue="v => form.enabled = v" aria-label="Enabled" />
        <span class="enabled-label" :class="form.enabled ? '' : 'off'">Enabled</span>
      </label>
    </template>

    <div v-if="form" class="editor-body">
      <!-- Underline tabs: 2px primary active indicator, hairline bottom. -->
      <div class="tabs" role="tablist">
        <button v-for="t in TABS" :key="t.id" type="button" role="tab"
                class="tab" :class="{ active: activeTab === t.id }"
                :aria-selected="String(activeTab === t.id)"
                @click="activeTab = t.id">
          {{ t.label }}
          <span v-if="t.kind && selCount(t.kind)" class="tab-badge">{{ selCount(t.kind) }}</span>
          <span v-else-if="t.id === 'skills' && agent?.key && Object.values(skillSel).filter(Boolean).length" class="tab-badge">
            {{ Object.values(skillSel).filter(Boolean).length }}
          </span>
        </button>
      </div>

      <!-- ── Profile ─────────────────────────────────────────────────── -->
      <div v-if="activeTab === 'profile'" class="tab-panel">
        <div class="fields">
          <div class="field">
            <label class="microlabel" for="agent-name">Display name</label>
            <WsInput id="agent-name" v-model="form.displayName" placeholder="e.g. Report writer"
                     aria-label="Agent display name" @keyup.enter="save" />
          </div>
          <div class="field">
            <label class="microlabel" for="agent-desc">Description <span class="lbl-soft">(optional)</span></label>
            <WsInput id="agent-desc" v-model="form.description" placeholder="What this agent is for"
                     aria-label="Agent description" />
          </div>
          <div class="field">
            <label class="microlabel" for="agent-model">Model</label>
            <select id="agent-model" v-model="form.model" class="ws-select" aria-label="Agent model">
              <option v-for="m in modelOptions" :key="m.id || '__default'" :value="m.id">
                {{ m.displayName }}{{ m.official ? ' · official' : '' }}
              </option>
            </select>
          </div>
        </div>
        <div class="field">
          <span class="microlabel">Instructions</span>
          <textarea v-model="form.systemPrompt" rows="5" class="desc-input"
                    :placeholder="form.promptMode === 'custom'
                      ? 'You are a meticulous report writer. Always…'
                      : 'Always answer in bullet points. Use tables for comparisons…'"
                    aria-label="Agent system prompt"></textarea>
        </div>
      </div>

      <!-- ── The four pick-list tabs share one body shape: search +
           select-all + checkbox rows with visible descriptions. Each KIND
           gets its own empty-state copy so a blank tab explains itself. -->
      <div v-for="cat in CATEGORIES" v-show="activeTab === cat.tab" :key="cat.key" class="tab-panel">
        <div class="pick-col">
          <div class="pick-bar">
            <span class="microlabel hint-host" :title="cat.hint" tabindex="0" :aria-label="cat.hint">
              {{ cat.label[0].toUpperCase() + cat.label.slice(1) }}
              <WsIcon name="info-circle" :size="13" class="hint-icon" />
            </span>
            <input v-model="catQueries[cat.key]" type="text" :placeholder="`Search ${cat.label}`"
                   :aria-label="`Search ${cat.label}`" class="pick-search" />
            <WsButton variant="secondary" size="sm" @click="setAll(cat.key, true)">Select all</WsButton>
            <WsButton variant="secondary" size="sm" @click="setAll(cat.key, false)">Clear</WsButton>
          </div>
          <div v-if="catalogLoading" class="state-note">Loading…</div>
          <WsPanelEmpty v-else-if="!rowsFor(cat.key).length"
                        :icon="cat.key === 'mcp' ? 'server' : cat.key === 'knowledge' ? 'database' : 'bolt'"
                        :label="catQueries[cat.key] ? 'Nothing matches your search.' : `No ${cat.label} available yet.`"
                        :hint="!catQueries[cat.key] && cat.key === 'mcp' ? 'Add servers in the MCP panel first — they appear here once enabled.'
                               : (!catQueries[cat.key] && cat.key === 'knowledge' ? 'Create a knowledge base in the Knowledge panel first.' : '')" />
          <div v-else class="pick-list">
            <label v-for="t in rowsFor(cat.key)" :key="t.name" class="pick-row">
              <span class="pick-text">
                <span class="pick-name">{{ toolLabel(t) }}</span>
                <span v-if="t.description" class="pick-desc">{{ t.description }}</span>
              </span>
              <Switch :modelValue="!!toolSel[t.name]" @update:modelValue="v => toolSel[t.name] = v"
                      :aria-label="`${cat.label} ${toolLabel(t)}`" />
            </label>
          </div>
        </div>
      </div>

      <!-- ── Skills: same pick-list anatomy as every other tab ────────── -->
      <div v-show="activeTab === 'skills'" class="tab-panel">
        <div class="pick-col">
            <p v-if="skillsError" class="skills-unavailable">{{ skillsError }}</p>
            <div class="pick-bar">
              <span class="microlabel hint-host" tabindex="0" aria-label="Skills help"
                    v-tooltip.top="{ value: 'Skills added here follow this agent into every project it works in — set them once, no need to re-add them per project.', showDelay: 0 }">
                Skills
                <WsIcon name="info-circle" :size="13" class="hint-icon" />
              </span>
              <input v-model="skillQuery" type="text" placeholder="Search skills" aria-label="Search skills"
                     class="pick-search" />
              <span class="pick-count">{{ Object.values(skillSel).filter(Boolean).length }} selected</span>
            </div>
            <div v-if="skillsLoading" class="state-note">Loading…</div>
            <WsPanelEmpty v-else-if="!filteredSkillRows.length" icon="lightbulb"
                          :label="skillQuery ? 'Nothing matches your search.' : 'No skills in the directory yet.'" />
            <!-- Same row as Tools/Capabilities/Knowledge/MCP/Guardrails:
                 full-row clickable label, name + description, Switch on
                 the right. No icons inside rows (nothing else has them). -->
            <div v-else class="pick-list">
              <label v-for="s in filteredSkillRows" :key="s.id || s.name" class="pick-row">
                <span class="pick-text">
                  <span class="pick-name-row">
                    <span class="pick-name ws-truncate">{{ s.name }}</span>
                    <WsChip v-if="s.orphan && !skillsError" title="No longer in the directory — flip off to remove it from the agent" class="orphan-chip">Removed</WsChip>
                  </span>
                  <span v-if="s.description" class="pick-desc">{{ s.description }}</span>
                </span>
                <Switch :modelValue="!!skillSel[s.name]" @update:modelValue="v => skillSel[s.name] = v"
                        :aria-label="`Skill ${s.name}`" />
              </label>
            </div>
        </div>
      </div>

      <!-- ── Advanced: sampling + guardrails ─────────────────────────── -->
      <div v-show="activeTab === 'advanced'" class="tab-panel">
        <div class="adv-grid">
          <div class="field">
            <label class="microlabel cursor-help" title="Higher = more creative and varied, lower = more focused and predictable" for="agent-temp">Temperature</label>
            <input id="agent-temp" v-model="form.temperature" type="number" step="0.1" min="0" max="2" class="num-input" placeholder="Default" aria-label="Temperature" />
          </div>
          <div class="field">
            <label class="microlabel cursor-help" title="Limits word choice to the most likely ones — lower stays on-topic, higher explores" for="agent-topp">Top P</label>
            <input id="agent-topp" v-model="form.topP" type="number" step="0.05" min="0" max="1" class="num-input" placeholder="Default" aria-label="Top P" />
          </div>
          <div class="field">
            <label class="microlabel cursor-help" title="The longest reply this agent can write" for="agent-maxout">Max output tokens</label>
            <input id="agent-maxout" v-model="form.maxOutputTokens" type="number" min="1" class="num-input" placeholder="Default" aria-label="Max output tokens" />
          </div>
          <div class="field">
            <label class="microlabel cursor-help" title="How much of the conversation the agent can keep in mind at once" for="agent-maxctx">Max context tokens</label>
            <input id="agent-maxctx" v-model="form.maxContextTokens" type="number" min="1" class="num-input" placeholder="Default" aria-label="Max context tokens" />
          </div>
          <div class="field">
            <label class="microlabel cursor-help" title="How much the agent thinks before answering — higher is slower but more careful">Reasoning effort</label>
            <select v-model="form.reasoningEffort" class="ws-select" aria-label="Reasoning effort">
              <option value="">Default</option>
              <option v-for="o in EFFORT_OPTIONS" :key="o" :value="o">{{ o }}</option>
            </select>
          </div>
          <div class="field">
            <span class="microlabel" id="agent-bg-label">Works in background</span>
            <Switch :modelValue="form.background" @update:modelValue="v => form.background = v"
                    aria-labelledby="agent-bg-label" aria-label="Works in background" class="adv-switch" />
          </div>
        </div>
        <div class="field">
          <span class="microlabel">Guardrails</span>
          <div v-if="!guardrailsCatalog.length" class="field-hint">No guardrails available.</div>
          <!-- Switch rows with VISIBLE descriptions — same comprehension
               fix as tools (the old chips were hover-only). -->
          <div v-else class="pick-list guard-list">
            <div v-for="g in guardrailsCatalog" :key="g.name" class="guard-row">
              <label class="pick-row guard-main">
                <span class="pick-text">
                  <span class="pick-name">{{ g.name }}</span>
                  <span v-if="g.description" class="pick-desc">{{ g.description }}</span>
                </span>
                <Switch :modelValue="!!guardSel[g.name]" @update:modelValue="v => guardSel[g.name] = v"
                        :aria-label="`Guardrail ${g.name}`" />
              </label>
              <!-- Config inputs appear when the guardrail is ON. Copy lives HERE:
                   the backend endpoint exposes only config keys, not form specs. -->
              <div v-if="guardSel[g.name] && g.name === 'blocklist'" class="guard-config">
                <label class="microlabel">Blocked words and phrases</label>
                <textarea :value="configValue('guardrail.blocklist')"
                          @input="setConfigValue('guardrail.blocklist', $event.target.value)" rows="3"
                          class="desc-input" placeholder="e.g. competitor names, profanity, politics"
                          aria-label="Blocked words and phrases" />
                <span class="field-hint">Any message containing one of these words or phrases is blocked before the agent sees it. Case-insensitive; multi-word phrases match exactly as written. One per line or comma-separated.</span>
              </div>
              <div v-if="guardSel[g.name] && g.name === 'llm-judge'" class="guard-config">
                <label class="microlabel">Policy</label>
                <textarea :value="configValue('guardrail.llm-judge.policy')"
                          @input="setConfigValue('guardrail.llm-judge.policy', $event.target.value)" rows="3"
                          class="desc-input" placeholder="e.g. No financial advice. No medical claims."
                          aria-label="Policy" />
                <span class="field-hint">Instructions the judge evaluates content against — the judge runs on this agent's model. Required: without a policy the guardrail allows everything.</span>
              </div>
            </div>
          </div>
        </div>
      </div>

      <p v-if="formError" class="form-error">{{ formError }}</p>
    </div>

    <template #footer>
      <WsButton v-if="agent?.key" variant="danger" size="lg" :disabled="saving || deleting" @click="removeAgent">
        Delete
      </WsButton>
      <span class="footer-spacer" />
      <WsButton variant="secondary" size="lg" :disabled="saving" @click="open = false">Cancel</WsButton>
      <WsButton variant="primary" size="lg" :disabled="saving" @click="save">
        {{ saving ? 'Saving…' : (agent ? 'Save changes' : 'Create agent') }}
      </WsButton>
    </template>
  </WsDialog>
</template>

<style scoped>
.head-row { display: flex; align-items: center; gap: 10px; min-width: 0; flex: 1; }
.head-tile {
  width: 32px; height: 32px; flex: none; display: grid; place-items: center;
  border-radius: var(--ws-radius-md);
  background: var(--ws-primary-light); color: var(--ws-primary);
  font-size: var(--ws-fs-13); font-weight: 600;
}
.head-text { display: flex; flex-direction: column; min-width: 0; }
.head-name { font-size: var(--ws-fs-15); font-weight: 600; color: var(--ws-ink); }
.head-key { font-size: var(--ws-fs-11); color: var(--ws-muted); font-family: var(--ws-font-mono); }
.enabled-toggle { display: inline-flex; align-items: center; gap: 8px; cursor: pointer; user-select: none; }
.enabled-label { font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); transition: color var(--ws-dur-fast) ease; }
.enabled-label.off { color: var(--ws-muted); }

.editor-body { display: flex; flex-direction: column; font-size: var(--ws-fs-13); }

/* Underline tabs — 2px primary active indicator (WIA-ARIA tabs). */
.tabs {
  display: flex; gap: 2px; overflow-x: auto;
  border-bottom: 1px solid var(--ws-border);
  scrollbar-width: none;
}
.tabs::-webkit-scrollbar { display: none; }
.tab {
  position: relative; flex: none; padding: 10px 12px;
  border: 0; background: none; cursor: pointer;
  font-size: var(--ws-fs-13); font-weight: 600; line-height: 1;
  color: var(--ws-muted); font-family: var(--ws-font-ui);
  transition: color var(--ws-dur-fast) ease;
}
.tab:hover { color: var(--ws-ink); }
.tab.active { color: var(--ws-ink); }
.tab.active::after {
  content: ''; position: absolute; left: 10px; right: 10px; bottom: -1px;
  height: 2px; border-radius: 2px 2px 0 0; background: var(--ws-primary);
}
.tab-badge { margin-left: 4px; font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-muted); font-variant-numeric: tabular-nums; }

.tab-panel { padding: 18px 2px 8px; display: flex; flex-direction: column; gap: 14px; }

.fields { display: flex; flex-direction: column; gap: 12px; }
.field { display: flex; flex-direction: column; gap: 4px; }
.microlabel {
  font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-muted);
  text-transform: uppercase; letter-spacing: .05em;
}
.lbl-soft { color: var(--ws-muted); font-weight: 500; text-transform: none; letter-spacing: 0; }
.cursor-help { cursor: help; }

/* Native selects styled to the WsInput look (WsInput has no select variant). */
.ws-select {
  width: 100%; padding: 8px 12px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease;
  appearance: auto;
}
.ws-select:focus { border-color: var(--ws-primary); outline: none; }
.num-input {
  width: 100%; padding: 8px 12px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease;
}
.num-input:focus { border-color: var(--ws-primary); outline: none; }
.num-input::placeholder { color: var(--ws-muted); }

.desc-input {
  width: 100%; padding: 8px 12px; resize: vertical;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); line-height: 1.6; font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease;
}
.desc-input:focus { border-color: var(--ws-primary); outline: none; }
.desc-input::placeholder { color: var(--ws-muted); }

/* Pick-list tabs */
.pick-col { display: flex; flex-direction: column; gap: 10px; }
.pick-bar { display: flex; align-items: center; gap: 8px; }
.hint-host { display: inline-flex; align-items: center; gap: 4px; white-space: nowrap; cursor: help; }
.hint-icon { color: var(--ws-muted); }
.pick-search {
  flex: 1; min-width: 0; padding: 6px 10px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease;
}
.pick-search:focus { border-color: var(--ws-primary); outline: none; }
.pick-search::placeholder { color: var(--ws-muted); }
.pick-count { font-size: var(--ws-fs-11); color: var(--ws-muted); white-space: nowrap; }

/* Flex max-height with dvh — no fixed vh heights (small screens clip). */
.pick-list {
  display: flex; flex-direction: column; gap: 2px;
  max-height: min(46dvh, 480px); overflow-y: auto; overflow-x: hidden; padding-right: 4px;
}
.pick-row {
  display: flex; align-items: center; gap: 12px;
  padding: 8px 10px; border-radius: var(--ws-radius-md); cursor: pointer;
  transition: background var(--ws-dur-fast) ease;
}
.pick-row:hover { background: var(--ws-surface-50); }
.pick-text { display: flex; flex-direction: column; min-width: 0; flex: 1; gap: 1px; }
.pick-name-row { display: flex; align-items: center; gap: 6px; min-width: 0; }
.pick-name { font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); line-height: 20px; }
.skills-unavailable {
  margin: 0 0 8px; padding: 6px 8px; border-radius: 6px;
  font-size: var(--ws-fs-12); line-height: 1.4;
  color: var(--ws-ink); background: color-mix(in srgb, var(--ws-danger, #dc2626) 10%, transparent);
  border: 1px solid color-mix(in srgb, var(--ws-danger, #dc2626) 30%, transparent);
}
.orphan-chip { flex: none; color: color-mix(in srgb, var(--ws-ink) 45%, transparent); font-family: var(--ws-font-ui); }
.pick-desc {
  font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 18px;
  display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden;
}

.state-note { padding: 16px 0; text-align: center; font-size: var(--ws-fs-13); color: var(--ws-muted); }


/* Advanced */
.adv-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; }
.adv-switch { justify-self: start; }
.guard-list { max-height: min(30dvh, 360px); }
.guard-row { padding: 8px 10px; border-radius: var(--ws-radius-md); transition: background var(--ws-dur-fast) ease; }
.guard-row:hover { background: var(--ws-surface-50); }
.guard-main { padding: 0; }
.guard-config { margin-top: 8px; margin-left: 32px; display: flex; flex-direction: column; gap: 4px; }

.form-error { margin: 8px 0 0; font-size: var(--ws-fs-12); color: var(--ws-error); }
.footer-spacer { flex: 1; }

@media (max-width: 640px) {
  .adv-grid { grid-template-columns: 1fr; }
}
</style>
