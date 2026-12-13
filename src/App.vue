<script setup>
import { storeToRefs } from 'pinia';
import WsToast from './ui/WsToast.vue';
import { useChatStore } from './stores/chat.js';
import { useDocumentTitle } from './composables/useDocumentTitle.js';

const { activeTopic } = storeToRefs(useChatStore());
useDocumentTitle(activeTopic);
</script>

<template>
  <WsToast />
  <RouterView />
</template>
