<script setup>
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { useRouter } from 'vue-router';
import { invoke } from '@tauri-apps/api/core';
import { useSessionStore } from '../stores/session.js';
import { saveProviderConfig, testProviderConfig } from '../utils/api.js';
import { WsIcon } from '../ui/index.js';
import logoLight from '../assets/ajelixcode-logo-light-bg@2x.png';
import logoDark from '../assets/ajelixcode-logo-dark-bg@2x.png';
import ajelixMark from '../assets/ajelix-logo-icon.png';

const PRESETS = [
  { id: 'ollama', label: 'Ollama', baseUrl: 'http://localhost:11434/v1', defaultModel: '', needsKey: false },
  { id: 'lmstudio', label: 'LM Studio', baseUrl: 'http://localhost:1234/v1', defaultModel: '', needsKey: false },
  { id: 'vllm', label: 'vLLM', baseUrl: 'http://localhost:8000/v1', defaultModel: '', needsKey: false },
  { id: 'llamacpp', label: 'llama.cpp', baseUrl: 'http://localhost:8080/v1', defaultModel: '', needsKey: false },
  { id: 'openrouter', label: 'OpenRouter', baseUrl: 'https://openrouter.ai/api/v1', defaultModel: '', needsKey: true },
  { id: 'custom', label: 'Custom', baseUrl: '', defaultModel: '', needsKey: true },
];

const session = useSessionStore();
const router = useRouter();

const localOpen = ref(false);
const bypassOutage = ref(false);
const retrying = ref(false);
const signingIn = ref(false);
const saving = ref(false);
const testing = ref(false);
const errorMessage = ref('');
const testStatus = ref(null);

const preset = ref('ollama');
const baseUrl = ref('http://localhost:11434/v1');
const defaultModel = ref('');
const apiKey = ref('');

const currentPreset = computed(
  () => PRESETS.find((p) => p.id === preset.value) || PRESETS[PRESETS.length - 1],
);
const showOutageCard = computed(() => session.status === 'error' && !bypassOutage.value);
const showTrialGate = computed(() => session.status === 'needs_billing' && !bypassOutage.value);
const isCanceledGate = computed(() => session.billingStatus === 'canceled');
const isPastDueGate = computed(() => session.billingStatus === 'pastdue');
const isNonAdminBillingGate = computed(() => showTrialGate.value && session.billing?.canManageBilling === false);
const isLocalUrl = computed(() => {
  const raw = baseUrl.value.trim();
  if (!raw) return false;
  try {
    const u = new URL(raw);
    const h = u.hostname.toLowerCase();
    if (h === 'localhost' || h === '::1' || h === '[::1]' || h.endsWith('.local') || h.endsWith('.lan') || h.endsWith('.internal') || !h.includes('.')) return true;
    if (/^127\./.test(h) || /^10\./.test(h) || /^192\.168\./.test(h) || /^169\.254\./.test(h)) return true;
    const m172 = /^172\.(\d+)\./.exec(h);
    if (m172 && Number(m172[1]) >= 16 && Number(m172[1]) <= 31) return true;
    const m100 = /^100\.(\d+)\./.exec(h);
    if (m100 && Number(m100[1]) >= 64 && Number(m100[1]) <= 127) return true;
    return false;
  } catch {
    return false;
  }
});
const missingRequiredKey = computed(() => {
  if (!currentPreset.value.needsKey) return false;
  if (preset.value === 'custom' && isLocalUrl.value) return false;
  return !apiKey.value.trim();
});

const openedTrialSetup = ref(false);

async function openTrialSetup() {
  openedTrialSetup.value = true;
  errorMessage.value = '';
  const url = isCanceledGate.value
    ? 'https://console.ajelix.com/Billing?reactivate=1&from=desktop'
    : isPastDueGate.value
      ? 'https://console.ajelix.com/Billing?from=desktop'
      : 'https://console.ajelix.com/?startTrial=1&from=desktop';
  try {
    await invoke('open_external_url', { url });
  } catch {
    window.open(url, '_blank', 'noopener');
  }
}

function toggleLocal() {
  localOpen.value = !localOpen.value;
  errorMessage.value = '';
}

function switchToLocal() {
  bypassOutage.value = true;
  localOpen.value = true;
  errorMessage.value = '';
}

function applyPreset(id) {
  preset.value = id;
  const p = PRESETS.find((item) => item.id === id);
  if (!p) return;
  if (p.baseUrl) baseUrl.value = p.baseUrl;
  else baseUrl.value = '';
  if (p.defaultModel) defaultModel.value = p.defaultModel;
  else defaultModel.value = '';
  testStatus.value = null;
  errorMessage.value = '';
}

async function checkAgain(silent = false) {
  if (retrying.value) return;
  retrying.value = true;
  if (!silent) errorMessage.value = '';
  try {
    const ok = await session.retry();
    if (ok) {
      await router.replace('/');
    } else if (!silent && session.status === 'needs_billing') {
      errorMessage.value = isNonAdminBillingGate.value
        ? "Your workspace isn't active yet — ask your organization admin to finish setup, then check again."
        : "Your trial isn't active yet — finish setup in the browser, then try again.";
    }
  } finally {
    retrying.value = false;
  }
}

function handleWindowFocus() {
  // Auto-continue as soon as the user finishes trial setup in the browser and switches back.
  if (showTrialGate.value && (openedTrialSetup.value || isNonAdminBillingGate.value)) {
    void checkAgain(true);
  }
}

async function signInWithCloud() {
  if (signingIn.value) return;
  signingIn.value = true;
  errorMessage.value = '';
  try {
    await invoke('auth_sign_in');
    const ok = await session.retry();
    if (ok) {
      await router.replace('/');
    } else if (session.status !== 'needs_billing') {
      errorMessage.value = 'Sign-in did not complete. Please try again.';
    }
  } catch (err) {
    errorMessage.value = err?.message || String(err || 'Could not start Ajelix Cloud sign-in.');
  } finally {
    signingIn.value = false;
  }
}

async function testEndpoint() {
  if (missingRequiredKey.value) {
    testStatus.value = { tone: 'err', message: 'An API key is required for this provider.' };
    return;
  }
  testing.value = true;
  testStatus.value = null;
  errorMessage.value = '';
  try {
    const res = await testProviderConfig({
      enabled: true,
      preset: preset.value,
      baseUrl: baseUrl.value,
      defaultModel: defaultModel.value,
      apiKey: apiKey.value.trim() || null,
      clearApiKey: false,
    });
    if (res.ok) {
      if (!res.modelsCount) {
        testStatus.value = {
          tone: 'warn',
          message: 'Connected, but no models found — pull a model first (e.g. ollama pull ...)',
        };
      } else {
        const sample = res.sampleModels?.length ? ` (${res.sampleModels.slice(0, 3).join(', ')})` : '';
        testStatus.value = {
          tone: 'ok',
          message: `Connected · ${res.modelsCount} model${res.modelsCount === 1 ? '' : 's'}${sample}`,
        };
      }
    } else {
      testStatus.value = { tone: 'err', message: res.error || 'Connection test failed.' };
    }
  } catch (err) {
    testStatus.value = { tone: 'err', message: err?.message || 'Connection test failed.' };
  } finally {
    testing.value = false;
  }
}

async function saveAndContinue() {
  if (missingRequiredKey.value) {
    errorMessage.value = 'An API key is required for this provider.';
    return;
  }
  saving.value = true;
  errorMessage.value = '';
  try {
    await saveProviderConfig({
      enabled: true,
      preset: preset.value,
      baseUrl: baseUrl.value,
      defaultModel: defaultModel.value,
      apiKey: apiKey.value.trim() || null,
      clearApiKey: false,
    });
    const ok = await session.retry();
    if (ok) await router.replace('/');
    else errorMessage.value = 'Provider saved, but session initialization failed. Try again.';
  } catch (err) {
    errorMessage.value = err?.message || String(err || 'Could not save provider settings.');
  } finally {
    saving.value = false;
  }
}

onMounted(async () => {
  window.addEventListener('focus', handleWindowFocus);
  if (session.status === 'authed') await router.replace('/');
});

onBeforeUnmount(() => {
  window.removeEventListener('focus', handleWindowFocus);
});
</script>

<template>
  <main class="login-shell">
    <div class="login-stack">
      <div class="login-logo-wrap">
        <img :src="logoLight" alt="AjelixCode" class="login-logo login-logo--light" />
        <img :src="logoDark" alt="AjelixCode" class="login-logo login-logo--dark" />
      </div>

      <!-- Transient cloud outage fallback -->
      <section v-if="showOutageCard" class="login-outage" role="alert">
        <div class="login-outage-title">Can't reach Ajelix Cloud</div>
        <p class="login-outage-copy">Check your connection and retry, or connect a local model server.</p>
        <div class="login-actions">
          <button type="button" class="login-btn login-btn--primary" :disabled="retrying" @click="checkAgain">
            {{ retrying ? 'Checking…' : 'Try again' }}
          </button>
          <button type="button" class="login-btn login-btn--secondary" @click="switchToLocal">
            Use local server
          </button>
        </div>
      </section>

      <!-- Billing gate for Ajelix Cloud accounts (pending setup, canceled, or past due) -->
      <section v-else-if="showTrialGate" class="login-outage" role="status">
        <template v-if="isNonAdminBillingGate">
          <div class="login-outage-title">
            {{ isCanceledGate ? 'Subscription ended' : isPastDueGate ? 'Payment past due' : 'Waiting for workspace activation' }}
          </div>
          <p class="login-outage-copy">
            {{ isCanceledGate
              ? 'Your subscription has ended. Ask your organization admin to reactivate billing.'
              : isPastDueGate
                ? 'Your organization has a past-due payment. Ask your admin to update billing.'
                : 'Ask your organization admin to start the trial or activate billing.' }}
          </p>
          <p v-if="errorMessage" class="login-error login-error--left" role="alert">{{ errorMessage }}</p>
          <div class="login-sublinks">
            <button type="button" class="login-link" :disabled="retrying" @click="checkAgain(false)">
              {{ retrying ? 'Checking…' : 'Check again' }}
            </button>
            <span class="login-dot" aria-hidden="true">·</span>
            <button type="button" class="login-link" @click="switchToLocal">Use local server</button>
            <span class="login-dot" aria-hidden="true">·</span>
            <button type="button" class="login-link" @click="session.logout">Sign out</button>
          </div>
        </template>
        <template v-else>
          <div class="login-outage-title">
            {{ isCanceledGate ? 'Your subscription has ended' : isPastDueGate ? 'Payment past due' : 'Start your 7-day free trial' }}
          </div>
          <p class="login-outage-copy">
            {{ isCanceledGate
              ? 'Reactivate your Ajelix Cloud plan to keep using hosted models and tools.'
              : isPastDueGate
                ? 'Update your payment method in Console to restore Ajelix Cloud access.'
                : 'Finish quick setup in your browser to unlock all AI models and tools.' }}
          </p>
          <p v-if="errorMessage" class="login-error login-error--left" role="alert">{{ errorMessage }}</p>
          <div class="login-stack-actions">
            <button type="button" class="login-btn login-btn--primary login-btn--full" @click="openTrialSetup">
              <span>
                {{ isCanceledGate
                  ? 'Reactivate plan'
                  : isPastDueGate
                    ? 'Update payment'
                    : (openedTrialSetup ? 'Open setup in browser' : 'Start 7-day free trial') }}
              </span>
              <WsIcon name="arrow-right" :size="15" />
            </button>
            <button
              v-if="openedTrialSetup"
              type="button"
              class="login-btn login-btn--secondary login-btn--full"
              :disabled="retrying"
              @click="checkAgain(false)"
            >
              {{ retrying ? 'Checking…' : "I've finished setup — continue" }}
            </button>
          </div>
          <div class="login-sublinks">
            <button v-if="!openedTrialSetup" type="button" class="login-link" :disabled="retrying" @click="checkAgain(false)">
              {{ retrying ? 'Checking…' : 'Already activated?' }}
            </button>
            <span v-if="!openedTrialSetup" class="login-dot" aria-hidden="true">·</span>
            <button type="button" class="login-link" @click="switchToLocal">Use own server</button>
            <span class="login-dot" aria-hidden="true">·</span>
            <button type="button" class="login-link" @click="session.logout">Sign out</button>
          </div>
        </template>
      </section>

      <!-- Calm 2-option launcher -->
      <div v-else class="login-choices">
        <!-- Direct 1-click Ajelix Cloud sign-in -->
        <div class="choice-card">
          <button type="button" class="choice-trigger" :disabled="signingIn" @click="signInWithCloud">
            <span class="choice-icon" aria-hidden="true">
              <img :src="ajelixMark" alt="" class="choice-mark" />
            </span>
            <span class="choice-text">
              <span class="choice-title">
                {{ signingIn ? 'Opening browser…' : 'Continue with Ajelix Cloud' }}
              </span>
              <span class="choice-sub">Private cloud, zero setup. All models and tools ready immediately.</span>
            </span>
            <WsIcon name="arrow-right" :size="16" class="choice-arrow" />
          </button>
        </div>

        <!-- Expandable local / custom model server -->
        <div class="choice-card" :class="{ 'is-open': localOpen }">
          <button type="button" class="choice-trigger" :aria-expanded="String(localOpen)" @click="toggleLocal">
            <span class="choice-icon" aria-hidden="true">
              <WsIcon name="server" :size="17" />
            </span>
            <span class="choice-text">
              <span class="choice-title">Connect your own server</span>
              <span class="choice-sub">Run local or self-hosted models on your hardware</span>
            </span>
            <WsIcon name="chevron-down" :size="16" class="choice-arrow choice-chev" />
          </button>

          <div class="choice-drawer">
            <div class="choice-drawer-inner">
              <div class="choice-drawer-body">
                <div class="login-presets">
                  <button v-for="p in PRESETS" :key="p.id" type="button"
                          class="login-chip" :class="{ active: preset === p.id }"
                          @click="applyPreset(p.id)">
                    {{ p.label }}
                  </button>
                </div>

                <div class="login-field">
                  <label class="login-label" for="login-url">Endpoint URL</label>
                  <input id="login-url" v-model="baseUrl" type="url" class="login-input"
                         placeholder="http://localhost:11434/v1" />
                </div>

                <div class="login-field">
                  <div class="login-label-row">
                    <label class="login-label" for="login-model">Default model</label>
                    <span class="login-hint">Optional</span>
                  </div>
                  <input id="login-model" v-model="defaultModel" type="text" class="login-input"
                         placeholder="e.g. qwen3 or llama3.2" />
                </div>

                <div class="login-field">
                  <div class="login-label-row">
                    <label class="login-label" for="login-key">API key</label>
                    <span class="login-hint">{{ currentPreset.needsKey ? 'Required' : 'Optional for localhost' }}</span>
                  </div>
                  <input id="login-key" v-model="apiKey" type="password" class="login-input"
                         placeholder="Stored securely on this device" />
                </div>

                <div v-if="testStatus" class="login-status" :class="`is-${testStatus.tone}`">
                  {{ testStatus.message }}
                </div>

                <div class="login-actions">
                  <button type="button" class="login-btn login-btn--secondary"
                          :disabled="testing || !baseUrl.trim() || missingRequiredKey" @click="testEndpoint">
                    {{ testing ? 'Testing…' : 'Test' }}
                  </button>
                  <button type="button" class="login-btn login-btn--primary"
                          :disabled="saving || !baseUrl.trim() || missingRequiredKey" @click="saveAndContinue">
                    {{ saving ? 'Connecting…' : 'Connect' }}
                  </button>
                </div>
              </div>
            </div>
          </div>
        </div>

        <p v-if="errorMessage" class="login-error" role="alert">{{ errorMessage }}</p>
      </div>

      <p v-if="!showTrialGate" class="login-foot">You can add more providers anytime in Settings.</p>
    </div>
  </main>
</template>

<style scoped>
.login-shell {
  min-height: 100vh;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 32px 20px;
  background: var(--ws-bg);
  color: var(--ws-ink);
  font-family: var(--ws-font-ui);
}

.login-stack {
  width: 100%;
  max-width: 420px;
  display: flex;
  flex-direction: column;
  align-items: stretch;
  gap: 28px;
}

.login-logo-wrap {
  display: flex;
  justify-content: center;
}
.login-logo {
  height: 32px;
  width: auto;
  display: block;
  user-select: none;
}
.login-logo--dark { display: none; }
:global(.app-dark) .login-logo--light { display: none; }
:global(.app-dark) .login-logo--dark { display: block; }

.login-choices {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.choice-card {
  width: 100%;
  border-radius: var(--ws-radius-xl, 12px);
  border: 1px solid var(--ws-border);
  background: var(--ws-surface);
  transition: box-shadow var(--ws-dur-base) ease;
  overflow: hidden;
}
.choice-card.is-open {
  box-shadow: var(--ws-shadow-1);
}

.choice-trigger {
  width: 100%;
  padding: 16px 18px;
  border: 0;
  background: transparent;
  color: var(--ws-ink);
  font-family: inherit;
  text-align: left;
  display: flex;
  align-items: center;
  gap: 14px;
  cursor: pointer;
  transition: background var(--ws-dur-fast) ease;
}
.choice-trigger:hover:not(:disabled) { background: var(--ws-surface-50); }
.choice-trigger:disabled { opacity: 0.6; cursor: not-allowed; }
.choice-trigger:hover .choice-arrow { transform: translateX(2px); color: var(--ws-ink); }
.choice-card.is-open .choice-trigger:hover .choice-chev { transform: rotate(180deg); }

.choice-icon {
  width: 36px;
  height: 36px;
  border-radius: 9px;
  background: var(--ws-surface-50);
  border: 1px solid var(--ws-border);
  color: var(--ws-ink);
  display: grid;
  place-items: center;
  flex: none;
}
.choice-mark {
  width: 20px;
  height: 20px;
  object-fit: contain;
  display: block;
}

.choice-text {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.choice-title {
  font-size: var(--ws-fs-14, 14px);
  font-weight: 600;
  color: var(--ws-ink);
  line-height: 1.3;
}
.choice-sub {
  font-size: var(--ws-fs-12, 12.5px);
  color: var(--ws-muted);
  line-height: 1.35;
}

.choice-arrow {
  color: var(--ws-faint);
  transition: transform 160ms var(--ws-ease-out), color var(--ws-dur-fast) ease;
  flex: none;
}
.choice-card.is-open .choice-chev { transform: rotate(180deg); }

.choice-drawer {
  display: grid;
  grid-template-rows: 0fr;
  transition: grid-template-rows 220ms var(--ws-ease-out);
}
.choice-card.is-open .choice-drawer { grid-template-rows: 1fr; }
.choice-drawer-inner { overflow: hidden; }
.choice-drawer-body {
  padding: 16px 18px 18px;
  display: flex;
  flex-direction: column;
  gap: 14px;
  border-top: 1px solid var(--ws-border);
}

.login-presets { display: flex; flex-wrap: wrap; gap: 6px; }
.login-chip {
  height: 28px;
  padding: 0 10px;
  border-radius: 7px;
  border: 1px solid var(--ws-border);
  background: var(--ws-bg);
  color: var(--ws-muted);
  font-family: inherit;
  font-size: var(--ws-fs-12, 12px);
  font-weight: 500;
  cursor: pointer;
  transition: all var(--ws-dur-fast) ease;
}
.login-chip:hover { color: var(--ws-ink); background: var(--ws-surface-50); }
.login-chip.active {
  border-color: var(--ws-primary);
  background: var(--ws-primary-light);
  color: var(--ws-primary);
}

.login-field { display: flex; flex-direction: column; gap: 5px; }
.login-label-row { display: flex; align-items: center; justify-content: space-between; }
.login-label { font-size: var(--ws-fs-12, 12px); font-weight: 500; color: var(--ws-muted); }
.login-hint { font-size: 11.5px; color: var(--ws-faint); }

.login-input {
  width: 100%;
  height: 40px;
  padding: 0 12px;
  border-radius: 8px;
  border: 1px solid var(--ws-border);
  background: var(--ws-bg);
  color: var(--ws-ink);
  font-family: var(--ws-font-mono);
  font-size: var(--ws-fs-13, 13px);
  outline: none;
  box-sizing: border-box;
  transition: border-color var(--ws-dur-fast) ease;
}
.login-input:focus { border-color: var(--ws-primary); }

.login-actions { display: flex; gap: 8px; padding-top: 2px; }
.login-btn {
  height: 42px;
  padding: 0 16px;
  border-radius: 8px;
  font-family: inherit;
  font-size: var(--ws-fs-13, 13.5px);
  font-weight: 500;
  cursor: pointer;
  border: 1px solid transparent;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  transition: background var(--ws-dur-fast) ease, border-color var(--ws-dur-fast) ease, opacity var(--ws-dur-fast) ease;
}
.login-btn:disabled { opacity: 0.55; cursor: not-allowed; }
.login-btn--primary {
  flex: 1;
  background: var(--ws-primary);
  color: var(--ws-on-primary);
}
.login-btn--primary:hover:not(:disabled) { background: var(--ws-primary-hover); }
.login-btn--secondary {
  background: var(--ws-surface-50);
  color: var(--ws-ink);
  border-color: var(--ws-border);
  min-width: 84px;
}
.login-btn--secondary:hover:not(:disabled) { background: var(--ws-surface-100); }

.login-status {
  font-size: var(--ws-fs-12, 12px);
  padding: 8px 10px;
  border-radius: 8px;
  line-height: 1.4;
}
.login-status.is-ok { background: rgba(22, 163, 74, 0.1); color: #15803d; }
.login-status.is-warn { background: rgba(217, 119, 6, 0.12); color: #b45309; }
.login-status.is-err { background: rgba(220, 38, 38, 0.1); color: #b91c1c; }
:global(.app-dark) .login-status.is-ok { background: rgba(74, 222, 128, 0.14); color: #4ade80; }
:global(.app-dark) .login-status.is-warn { background: rgba(251, 191, 36, 0.14); color: #fbbf24; }
:global(.app-dark) .login-status.is-err { background: rgba(248, 113, 113, 0.14); color: #f87171; }

.login-error {
  margin: 0;
  font-size: var(--ws-fs-12, 12px);
  color: var(--ws-error);
  text-align: center;
}
.login-error--left { text-align: left; }

.login-stack-actions {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding-top: 4px;
}
.login-btn--full { width: 100%; flex: none; }

.login-sublinks {
  display: flex;
  align-items: center;
  justify-content: center;
  flex-wrap: wrap;
  gap: 8px;
  padding-top: 4px;
  font-size: var(--ws-fs-12, 12px);
  color: var(--ws-muted);
}
.login-link {
  background: none;
  border: none;
  padding: 0;
  font: inherit;
  color: var(--ws-muted);
  cursor: pointer;
  transition: color var(--ws-dur-fast) ease;
}
.login-link:hover:not(:disabled) { color: var(--ws-ink); text-decoration: underline; }
.login-link:disabled { opacity: 0.55; cursor: not-allowed; }
.login-dot { color: var(--ws-faint); user-select: none; }

.login-outage {
  border-radius: var(--ws-radius-xl, 12px);
  border: 1px solid var(--ws-border);
  background: var(--ws-surface);
  padding: 20px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.login-outage-title { font-size: var(--ws-fs-15, 15px); font-weight: 600; color: var(--ws-ink); }
.login-outage-copy { margin: 0; font-size: var(--ws-fs-13, 13px); color: var(--ws-muted); line-height: 1.5; }

.login-foot {
  margin: 0;
  text-align: center;
  font-size: var(--ws-fs-12, 12px);
  color: var(--ws-faint);
}
</style>
