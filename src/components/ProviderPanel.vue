<script setup>
import { ref, computed, onMounted } from 'vue';
import { useRouter } from 'vue-router';
import { invoke } from '@tauri-apps/api/core';
import Switch from './Switch.vue';
import { useToast } from '../ui/toast.js';
import WsPanel from '../panels/WsPanel.vue';
import { WsButton, WsInput, WsIcon } from '../ui/index.js';
import { useChatStore } from '../stores/chat.js';
import { useSessionStore } from '../stores/session.js';
import {
  listProviders,
  upsertProvider,
  deleteProvider,
  testProvider,
} from '../utils/api.js';

const props = defineProps({
  embedded: { type: Boolean, default: false },
});
const open = defineModel('open', { type: Boolean, default: true });
const toast = useToast();
const chat = useChatStore();
const session = useSessionStore();
const router = useRouter();

const PRESETS = [
  { id: 'ollama', label: 'Ollama', baseUrl: 'http://localhost:11434/v1', defaultModel: '', needsKey: false },
  { id: 'lmstudio', label: 'LM Studio', baseUrl: 'http://localhost:1234/v1', defaultModel: '', needsKey: false },
  { id: 'vllm', label: 'vLLM', baseUrl: 'http://localhost:8000/v1', defaultModel: '', needsKey: false },
  { id: 'llamacpp', label: 'llama.cpp', baseUrl: 'http://localhost:8080/v1', defaultModel: '', needsKey: false },
  { id: 'custom', label: 'Custom', baseUrl: '', defaultModel: '', needsKey: true },
];

const loading = ref(false);
const saving = ref(false);
const testing = ref(false);
const signingIn = ref(false);
const ajelixSignedIn = ref(false);
const ajelixEmail = ref('');
const providers = ref([]);

const billingStatusLabel = computed(() => {
  const b = session.billing;
  const raw = b?.billingStatus;
  if (!raw || typeof raw !== 'string') return '';
  const st = raw.toLowerCase();
  const isBankTransfer = String(b?.billingMode || '').toLowerCase() === 'banktransfer';
  const credits = Number(b?.creditBalanceUsd ?? 0);
  const sym = b?.currency === 'USD' ? '$' : '€';
  if (
    b?.accessMode === 'prepaid' ||
    (!isBankTransfer && (st === 'pendingsetup' || st === 'canceled') && credits > 0)
  ) {
    return `Prepaid · ${sym}${credits.toFixed(2)}`;
  }
  const pct = Number(b?.allowanceUsedPct ?? 0);
  if (st === 'trialing' || b?.accessMode === 'trial') {
    return `Trial · ${pct}% used`;
  }
  if (st === 'active' || b?.accessMode === 'plan' || b?.accessMode === 'invoice' || isBankTransfer) {
    const activeSeats = Array.isArray(b?.seats) ? b.seats.filter((s) => Number(s?.count) > 0) : [];
    const maxTier = activeSeats.reduce((m, s) => Math.max(m, Number(s?.tier) || 0), 0);
    const plan =
      maxTier >= 100
        ? 'Max'
        : maxTier >= 50
          ? 'Pro'
          : maxTier > 0
            ? 'Lite'
            : isBankTransfer
              ? 'Enterprise'
              : 'Plan';
    return `${plan} · ${pct}% used`;
  }
  return raw.replace(/_/g, ' ').replace(/\b\w/g, (c) => c.toUpperCase());
});

const editorOpen = ref(false);
const editingId = ref(null);
const formPreset = ref('ollama');
const formName = ref('Ollama');
const formBaseUrl = ref('http://localhost:11434/v1');
const formDefaultModel = ref('');
const formContextWindow = ref('');
const formApiKey = ref('');
const formHasApiKey = ref(false);
const formEnabled = ref(true);
const testStatus = ref(null);

const currentPreset = computed(
  () => PRESETS.find((p) => p.id === formPreset.value) || PRESETS[PRESETS.length - 1],
);

async function load() {
  loading.value = true;
  try {
    const overview = await listProviders();
    ajelixSignedIn.value = !!overview?.ajelixSignedIn;
    ajelixEmail.value = overview?.ajelixEmail || '';
    providers.value = Array.isArray(overview?.providers) ? overview.providers : [];
  } catch {
    providers.value = [];
  } finally {
    loading.value = false;
  }
}

onMounted(load);

function parseContextWindow(raw) {
  const s = String(raw ?? '').trim().replace(/[,\s_]/g, '').toLowerCase();
  if (!s) return null;
  let num = Number(s);
  if (s.endsWith('m')) num = Number(s.slice(0, -1)) * 1_000_000;
  else if (s.endsWith('k')) num = Number(s.slice(0, -1)) * 1_000;
  if (!Number.isFinite(num) || num < 1024) return null;
  return Math.round(num);
}

function formatContextWindow(n) {
  if (!n || n < 1024) return '';
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(n % 1_000_000 === 0 ? 0 : 1)}M ctx`;
  return `${Math.round(n / 1_000)}k ctx`;
}

function openAddForm() {
  editingId.value = null;
  formPreset.value = 'ollama';
  formName.value = 'Ollama';
  formBaseUrl.value = 'http://localhost:11434/v1';
  formDefaultModel.value = '';
  formContextWindow.value = '';
  formApiKey.value = '';
  formHasApiKey.value = false;
  formEnabled.value = true;
  testStatus.value = null;
  editorOpen.value = true;
}

function openEditForm(item) {
  editingId.value = item.id;
  formPreset.value = item.preset || 'custom';
  formName.value = item.name || '';
  formBaseUrl.value = item.baseUrl || '';
  formDefaultModel.value = item.defaultModel || '';
  formContextWindow.value = item.contextWindow ? String(item.contextWindow) : '';
  formApiKey.value = '';
  formHasApiKey.value = !!item.hasApiKey;
  formEnabled.value = item.enabled !== false;
  testStatus.value = null;
  editorOpen.value = true;
}

function closeForm() {
  editorOpen.value = false;
  testStatus.value = null;
}

function applyPreset(id) {
  const prevLabel = currentPreset.value.label;
  formPreset.value = id;
  const p = PRESETS.find((item) => item.id === id);
  if (!p) return;
  if (!editingId.value && (!formName.value.trim() || formName.value.trim() === prevLabel)) {
    formName.value = p.label;
  }
  if (p.baseUrl) formBaseUrl.value = p.baseUrl;
  if (p.defaultModel && !formDefaultModel.value.trim()) formDefaultModel.value = p.defaultModel;
  testStatus.value = null;
}

async function runTest() {
  testing.value = true;
  testStatus.value = null;
  try {
    const res = await testProvider({
      id: editingId.value,
      name: formName.value.trim() || currentPreset.value.label,
      preset: formPreset.value,
      baseUrl: formBaseUrl.value,
      defaultModel: formDefaultModel.value,
      enabled: formEnabled.value,
      apiKey: formApiKey.value.trim() || null,
      clearApiKey: false,
    });
    if (res?.ok) {
      const sample = res.sampleModels?.length ? ` (${res.sampleModels.slice(0, 3).join(', ')})` : '';
      testStatus.value = {
        ok: true,
        message: `Connected · ${res.modelsCount} model${res.modelsCount === 1 ? '' : 's'}${sample}`,
      };
    } else {
      testStatus.value = { ok: false, message: res?.error || 'Connection test failed.' };
    }
  } catch (err) {
    testStatus.value = { ok: false, message: err?.message || 'Connection test failed.' };
  } finally {
    testing.value = false;
  }
}

async function refreshAppState() {
  await load();
  await session.init().catch(() => {});
  await chat.loadModelCatalog?.().catch(() => {});
}

async function saveForm(clearApiKey = false) {
  saving.value = true;
  try {
    await upsertProvider({
      id: editingId.value,
      name: formName.value.trim() || currentPreset.value.label,
      preset: formPreset.value,
      baseUrl: formBaseUrl.value,
      defaultModel: formDefaultModel.value,
      enabled: formEnabled.value,
      apiKey: formApiKey.value.trim() || null,
      clearApiKey,
      contextWindow: parseContextWindow(formContextWindow.value),
    });
    editorOpen.value = false;
    await refreshAppState();
    toast.add({
      severity: 'success',
      summary: editingId.value ? 'Provider updated' : 'Provider added',
      life: 3000,
    });
  } catch (err) {
    toast.add({
      severity: 'error',
      summary: 'Could not save provider',
      detail: err?.message || 'Check the base URL and try again.',
      life: 5000,
    });
  } finally {
    saving.value = false;
  }
}

async function toggleProvider(item, enabled) {
  try {
    await upsertProvider({
      id: item.id,
      name: item.name,
      preset: item.preset,
      baseUrl: item.baseUrl,
      defaultModel: item.defaultModel,
      enabled,
      apiKey: null,
      clearApiKey: false,
      contextWindow: item.contextWindow ?? null,
    });
    await refreshAppState();
  } catch (err) {
    toast.add({
      severity: 'error',
      summary: 'Could not update provider',
      detail: err?.message || 'Try again.',
      life: 4000,
    });
  }
}

async function removeProvider(item) {
  try {
    await deleteProvider(item.id);
    if (editingId.value === item.id) editorOpen.value = false;
    await refreshAppState();
    toast.add({ severity: 'success', summary: `Removed ${item.name}`, life: 3000 });
  } catch (err) {
    toast.add({
      severity: 'error',
      summary: 'Could not remove provider',
      detail: err?.message || 'Try again.',
      life: 4000,
    });
  }
}

async function openConsoleBilling() {
  const url = 'https://console.ajelix.com/Billing';
  try {
    await invoke('open_external_url', { url });
  } catch {
    window.open(url, '_blank', 'noopener');
  }
}

async function signInCloud() {
  if (signingIn.value) return;
  signingIn.value = true;
  try {
    await invoke('auth_sign_in');
    await refreshAppState();
    if (session.status === 'needs_billing') {
      await router.replace('/login');
    }
  } catch (err) {
    toast.add({
      severity: 'error',
      summary: 'Sign-in failed',
      detail: err?.message || String(err || 'Could not start Ajelix Cloud sign-in. Please try again.'),
      life: 5000,
    });
  } finally {
    signingIn.value = false;
  }
}

async function signOutCloud() {
  await session.logout();
  await load();
}
</script>

<template>
  <component :is="props.embedded ? 'div' : WsPanel"
             v-bind="props.embedded
               ? { class: 'prov-embedded' }
               : { open, 'onUpdate:open': (v) => { open = v; }, panelId: 'providers', title: 'Models', noSearch: true, busy: loading || saving || testing, tabLabel: 'Model providers' }">
    <div class="prov-wrap" :class="{ 'prov-wrap--embedded': props.embedded }">
      <!-- Built-in Ajelix Cloud card -->
      <div class="prov-card">
        <div class="prov-card-main">
          <div class="prov-card-title-row">
            <span class="prov-card-title">Ajelix Cloud</span>
            <span class="prov-pill" :class="ajelixSignedIn ? 'is-ok' : ''">
              {{ ajelixSignedIn ? 'Connected' : 'Not signed in' }}
            </span>
            <span v-if="ajelixSignedIn && billingStatusLabel" class="prov-pill">
              {{ billingStatusLabel }}
            </span>
          </div>
          <div class="prov-card-sub">
            {{ ajelixSignedIn ? (ajelixEmail || 'Signed in with Ajelix account') : 'Hosted models, web search, and voice dictation.' }}
          </div>
        </div>
        <div v-if="ajelixSignedIn" class="prov-card-actions">
          <WsButton variant="secondary" size="sm" @click="openConsoleBilling">Manage billing</WsButton>
          <WsButton variant="ghost" size="sm" @click="signOutCloud">Sign out</WsButton>
        </div>
        <WsButton v-else variant="secondary" size="sm" :disabled="signingIn" @click="signInCloud">
          {{ signingIn ? 'Opening browser…' : 'Sign in' }}
        </WsButton>
      </div>

      <!-- Custom / local providers header -->
      <div class="prov-head">
        <span class="prov-label">Custom &amp; local providers</span>
        <WsButton v-if="!editorOpen" variant="secondary" size="sm" @click="openAddForm">
          <WsIcon name="plus" :size="13" />
          Add provider
        </WsButton>
      </div>

      <!-- Inline add / edit form -->
      <div v-if="editorOpen" class="prov-form">
        <div class="prov-section">
          <div class="prov-label">Preset</div>
          <div class="prov-presets">
            <button v-for="p in PRESETS" :key="p.id" type="button"
                    class="prov-chip" :class="{ 'is-active': formPreset === p.id }"
                    @click="applyPreset(p.id)">
              {{ p.label }}
            </button>
          </div>
        </div>

        <div class="prov-grid">
          <div class="prov-section">
            <label class="prov-label" for="prov-name">Name</label>
            <WsInput id="prov-name" v-model="formName" placeholder="e.g. My vLLM" />
          </div>
          <div class="prov-section">
            <label class="prov-label" for="prov-model">Default model (optional)</label>
            <WsInput id="prov-model" v-model="formDefaultModel" placeholder="e.g. qwen3 or llama3.2" />
          </div>
        </div>

        <div class="prov-section">
          <label class="prov-label" for="prov-url">Base URL</label>
          <WsInput id="prov-url" v-model="formBaseUrl" placeholder="http://localhost:8000/v1" />
        </div>

        <div class="prov-grid">
          <div class="prov-section">
            <label class="prov-label" for="prov-key">
              API key {{ currentPreset.needsKey ? '' : '(optional)' }}
            </label>
            <WsInput id="prov-key" v-model="formApiKey" type="password"
                     :placeholder="formHasApiKey ? 'API key saved (leave blank to keep)' : 'Paste API key'" />
          </div>
          <div class="prov-section">
            <label class="prov-label" for="prov-ctx">Context window (optional)</label>
            <WsInput id="prov-ctx" v-model="formContextWindow" placeholder="Auto (e.g. 128k or 1M)" />
          </div>
        </div>

        <div v-if="testStatus" class="prov-status" :class="testStatus.ok ? 'is-ok' : 'is-err'">
          {{ testStatus.message }}
        </div>

        <div class="prov-actions">
          <WsButton variant="ghost" size="sm" :disabled="saving" @click="closeForm">Cancel</WsButton>
          <WsButton v-if="formHasApiKey" variant="ghost" size="sm" :disabled="saving" @click="saveForm(true)">Clear key</WsButton>
          <span class="prov-spacer"></span>
          <WsButton variant="secondary" size="sm" :disabled="testing || !formBaseUrl.trim()" @click="runTest">
            {{ testing ? 'Testing…' : 'Test' }}
          </WsButton>
          <WsButton variant="primary" size="sm" :disabled="saving || !formBaseUrl.trim()" @click="saveForm(false)">
            {{ saving ? 'Saving…' : 'Save' }}
          </WsButton>
        </div>
      </div>

      <!-- Provider list -->
      <div v-if="providers.length" class="prov-list">
        <div v-for="item in providers" :key="item.id" class="prov-card" :class="{ 'is-off': !item.enabled }">
          <div class="prov-card-main">
            <div class="prov-card-title-row">
              <span class="prov-card-title">{{ item.name }}</span>
              <span v-if="item.hasApiKey" class="prov-pill">Key saved</span>
              <span v-if="item.contextWindow" class="prov-pill">{{ formatContextWindow(item.contextWindow) }}</span>
            </div>
            <div class="prov-card-sub prov-mono">{{ item.baseUrl }}</div>
          </div>
          <div class="prov-card-actions">
            <Switch :model-value="item.enabled" :aria-label="`Enable ${item.name}`"
                    @update:model-value="(v) => toggleProvider(item, v)" />
            <WsButton variant="ghost" size="sm" @click="openEditForm(item)">Edit</WsButton>
            <WsButton variant="ghost" size="sm" @click="removeProvider(item)">Remove</WsButton>
          </div>
        </div>
      </div>
      <p v-else-if="!editorOpen" class="prov-empty">
        No custom providers yet. Add Ollama, LM Studio, vLLM, llama.cpp, or any OpenAI-compatible endpoint to use its models in chats and agents.
      </p>
    </div>
  </component>
</template>

<style scoped>
.prov-embedded { display: flex; flex-direction: column; }
.prov-wrap { display: flex; flex-direction: column; gap: 12px; padding: 12px; }
.prov-wrap--embedded { padding: 0; }
.prov-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin-top: 4px; }
.prov-section { display: flex; flex-direction: column; gap: 6px; }
.prov-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
.prov-label { font-size: 11px; font-weight: 600; color: var(--ws-ink-muted); letter-spacing: 0.02em; }
.prov-list { display: flex; flex-direction: column; gap: 8px; }

.prov-card {
  display: flex; align-items: center; justify-content: space-between; gap: 12px;
  padding: 12px 14px; border-radius: var(--ws-r-md);
  border: 1px solid var(--ws-hairline); background: var(--ws-surface-1);
}
.prov-card.is-off { opacity: 0.6; }
.prov-card-main { min-width: 0; flex: 1; display: flex; flex-direction: column; gap: 2px; }
.prov-card-title-row { display: flex; align-items: center; gap: 8px; min-width: 0; }
.prov-card-title { font-size: 13px; font-weight: 600; color: var(--ws-ink); }
.prov-card-sub { font-size: 12px; color: var(--ws-ink-muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.prov-mono { font-family: var(--ws-font-mono, monospace); font-size: 11px; }
.prov-card-actions { display: flex; align-items: center; gap: 6px; flex-shrink: 0; }

.prov-pill {
  font-size: 11px; font-weight: 500; padding: 1px 7px; border-radius: 999px;
  border: 1px solid var(--ws-hairline); color: var(--ws-ink-muted); background: var(--ws-surface-2);
}
.prov-pill.is-ok {
  border-color: var(--ws-ok-border, rgba(22, 163, 74, 0.35));
  color: var(--ws-ok, #15803d);
  background: var(--ws-ok-soft, rgba(22, 163, 74, 0.1));
}
:global(.app-dark) .prov-pill.is-ok {
  color: #4ade80;
  border-color: rgba(74, 222, 128, 0.3);
  background: rgba(74, 222, 128, 0.12);
}

.prov-form {
  display: flex; flex-direction: column; gap: 12px; padding: 14px;
  border-radius: var(--ws-r-md); border: 1px solid var(--ws-hairline); background: var(--ws-surface-1);
}
.prov-presets { display: flex; flex-wrap: wrap; gap: 6px; }
.prov-chip {
  padding: 4px 10px; border-radius: 999px; font-size: 12px; font-weight: 500;
  border: 1px solid var(--ws-hairline); background: var(--ws-surface-2);
  color: var(--ws-ink-muted); cursor: pointer;
}
.prov-chip.is-active {
  border-color: var(--ws-brand); background: var(--ws-brand-soft); color: var(--ws-brand);
}
.prov-status { font-size: 12px; padding: 8px 10px; border-radius: var(--ws-r-sm); line-height: 1.4; }
.prov-status.is-ok { background: rgba(22, 163, 74, 0.12); color: #15803d; }
.prov-status.is-err { background: rgba(220, 38, 38, 0.12); color: #b91c1c; }
:global(.app-dark) .prov-status.is-ok { background: rgba(74, 222, 128, 0.14); color: #4ade80; }
:global(.app-dark) .prov-status.is-err { background: rgba(248, 113, 113, 0.14); color: #f87171; }
.prov-actions { display: flex; align-items: center; gap: 8px; }
.prov-spacer { flex: 1; }
.prov-empty { font-size: 12px; color: var(--ws-ink-muted); line-height: 1.5; margin: 0; }
</style>
