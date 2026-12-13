<script setup>
import { computed, nextTick, onBeforeUnmount, useTemplateRef, watch } from 'vue';
import { confirmState } from './confirmState.js';
import WsButton from './WsButton.vue';

const current = computed(() => confirmState.value);
const cancelBtn = useTemplateRef('cancelBtn');
const isDestructive = computed(() =>
  /delete|remove|revoke|discard|clear|reset/i.test(current.value?.acceptLabel || ''),
);

function onKey(e) {
  if (e.key === 'Escape' && confirmState.value) {
    e.preventDefault();
    reject();
  }
}

watch(current, (val) => {
  if (val) {
    window.addEventListener('keydown', onKey);
    void nextTick(() => cancelBtn.value?.$el?.focus?.());
  } else {
    window.removeEventListener('keydown', onKey);
  }
}, { immediate: true });

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey);
});

async function accept() {
  const fn = confirmState.value?.accept;
  confirmState.value = null;
  if (typeof fn === 'function') await fn();
}

async function reject() {
  const fn = confirmState.value?.reject;
  confirmState.value = null;
  if (typeof fn === 'function') await fn();
}
</script>

<template>
  <Teleport to="body">
    <Transition name="ws-confirm">
      <div v-if="current" class="ws-confirm-mask" role="presentation" @click.self="reject">
        <div class="ws-confirm-card" role="alertdialog" aria-modal="true"
             :aria-label="current.header">
          <div class="ws-confirm-head">{{ current.header }}</div>
          <p class="ws-confirm-msg">{{ current.message }}</p>
          <div class="ws-confirm-foot">
            <WsButton ref="cancelBtn" variant="ghost" size="md" @click="reject">{{ current.rejectLabel }}</WsButton>
            <WsButton :variant="isDestructive ? 'danger' : 'primary'" size="md" @click="accept">
              {{ current.acceptLabel }}
            </WsButton>
          </div>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>

<style scoped>
.ws-confirm-mask {
  position: fixed; inset: 0; z-index: var(--ws-z-modal, 1200);
  display: flex; align-items: center; justify-content: center; padding: 16px;
  background: rgba(0, 0, 0, 0.42);
}
.ws-confirm-card {
  width: min(100%, 400px); padding: 20px;
  border-radius: var(--ws-radius-lg, 12px);
  border: 1px solid var(--ws-border);
  background: var(--ws-surface);
  color: var(--ws-ink);
  box-shadow: var(--ws-shadow-lg, 0 20px 50px rgba(0, 0, 0, 0.25));
  display: flex; flex-direction: column; gap: 12px;
}
.ws-confirm-head { font-size: 16px; font-weight: 600; color: var(--ws-ink); }
.ws-confirm-msg { margin: 0; font-size: 14px; line-height: 1.5; color: var(--ws-ink-muted, var(--ws-muted)); }
.ws-confirm-foot { display: flex; justify-content: flex-end; gap: 8px; margin-top: 6px; }

.ws-confirm-enter-active, .ws-confirm-leave-active { transition: opacity 140ms ease; }
.ws-confirm-enter-active .ws-confirm-card, .ws-confirm-leave-active .ws-confirm-card {
  transition: transform 140ms cubic-bezier(0.16, 1, 0.3, 1);
}
.ws-confirm-enter-from, .ws-confirm-leave-to { opacity: 0; }
.ws-confirm-enter-from .ws-confirm-card, .ws-confirm-leave-to .ws-confirm-card { transform: scale(0.96); }
</style>
