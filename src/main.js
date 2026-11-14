import { createApp } from 'vue';
import { invoke } from '@tauri-apps/api/core';
import { createPinia } from 'pinia';
import ConfirmationService from 'primevue/confirmationservice';
import ToastService from 'primevue/toastservice';
import Tooltip from 'primevue/tooltip';
import PrimeVue from 'primevue/config';
import { definePreset } from '@primeuix/themes';
import Aura from '@primeuix/themes/aura';
import { router } from './router.js';
import App from './App.vue';
import { emitGlobalToast } from './utils/globalToast.js';
import { installDesktopTransport } from './utils/api.js';
import './assets/main.css';

installDesktopTransport();

// PrimeVue licence — loaded from the existing Ajelix Cloud Chat environment.
const primeLicense = import.meta.env.VITE_PRIMEUI_LICENSE;

// The B2C portal's `main` ramp (AJelix_Portal_Core/_Layout.Agent.cshtml) — exact values
// so the native app reads identical to the legacy chat.
const AjelixPreset = definePreset(Aura, {
  semantic: {
    primary: {
      50: '#f5f3ff', 100: '#ede9fe', 200: '#ddd6fe', 300: '#c4b5fd', 400: '#a78bfa',
      500: '#715cf7', 600: '#6d28d9', 700: '#5b21b6', 800: '#4c1d95', 900: '#4a044e', 950: '#2e1065',
    },
    // Global type ramp: Aura ships 1rem base / 0.875rem widget text /
    // 0.75rem details — the 0.75 details are below our 12px floor and
    // components disagreed. One voice: 15px base, 14px components.
    typography: {
      fontSize: '15px',
    },
  },
  // The B2C left panel is WHITE (Ajelix.cshtml bg-white root); the Aura sidebar
  // family defaults to a tinted gray (surface.50) — stamp the B2C surface
  // through the component tokens (top-level `components` namespace).
  components: {
    // ConfirmDialog body text: 15px reading tier. The theme EMITS
    // --p-confirmdialog-message-font-size from this token — setting it here
    // beats every later override fight (layer css vs inline pt).
    confirmdialog: {
      message: { fontSize: '15px' },
      title: { fontSize: '17px' },
    },
    // Toasts (save/error notifications): summary 15 = reading tier,
    // detail 14 (was 0.75rem = below floor).
    toast: {
      summary: { fontSize: '15px' },
      detail: { fontSize: '14px' },
      icon: { size: '18px' },
    },
    // Tooltip: micro copy 12px → 13px label tier.
    tooltip: {
      root: { fontSize: '13px' },
    },
    sidebar: {
      layout: { background: '{surface-0}' },
      aside: { background: '{surface-0}' },
      main: { background: '{surface-0}', floatingBackground: '{surface-0}' },
    },
  },
});

const app = createApp(App);
app.use(createPinia());
app.use(ConfirmationService);
app.use(ToastService);
app.use(router);
app.directive('tooltip', Tooltip);
app.use(PrimeVue, {
  license: primeLicense,
  theme: {
    preset: AjelixPreset,
    options: {
      darkModeSelector: '.app-dark',
      cssLayer: { name: 'primevue', order: 'primevue, tailwind-base, tailwind-components, tailwind-utilities' },
    },
  },
});

// ── Global error funnels (Vue docs: app-level errorHandler + router.onError) ──
// Unhandled render/action errors surface through the SAME Toast host the app
// already uses, instead of a silent white component. Console keeps the stack.
// The notify channel lives in utils/globalToast.js (avoids main↔App circular import);
// App.vue registers its useToast() into it on mount.
// Every funnel records to the SUPPORT LOG as well as the console. Webview
// console output is unreachable for the user and for support, so a packaged
// app used to fail completely silently (found while auditing production
// readiness). `report` is best-effort: logging must never throw a second error.
function report(scope, err) {
  const message = err instanceof Error ? err.message : String(err);
  const detail = err instanceof Error && err.stack ? err.stack : '';
  const line = `${scope}: ${message}`;
  console.error(line, err);
  invoke('report_error', { level: 'error', message: line, detail }).catch(() => {});
}

router.onError((err) => { report('[router]', err); });
app.config.errorHandler = (err, _instance, info) => {
  report(`[vue ${info}]`, err);
  // Product rule: raw messages never reach users (they carry internals);
  // console and the log keep the full detail.
  try { emitGlobalToast({ severity: 'error', summary: 'Something went wrong', detail: 'An unexpected error occurred. Please try again.', life: 6000 }); } catch { /* toast best-effort */ }
};
addEventListener('unhandledrejection', (e) => {
  report('[unhandledrejection]', e.reason);
  try { emitGlobalToast({ severity: 'error', summary: 'Something went wrong', detail: 'An unexpected error occurred. Please try again.', life: 6000 }); } catch { /* toast best-effort */ }
});

app.mount('#app');
