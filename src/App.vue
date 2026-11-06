<script setup>
// App-level Toast host — ONE instance for the whole SPA. Components call
// useToast() (ToastService injection from main.js); the chat page surfaces
// store-level errors through this same host via its error watcher, and the
// GLOBAL errorHandler (main.js) reuses this same pipeline via globalToast.js.
import Toast from 'primevue/toast';
import { useToast } from 'primevue/usetoast';
import { storeToRefs } from 'pinia';
import { setGlobalToast } from './utils/globalToast.js';
import { useChatStore } from './stores/chat.js';
import { useDocumentTitle } from './composables/useDocumentTitle.js';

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
</script>

<template>
  <Toast position="top-right" />
  <router-view />
</template>
