<!--
  AgentsPanel — custom agent definition manager for the right dock. Rebuilt
  on the Ws design system: WsPanel frame + row anatomy; ALL data logic
  preserved (usePanelFeed lifecycle, template gallery → staged editor).
  Backend contract (BFF-proxied /api → /cloud/v1/agent-definitions):
  GET    /api/agent-definitions/me          → AgentDefinitionView[] (workspace + Casbin filtered)
  DELETE /api/agent-definitions/{key}       → remove (204 | 404)
  POST   /api/agent-definitions/{key}/clone {newKey, newName?} → copy (409 = key taken)
  Create/Edit live in AgentEditorDialog. Every mutation broadcasts
  'aj:agents-changed' so the header picker reloads (chat.loadAgents()).
-->
<script setup>
import { ref, computed } from 'vue';
import { useToast } from 'primevue/usetoast';
import { useChatStore } from '../stores/chat.js';
import { api } from '../utils/api.js';
import { usePanelFeed } from '../composables/usePanelFeed.js';
import { WsChip, WsDialog, WsIcon, WsIconButton } from '../ui/index.js';
import WsPanel from '../panels/WsPanel.vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';
import AgentEditorDialog from './AgentEditorDialog.vue';

const open = defineModel('open', { type: Boolean, default: true });
// Panel contract: the shell forwards @preview/@editai to every dock panel
// (dynamic <component> drops unbound events). Only FilePanel emits them today;
// declaring here keeps the listeners out of fallthrough attrs (Vue warn).
const emit = defineEmits(['preview', 'editai']);

const toast = useToast();
const chat = useChatStore();

const agents = ref([]);       // AgentDefinitionView[]
const official = ref([]);     // [{key, displayName, description, baseEngine, model, …}] — Provided by Ajelix
const query = ref('');
const busy = ref('');         // row action in flight (key)

const editorOpen = ref(false);
const editorAgent = ref(null);  // null = create


const filteredRows = computed(() => {
  const q = query.value.trim().toLowerCase();
  const f = (a) => !q ||
    (a.displayName || a.key).toLowerCase().includes(q) ||
    (a.description || '').toLowerCase().includes(q) ||
    (a.model || '').toLowerCase().includes(q);
  return agents.value.filter(f);
});
// Gallery = ALL official templates, ALWAYS. The have-filter made "+" behave
// unpredictably (with one template, the gallery vanished after the first
// copy — you saw it once, then never). Clicking a card you already own 409s
// → the handler opens YOUR copy in the editor. No chip, no filter.
const galleryRows = computed(() => official.value);

// Data lifecycle via usePanelFeed: open-load, 30s TTL, event-driven forced
// reload (aj:agents-changed — own saves + other components), cross-tab
// visibility refetch. One implementation for the whole panel family.
const feed = usePanelFeed({
  open,
  eventName: 'aj:agents-changed',
  ttlMs: 30_000,
  errorMessage: 'Could not load agents',
  fetch: async () => {
    const rows = await api('/api/agent-definitions/me');
    agents.value = Array.isArray(rows) ? rows : [];
    try {
      const off = await api('/api/agent-definitions/official');
      official.value = Array.isArray(off) ? off : [];
    } catch { official.value = []; }   // catalog unavailable → gallery skips to blank editor
    return rows;
  },
});
const loading = feed.loading;
const error = feed.error;
const load = feed.load;

const galleryOpen = ref(false);
function openCreate() {
  // Templates surface HERE — at the moment of creation — not as a permanent
  // catalog section. No templates (or all already copied) → straight to a
  // blank agent.
  if (galleryRows.value.length) galleryOpen.value = true;
  else { editorAgent.value = null; editorOpen.value = true; }
}
function openEdit(a) {
  editorAgent.value = a;
  editorOpen.value = true;
}
defineExpose({ openCreate });

function rowTitle(a) {
  const parts = [a.displayName || a.key];
  if (a.description) parts.push(a.description);
  return parts.join(' — ');
}

function switchToAgent(a) {
  if (chat.isStreaming) {
    toast.add({ severity: 'info', summary: 'Chat is busy', detail: 'Wait for the current run to finish before switching agents.', life: 3000 });
    return;
  }
  chat.switchAgent(a);
  toast.add({ severity: 'success', summary: `${a.displayName || a.key} is now active`, detail: 'This chat now runs on the selected agent', life: 3000 });
}

// Template → CREATE-mode editor: stage everything locally, commit on Save.
// The old flow POSTed /official/{key}/use on card click (copy landed even
// when you cancelled; a same-key agent got silently reused via 409). Now
// the card just seeds the editor — Save PUTs a NEW agent with a key derived
// from the (editable) name, exactly like create-from-scratch.
function startFromTemplate(o) {
  galleryOpen.value = false;
  editorAgent.value = {
    // Full template shape — reset() reads these fields.
    key: null,
    displayName: `${o.displayName || o.key}`,
    description: o.description || '',
    model: o.model || '',
    enabled: true,
    systemPromptAppend: o.systemPromptAppend || '',
    promptMode: o.promptMode === 'custom' ? 'custom' : 'append',
    temperature: o.temperature ?? null,
    topP: o.topP ?? null,
    maxOutputTokens: o.maxOutputTokens ?? null,
    maxContextTokens: o.maxContextTokens ?? null,
    reasoningEffort: o.reasoningEffort || '',
    backgroundCompletion: false,
    tools: Array.isArray(o.tools) ? o.tools : [],
    guardrails: Array.isArray(o.guardrails) ? o.guardrails : [],
    // Not carried by the public projection — reset() tolerates undefined.
    guardrailConfigJson: null,
  };
  editorOpen.value = true;
}

</script>

<template>
  <WsPanel v-model:open="open" panel-id="agents" title="Agents" :count="agents.length || null"
           :busy="loading" :error="error" @retry="load" :width="272">
    <template #search>
      <input v-model="query" type="text" placeholder="Search agents" aria-label="Search agents"
             class="panel-search" />
    </template>
    <template #actions>
      <WsIconButton icon="plus" label="Add agent" @click="openCreate" />
    </template>

    <WsPanelEmpty v-if="query && !filteredRows.length" icon="search" label="No matches"
                  hint="No agents match your search." />
    <WsPanelEmpty v-else-if="!filteredRows.length" icon="users" label="No agents yet"
                  hint="Build focused assistants — their own model, tools and instructions."
                  cta-label="Create agent" cta-variant="primary" @cta="openCreate" />
    <template v-else>
      <!-- Your agents — click the ROW to select it for this chat. The selected
           state IS the row: tint + primary icon + Active chip. Manage (edit)
           lives behind the quiet pencil on hover. No Switch: it mirrored the
           same fact as the row state and read as enabled/disabled. -->
      <div class="section-label">Your agents</div>
      <ul class="rows">
        <li v-for="a in filteredRows" :key="a.key" class="row-item">
          <div class="row-main" :class="{ active: a.key === chat.activeAgent }" role="button" tabindex="0"
               :aria-label="`Select agent ${a.displayName || a.key}`"
               :aria-current="a.key === chat.activeAgent ? 'true' : undefined"
               :title="rowTitle(a)"
               @click="switchToAgent(a)" @keydown.enter="switchToAgent(a)" @keydown.space.prevent="switchToAgent(a)">
            <span class="row-leading">
              <WsIcon name="users" :size="14" :class="a.key === chat.activeAgent ? 'led-on' : 'led-off'" />
            </span>
            <span class="row-body">
              <span class="row-title-row">
                <span class="row-title ws-truncate">{{ a.displayName || a.key }}</span>
                <WsChip v-if="a.key === chat.activeAgent" title="Active in this chat" class="state-chip state-on">Active</WsChip>
                <WsChip v-if="a.enabled === false" title="Disabled — cannot run" class="state-chip state-off">Disabled</WsChip>
              </span>
              <span v-if="a.description" class="row-desc ws-truncate" :title="a.description">{{ a.description }}</span>
              <!-- Owner: editing is restricted to the creator (and workspace
                   admins), so a colleague's row must say WHOSE it is — otherwise
                   it looks editable and the refusal arrives as a surprise. -->
              <span v-if="a.ownerName || a.ownerEmail" class="row-desc ws-truncate"
                    :title="a.ownerEmail || a.ownerName">
                by {{ a.ownerName || a.ownerEmail }}
              </span>
            </span>
            <!-- Edit: quiet pencil on hover (management is one click away,
                 not the row's primary action). Only on agents this user owns:
                 the server refuses the rest, so offering it would be a lie. -->
            <WsIconButton v-if="a.canEdit !== false" icon="pencil" label="Edit agent" small
                          class="row-act act-reveal" :disabled="busy === a.key"
                          @click.stop="openEdit(a)" />
          </div>
        </li>
      </ul>
    </template>
  </WsPanel>

  <!-- New agent: template gallery — official agents as CARDS (clone into
       your agents, fully editable). "Start from scratch" is always the
       quiet default. This is where "Provided by Ajelix" lives now: at the
       moment of creation, not as a permanent panel section. -->
  <WsDialog :open="galleryOpen" width="640px" @close="galleryOpen = false">
    <template #title>
      <span>New agent</span>
      <span class="dialog-sub">Start from a template or from scratch</span>
    </template>
    <div class="dlg-col">
      <div class="card-grid">
        <button v-for="o in galleryRows" :key="o.key" type="button"
                class="card"
                @click="startFromTemplate(o)">
          <span class="card-head">
            <WsIcon name="users" :size="14" :class="agents.some(a => a.key === o.key) ? 'led-off' : 'led-on'" />
            <span class="card-name ws-truncate">{{ o.displayName || o.key }}</span>
          </span>
          <span class="card-desc">{{ o.description || 'Pre-built agent — fully editable after you add it.' }}</span>
          <span v-if="o.model" class="card-model">{{ o.model }}</span>
        </button>
      </div>
      <button type="button" class="src-card" @click="galleryOpen = false; editorAgent = null; editorOpen = true">
        <WsIcon name="plus" :size="14" />
        Start from scratch
      </button>
    </div>
  </WsDialog>

  <!-- Create / edit — AgentEditorDialog owns the form; 'saved' broadcasts too -->
  <AgentEditorDialog v-model:open="editorOpen" :agent="editorAgent" :existing-keys="agents.map(a => a.key)" />

</template>

<style scoped>
/* Rows: WsRow anatomy inlined (multi-line rows), token measures. */
.section-label {
  padding: 10px 16px 4px;
  font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-muted);
  text-transform: uppercase; letter-spacing: .05em;
}
.rows { list-style: none; margin: 0; padding: 2px 8px 12px; display: flex; flex-direction: column; gap: 2px; }
.row-item { border-radius: var(--ws-radius-md); }
.row-main {
  display: flex; align-items: flex-start; gap: 10px;
  min-height: 38px; padding: 6px 8px;
  border-radius: var(--ws-radius-md); cursor: pointer;
  color: var(--ws-muted); text-align: left; width: 100%;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.row-main:hover, .row-main:focus-visible { background: var(--ws-surface-50); color: var(--ws-ink); }
.row-main.active, .row-main.active:hover { background: color-mix(in srgb, var(--ws-primary-light) 55%, transparent); }
.row-main:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; }
.row-leading { flex: none; padding-top: 2px; display: inline-grid; place-items: center; }
.led-on { color: var(--ws-primary); }
.led-off { color: var(--ws-muted); }
.row-body { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 1px; }
.row-title-row { display: flex; align-items: center; gap: 6px; min-width: 0; }
.row-title { font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); min-width: 0; }
.state-chip { flex: none; font-family: var(--ws-font-ui); }
.state-on { color: var(--ws-primary); background: color-mix(in srgb, var(--ws-primary-light) 70%, transparent); }
.state-off { color: var(--ws-muted); background: var(--ws-surface-100); }
.row-desc { font-size: var(--ws-fs-12); color: var(--ws-muted); }
.row-act { flex: none; }
@media (hover: hover) {
  .act-reveal { opacity: 0; }
  .row-item:hover .act-reveal, .row-item:focus-within .act-reveal { opacity: 1; }
}

.panel-search {
  width: 100%; background: none; border: 0; outline: none;
  font-size: var(--ws-fs-13); color: var(--ws-ink);
  font-family: var(--ws-font-ui);
}
.panel-search::placeholder { color: var(--ws-muted); }

.dlg-col { display: flex; flex-direction: column; gap: 14px; }
.card-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
.card {
  display: flex; flex-direction: column; align-items: flex-start; gap: 4px;
  padding: 12px; text-align: left; cursor: pointer;
  background: none; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
  font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.card:hover { border-color: var(--ws-primary); background: color-mix(in srgb, var(--ws-primary-light) 30%, transparent); }
.card:active { transform: scale(.985); }
.card:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 2px; }
.card-head { display: flex; align-items: center; gap: 8px; width: 100%; min-width: 0; }
.card-name { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); }
.card-desc {
  font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 18px;
  display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden;
}
.card-model { font-size: var(--ws-fs-11); color: var(--ws-muted); font-family: var(--ws-font-mono); }
.src-card {
  display: flex; align-items: center; justify-content: center; gap: 8px;
  height: 40px; cursor: pointer; color: var(--ws-muted);
  background: none; border: 1px dashed var(--ws-border); border-radius: var(--ws-radius-lg);
  font-size: var(--ws-fs-13); font-weight: 500; font-family: var(--ws-font-ui);
  transition: color var(--ws-dur-fast) ease, border-color var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.src-card:hover { color: var(--ws-ink); border-color: var(--ws-muted); }
.src-card:active { transform: scale(.985); }
.src-card:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 2px; }
.dialog-sub { display: block; margin-top: 1px; font-size: var(--ws-fs-11); font-weight: 400; color: var(--ws-muted); }
</style>
