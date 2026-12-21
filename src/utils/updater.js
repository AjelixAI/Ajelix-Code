import { computed, ref } from 'vue';
import { check } from '@tauri-apps/plugin-updater';

// Shared in-app updater state (singleton across WsRail, SettingsDialog, AboutPanel).
// Silent startup + periodic check lights up a subtle yellow dot on the Settings
// button and About tab whenever a newer signed release is available.

const CHECK_INTERVAL_MS = 4 * 60 * 60 * 1000; // 4 hours
const STARTUP_DELAY_MS = 5000;

const state = ref('idle'); // idle | checking | available | downloading | installed | uptodate | error
const availableVersion = ref('');
const errorMessage = ref('');
let pendingUpdate = null;
let lastCheckedAt = 0;
let pollUsers = 0;
let startupTimer = null;
let intervalTimer = null;

function isTauriRuntime() {
  return typeof window !== 'undefined' && Boolean(window.__TAURI_INTERNALS__ || window.__TAURI__);
}

export async function checkForUpdate({ silent = false } = {}) {
  if (!isTauriRuntime()) return null;
  if (state.value === 'checking' || state.value === 'downloading' || state.value === 'installed') {
    return pendingUpdate;
  }

  const prevState = state.value;
  if (!silent) {
    state.value = 'checking';
    errorMessage.value = '';
  }

  try {
    const update = await check();
    lastCheckedAt = Date.now();
    if (!update) {
      pendingUpdate = null;
      availableVersion.value = '';
      state.value = silent ? 'idle' : 'uptodate';
      return null;
    }
    pendingUpdate = update;
    availableVersion.value = update.version || '';
    state.value = 'available';
    errorMessage.value = '';
    return update;
  } catch (e) {
    if (silent) {
      state.value = prevState;
    } else {
      state.value = 'error';
      errorMessage.value = e?.message || 'Update check failed.';
    }
    return null;
  }
}

export async function installAvailableUpdate(toast) {
  if (!isTauriRuntime()) return false;
  if (state.value === 'downloading' || state.value === 'installed') return false;

  const update = pendingUpdate || (await checkForUpdate({ silent: false }));
  if (!update) return false;

  state.value = 'downloading';
  errorMessage.value = '';
  try {
    await update.downloadAndInstall((event) => {
      if (event.event === 'Finished') {
        toast?.add?.({
          severity: 'success',
          summary: 'Update installed',
          detail: `AjelixCode ${update.version} is ready. Restart to use it.`,
          life: 8000,
        });
      }
    });
    availableVersion.value = update.version || availableVersion.value;
    state.value = 'installed';
    return true;
  } catch (e) {
    state.value = 'error';
    errorMessage.value = e?.message || 'Could not install update.';
    return false;
  }
}

function onWindowFocus() {
  if (Date.now() - lastCheckedAt >= CHECK_INTERVAL_MS) {
    void checkForUpdate({ silent: true });
  }
}

export function startAutoUpdatePolling() {
  if (!isTauriRuntime()) return () => {};
  pollUsers += 1;
  if (pollUsers === 1) {
    startupTimer = setTimeout(() => {
      startupTimer = null;
      void checkForUpdate({ silent: true });
    }, STARTUP_DELAY_MS);
    intervalTimer = setInterval(() => {
      void checkForUpdate({ silent: true });
    }, CHECK_INTERVAL_MS);
    window.addEventListener('focus', onWindowFocus);
  }

  return () => {
    pollUsers = Math.max(0, pollUsers - 1);
    if (pollUsers === 0) {
      if (startupTimer) { clearTimeout(startupTimer); startupTimer = null; }
      if (intervalTimer) { clearInterval(intervalTimer); intervalTimer = null; }
      window.removeEventListener('focus', onWindowFocus);
    }
  };
}

export function useUpdater() {
  const hasUpdate = computed(() => state.value === 'available' || state.value === 'installed');
  return {
    state,
    availableVersion,
    errorMessage,
    hasUpdate,
    checkForUpdate,
    installAvailableUpdate,
  };
}
