<!--
  WsToast — the notification host (reference: dashboard .toast / .toast-container).

  Bottom-right stack (desktop); bottom-center full-width on phones (thumb-safe).
  Card: surface, hairline, 6px radius, panel shadow, 13px/500 ink text, leading
  severity icon. Slide-in 200ms expo-out; leaves with 200ms fade + 10px drop.

  Severity → icon mapping: success check-circle (primary) · error
  exclamation-circle (error red) · warn exclamation-triangle (error red)
  · info info-circle (muted).

  Wire-compatible with the existing PrimeVue toast payloads: consumes the same
  { severity, summary, detail, life } objects the app already emits through
import { setGlobalToast } from '../utils/globalToast.js';
-->
<script setup>
import { ref } from 'vue';
import WsIcon from './WsIcon.vue';
import { setGlobalToast } from '../utils/globalToast.js';

const toasts = ref([]);
let seq = 0;

function push(opts) {
  const id = ++seq;
  const life = opts.life ?? 2500;
  const t = { id, severity: opts.severity || 'info', text: opts.detail || opts.summary || '', leaving: false };
  toasts.value.push(t);
  if (toasts.value.length > 4) toasts.value.shift();
  setTimeout(() => dismiss(id), life);
}
function dismiss(id) {
  const t = toasts.value.find(x => x.id === id);
  if (!t || t.leaving) return;
  t.leaving = true;
  setTimeout(() => { toasts.value = toasts.value.filter(x => x.id !== id); }, 200);
}
function iconOf(sev) {
  return { success: 'check-circle', error: 'exclamation-circle', warn: 'exclamation-triangle' }[sev] || 'info-circle';
}

// Same funnel the rest of the app already calls (globalToast.js) — zero
// callsite changes: existing useToast().add payloads route into this host.
setGlobalToast((opts) => push(opts));
</script>

<template>
  <Teleport to="body">
    <div class="ws-toast-container" role="status" aria-live="polite">
      <TransitionGroup name="ws-toast">
        <button v-for="t in toasts" :key="t.id" type="button" class="ws-toast" :data-sev="t.severity"
                @click="dismiss(t.id)">
          <WsIcon :name="iconOf(t.severity)" :size="14" class="ws-toast-icon" />
          <span>{{ t.text }}</span>
        </button>
      </TransitionGroup>
    </div>
  </Teleport>
</template>

<style scoped>
.ws-toast-container {
  position: fixed; right: 24px; bottom: 24px; z-index: var(--ws-z-toast);
  display: flex; flex-direction: column; gap: 8px; pointer-events: none;
}
.ws-toast {
  pointer-events: auto; cursor: pointer;
  display: flex; align-items: center; gap: 10px;
  background: var(--ws-surface); color: var(--ws-ink);
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  box-shadow: var(--ws-shadow); padding: 10px 16px;
  font-size: var(--ws-fs-13); font-weight: 500; text-align: left;
  max-width: 420px;
}
.ws-toast-icon { color: var(--ws-primary); flex: none; }
.ws-toast[data-sev='error'] .ws-toast-icon, .ws-toast[data-sev='warn'] .ws-toast-icon { color: var(--ws-error); }

.ws-toast-enter-active { transition: transform .2s var(--ws-ease-out), opacity .2s ease; }
.ws-toast-leave-active { transition: transform .2s ease, opacity .2s ease; }
.ws-toast-enter-from { transform: translateY(20px); opacity: 0; }
.ws-toast-leave-to { transform: translateY(10px); opacity: 0; }

@media (max-width: 640px) {
  .ws-toast-container { left: 16px; right: 16px; bottom: calc(16px + env(safe-area-inset-bottom, 0px)); }
  .ws-toast { max-width: none; }
}
</style>
