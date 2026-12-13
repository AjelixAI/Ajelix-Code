// globalToast.js — one indirection hop so the app-level errorHandler
// (main.js) can reuse the SAME Toast pipeline the components use, without a
// circular import (main.js bootstraps App.vue; App cannot import main).
import { ref } from 'vue';

export const globalToastNotify = ref(null);
export function setGlobalToast(notify) { globalToastNotify.value = notify; }
export function emitGlobalToast(opts) { globalToastNotify.value?.(opts); }
