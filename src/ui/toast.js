import { inject } from 'vue';
import { emitGlobalToast } from '../utils/globalToast.js';

export const ToastSymbol = Symbol('ws-toast');

function createToastApi() {
  return {
    add(opts) {
      if (opts) emitGlobalToast(opts);
    },
    remove() {},
    removeGroup() {},
    removeAllGroups() {},
  };
}

export const ToastService = {
  install(app) {
    const api = createToastApi();
    app.provide(ToastSymbol, api);
    app.config.globalProperties.$toast = api;
  },
};

export function useToast() {
  return inject(ToastSymbol, null) || createToastApi();
}
