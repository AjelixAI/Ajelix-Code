import { createApp } from 'vue';
import { invoke } from '@tauri-apps/api/core';
import { createPinia } from 'pinia';
import { router } from './router.js';
import App from './App.vue';
import { ConfirmationService } from './ui/confirm.js';
import { ToastService } from './ui/toast.js';
import { TooltipDirective } from './ui/tooltip.js';
import { emitGlobalToast } from './utils/globalToast.js';
import { installDesktopTransport } from './utils/api.js';
import './assets/main.css';

installDesktopTransport();

// Apply saved or OS theme before first paint so /login and the app shell never flash light in dark mode.
try {
  const saved = JSON.parse(localStorage.getItem('ws.shell') || '{}');
  const pref = saved?.theme || 'system';
  const dark = pref === 'dark' || (pref === 'system' && window.matchMedia?.('(prefers-color-scheme: dark)').matches);
  document.documentElement.classList.toggle('app-dark', !!dark);
  document.documentElement.classList.toggle('dark', !!dark);
  document.documentElement.style.colorScheme = dark ? 'dark' : 'light';
} catch { /* ignore storage errors */ }

const app = createApp(App);
app.use(createPinia());
app.use(ConfirmationService);
app.use(ToastService);
app.use(router);
app.directive('tooltip', TooltipDirective);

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
  try { emitGlobalToast({ severity: 'error', summary: 'Something went wrong', detail: 'An unexpected error occurred. Please try again.', life: 6000 }); } catch { /* toast best-effort */ }
};
addEventListener('unhandledrejection', (e) => {
  report('[unhandledrejection]', e.reason);
  try { emitGlobalToast({ severity: 'error', summary: 'Something went wrong', detail: 'An unexpected error occurred. Please try again.', life: 6000 }); } catch { /* toast best-effort */ }
});

app.mount('#app');
