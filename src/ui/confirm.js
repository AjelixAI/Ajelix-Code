import { inject } from 'vue';
import { confirmState } from './confirmState.js';

export const ConfirmSymbol = Symbol('ws-confirm');
export { confirmState };

function createConfirmApi() {
  return {
    require(options) {
      if (!options) return;
      confirmState.value = {
        header: options.header || 'Confirm',
        message: options.message || '',
        acceptLabel: options.acceptLabel || options.acceptProps?.label || 'Confirm',
        rejectLabel: options.rejectLabel || options.rejectProps?.label || 'Cancel',
        accept: options.accept || null,
        reject: options.reject || null,
      };
    },
    close() {
      confirmState.value = null;
    },
  };
}

export const ConfirmationService = {
  install(app) {
    const api = createConfirmApi();
    app.provide(ConfirmSymbol, api);
    app.config.globalProperties.$confirm = api;
  },
};

export function useConfirm() {
  return inject(ConfirmSymbol, null) || createConfirmApi();
}
