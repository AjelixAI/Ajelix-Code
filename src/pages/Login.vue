<script setup>
import { useSessionStore } from '../stores/session.js';
import { invoke } from '@tauri-apps/api/core';
import { onMounted, ref } from 'vue';

// This page is NO LONGER a login form. Unauthenticated visitors are routed
// straight to the IdP (auth.ajelix.com) by the router guard — the IdP hosts
// the one credentials surface. This page has exactly one job: the transient-
// outage card. When /api/me failed with a non-401 error (5xx / network at
// boot), the guard parks the user here instead of bouncing them through an
// OIDC redirect that would fail anyway. Retry re-probes; success → '/'.
const session = useSessionStore();
const retrying = ref(false);
async function checkAgain() {
  retrying.value = true;
  try {
    const ok = await session.retry();
    if (ok) window.location.href = '/';
  } finally {
    retrying.value = false;
  }
}
// Full re-auth: clears the stale session cookie and restarts the OIDC flow.
// This is the honest escape hatch when the session itself is broken — the old
// card offered only Retry, so users invented "clear browser data" themselves.
async function signInAgain() {
  await invoke('auth_sign_in');
  window.location.reload();
}
onMounted(() => {
  if (session.status !== 'error') {
    // Landed here without an outage (deep link / stale tab). Guard would have
    // redirected unauthenticated users to the IdP; authed users to '/'.
    if (session.status === 'authed') window.location.href = '/';
  }
});
</script>

<template>
  <div class="min-h-screen bg-gray-50 dark:bg-gray-950 flex flex-col">
    <div class="flex-1 flex flex-col items-center justify-center px-4 py-8">
      <!-- theme-swapped lockup: the default PNG's wordmark is dark navy and
           disappears on the dark page; .app-dark picks the white variant. -->
      <img src="../assets/ajelix-lockup.png" alt="Ajelix" class="h-8 w-auto object-contain mb-6 login-lockup-light" />
      <img src="../assets/ajelix-lockup-dark.png" alt="Ajelix" class="h-8 w-auto object-contain mb-6 login-lockup-dark" aria-hidden="true" />

      <div class="w-full max-w-sm">
        <div class="bg-white dark:bg-gray-900 border border-gray-200 dark:border-gray-800 rounded-2xl shadow-sm p-6 space-y-4 text-center">
          <p class="text-sm font-semibold text-gray-900 dark:text-gray-100">Can't reach Ajelix Cloud</p>
          <p class="text-sm text-gray-500 dark:text-gray-400">
            This is a connection problem, not a sign-in problem. We already retried a
            few times — try again in a moment.
          </p>
          <button class="w-full h-9 rounded-lg bg-main-600 hover:bg-main-700 text-white text-sm font-medium transition-colors disabled:opacity-60"
                  :disabled="retrying"
                  @click="checkAgain">
            {{ retrying ? 'Checking…' : 'Try again' }}
          </button>
          <!-- A stale session is the one case the user CAN fix alone, and the
               old card never offered it: it insisted "your session is fine"
               while the only working remedy was clearing browser data. -->
          <button class="w-full h-9 rounded-lg border border-gray-300 dark:border-gray-700 text-gray-700 dark:text-gray-200 text-sm font-medium transition-colors hover:bg-gray-50 dark:hover:bg-white/10"
                  @click="signInAgain">
            Sign in again
          </button>
        </div>
      </div>
    </div>
    <footer class="text-center pb-6 text-[12px] text-gray-500 dark:text-gray-400">
      Part of the Ajelix Cloud platform
    </footer>
  </div>
</template>

<style scoped>
/* Same CSS-only theme swap the sidebar uses: both variants stay in the DOM so
   there is no first-paint flash of the wrong logo. */
.login-lockup-dark { display: none; }
.app-dark .login-lockup-light { display: none; }
.app-dark .login-lockup-dark { display: inline-block; }
</style>
