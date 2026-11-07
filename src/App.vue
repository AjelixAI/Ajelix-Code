<script setup>
// App-level Toast host — ONE instance for the whole SPA. Components call
// useToast() (ToastService injection from main.js); the chat page surfaces
// store-level errors through this same host via its error watcher, and the
// GLOBAL errorHandler (main.js) reuses this same pipeline via globalToast.js.
import Toast from 'primevue/toast';
import { useToast } from 'primevue/usetoast';
import { storeToRefs } from 'pinia';
import { onBeforeUnmount, onMounted, ref } from 'vue';
import { listen } from '@tauri-apps/api/event';
import { setGlobalToast } from './utils/globalToast.js';
import { api as apiFetch, friendlyError } from './utils/api.js';
import { useChatStore } from './stores/chat.js';
import { useDocumentTitle } from './composables/useDocumentTitle.js';
import ApprovalDialog from './components/ApprovalDialog.vue';

const toast = useToast();
setGlobalToast((opts) => toast.add(opts));

// Document title follows the open chat ("AjelixCode | Budget review"). Owned
// here — the app root — so it works on every route and has exactly one writer.
//
// storeToRefs, NOT `store.activeTopic`: Pinia's store proxy UNWRAPS refs, so
// `useChatStore().activeTopic` is the plain string "New conversation" and
// `watch()` rejects it ("Invalid watch source"). storeToRefs hands back the
// actual refs, which is what a watcher needs.
const { activeTopic } = storeToRefs(useChatStore());
useDocumentTitle(activeTopic);

const pendingApprovals = ref([]);
const approvalBusy = ref('');
const approvalUnlisteners = [];
onMounted(async () => {
  approvalUnlisteners.push(await listen('approval-requested', ({ payload }) => {
    if (!pendingApprovals.value.some(item => item.requestId === payload.requestId)) {
      pendingApprovals.value = [...pendingApprovals.value, payload];
    }
  }));
  approvalUnlisteners.push(await listen('run-done', ({ payload }) => {
    pendingApprovals.value = pendingApprovals.value.filter(item => item.chatId !== payload.chatId);
  }));
});
onBeforeUnmount(() => {
  for (const unlisten of approvalUnlisteners.splice(0)) unlisten();
});

async function resolveApproval(request, granted) {
  if (!request || approvalBusy.value) return;
  approvalBusy.value = request.requestId;
  try {
    await apiFetch('/api/agent/approval', {
      method: 'POST',
      body: { requestId: request.requestId, granted },
    });
    pendingApprovals.value = pendingApprovals.value.filter(item => item.requestId !== request.requestId);
  } catch (error) {
    toast.add({ severity: 'error', summary: 'Could not resolve approval', detail: friendlyError(error), life: 5000 });
  } finally {
    approvalBusy.value = '';
  }
}
</script>

<template>
  <Toast position="top-right" />
  <ApprovalDialog :requests="pendingApprovals" :busy-id="approvalBusy" @resolve="resolveApproval" />
  <RouterView />
</template>
