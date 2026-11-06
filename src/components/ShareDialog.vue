<!--
  ShareDialog — public link manager for one file (WsDialog chrome).
  Imperative API: const d = useTemplateRef('d'); d.value?.open(row).
  Links are DETERMINISTIC per (file version, expiry choice, day): the
  modal re-derives the working link on open and whenever the expiry
  changes, so the "Remove public link" escape hatch is always visible.
  Removing = touching the file (mtime) → every copy of every link dies.
-->
<script setup>
import { ref, computed, watch } from 'vue';
import Select from 'primevue/select';
import { WsDialog, WsButton } from '../ui/index.js';
import { useChatStore } from '../stores/chat.js';
import { emitGlobalToast } from '../utils/globalToast.js';
import { iconSvgOf } from '../utils/fileIcon.js';

const visible = ref(false);
const path = ref('');
const expiry = ref(30);
const busy = ref(false);
const revoked = ref(false);     // just removed → show the empty state
const link = ref('');           // the currently-valid link (derived)
const copied = ref(false);
const error = ref('');

const chat = useChatStore();

const EXPIRY_OPTIONS = [
  { label: 'No expiration', value: 0 },
  { label: '7 days', value: 7 },
  { label: '30 days', value: 30 },
  { label: '90 days', value: 90 },
  { label: '1 year', value: 365 },
];

// The Select stays PrimeVue (option model + overlay behavior for free);
// only its skin is tokenized via pass-through classes + the global block
// below, so it reads as a WsInput sibling without reimplementing the menu.
const selectPt = {
  root: { class: 'share-select' },
  overlay: { class: 'share-select-overlay' },
};

const fileName = computed(() => path.value.split('/').pop() || path.value);

async function derive() {
  busy.value = true; error.value = '';
  try {
    const res = await chat.shareFile(path.value, expiry.value || null);
    if (!res.link) {
      // Server returned no absolute URL: the deployed API predates the
      // vanity-link contract (Storage:PublicBaseUrl unset or old build).
      error.value = 'Could not create the share link — please try again.';
      return;
    }
    link.value = res.link;
    revoked.value = false;   // revive: swap to the link view immediately
  } catch { error.value = 'Could not get the link. Try again.'; }
  finally { busy.value = false; }
}

function open(row) {
  path.value = row.path;
  revoked.value = false;
  copied.value = false;
  error.value = '';
  expiry.value = 30;
  visible.value = true;
  derive();                               // show a working link immediately
}

// Changing the expiry re-derives (a different — but equally valid — link;
// day-bucketing keeps it stable within the day).
watch(expiry, () => { if (visible.value && !revoked.value) derive(); });

function copyLink() {
  navigator.clipboard.writeText(link.value)
    .then(() => { copied.value = true; setTimeout(() => (copied.value = false), 4000); })
    .catch(() => { /* clipboard denied — the link stays visible to copy manually */ });
}

async function removeLink() {
  busy.value = true; error.value = '';
  try {
    await chat.unshareFile(path.value);
    link.value = '';
    revoked.value = true;
    emitGlobalToast({ severity: 'success', summary: 'Public link removed', detail: 'Anyone with the old link now gets an error', life: 4000 });
  } catch { error.value = 'Could not remove the link. Try again.'; }
  finally { busy.value = false; }
}

defineExpose({ open });
</script>

<template>
  <WsDialog :open="visible" width="480px" @close="visible = false">
    <template #title>
      <span class="share-head">
        <svg viewBox="0 0 24 24" class="share-art" v-html="iconSvgOf(fileName)" aria-hidden="true"></svg>
        <span class="share-name ws-truncate">{{ fileName }}</span>
      </span>
    </template>

    <p class="share-note">
      Public links let anyone view this file — no sign-in needed.
    </p>

    <!-- JUST REVIVED from revoked: nothing exists; create lives in the footer -->
    <div v-if="revoked" class="share-field">
      <Select v-model="expiry" :options="EXPIRY_OPTIONS" option-label="label" option-value="value"
              :disabled="busy" :pt="selectPt" />
    </div>

    <!-- NORMAL: a working link (re-derived for the chosen lifetime) -->
    <template v-else>
      <div class="share-field">
        <Select v-model="expiry" :options="EXPIRY_OPTIONS" option-label="label" option-value="value"
                :disabled="busy" :pt="selectPt" />
      </div>

      <div class="share-field">
        <label class="ws-microlabel">Public link</label>
        <div class="share-link ws-truncate">{{ link }}</div>
        <span v-if="copied" class="share-copied">Link copied to clipboard</span>
        <p class="share-hint">
          Editing the file stops every existing link automatically.
        </p>
      </div>
    </template>

    <span v-if="error" class="share-error">{{ error }}</span>

    <template #footer>
      <WsButton variant="secondary" size="lg" @click="visible = false">Cancel</WsButton>
      <WsButton v-if="revoked" variant="primary" size="lg" :disabled="busy" @click="derive">
        Create public link
      </WsButton>
      <template v-else>
        <WsButton variant="secondary" size="lg" class="share-remove" :disabled="busy" @click="removeLink">
          Remove public link
        </WsButton>
        <WsButton variant="primary" size="lg" :disabled="busy || !link" @click="copyLink">
          Copy link
        </WsButton>
      </template>
    </template>
  </WsDialog>
</template>

<style scoped>
.share-head { display: flex; align-items: center; gap: 8px; min-width: 0; }
.share-art { width: 18px; height: 18px; flex: none; }
.share-name { font-size: var(--ws-fs-15); font-weight: 600; color: var(--ws-ink); }
.share-note { margin: 0; font-size: var(--ws-fs-13); color: var(--ws-muted); line-height: 1.5; }
.share-field { display: flex; flex-direction: column; gap: 6px; }
.share-link {
  padding: 8px 10px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface-50); color: var(--ws-muted);
  font: 400 var(--ws-fs-12) var(--ws-font-mono);
}
.share-copied { font-size: var(--ws-fs-12); font-weight: 500; color: var(--ws-ink); }
.share-hint { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 1.5; }
.share-error { font-size: var(--ws-fs-12); color: var(--ws-error); }
/* Quiet destructive: hairline like secondary, red on hover only. */
.share-remove:hover { color: var(--ws-error); border-color: var(--ws-error); }
</style>

<style>
/* PrimeVue Select skin (teleported overlay can't be scoped): tokenized to
   read as a .ws-field sibling. Focus mirrors WsInput: primary border, no
   ring shadow. */
.share-select {
  width: 100%; height: 36px;
  /* Without an explicit flex + align-items, the label renders at the TOP of
     the 36px control and leaves a gap underneath it. Center it like every
     other select in the app. */
  display: flex;
  align-items: center;
  background: var(--ws-surface); border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-md);
  /* PrimeVue's theme sets its own font stack; without this the control falls
     back to it instead of the app's Geist UI font, which is why this dropdown
     looked different from every other one. */
  font-family: var(--ws-font-ui);
  font-size: var(--ws-fs-13); color: var(--ws-ink);
  transition: border-color var(--ws-dur-fast) ease;
}
.share-select:hover { background: var(--ws-surface-50); }  /* wash, not a heavy border */
.share-select.p-focus { border-color: var(--ws-primary); outline: none; box-shadow: none; }
.share-select.p-disabled { background: var(--ws-surface-50); color: var(--ws-muted); }
/* PrimeVue sets font-family on .p-select-label itself, which beats inheriting
   from .share-select. Set it on the label too, or the control keeps the theme's
   typeface while the rest of the dialog uses Switzer. */
.share-select .p-select-label {
  padding: 0 12px;
  font-family: var(--ws-font-ui);
  font-size: var(--ws-fs-13); color: var(--ws-ink);
}
.share-select .p-select-dropdown { width: 32px; color: var(--ws-muted); }
.share-select-overlay {
  background: var(--ws-surface); border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg); box-shadow: var(--ws-shadow-menu); padding: 6px;
}
.share-select-overlay .p-select-list { padding: 0; gap: 0; }
.share-select-overlay .p-select-option {
  border-radius: var(--ws-radius-sm); padding: 8px 10px;
  font-family: var(--ws-font-ui);
  font-size: var(--ws-fs-13); color: var(--ws-ink);
}
.share-select-overlay .p-select-option.p-focus { background: var(--ws-surface-50); }
.share-select-overlay .p-select-option.p-select-option-selected { background: var(--ws-surface-100); color: var(--ws-ink); font-weight: 500; }
</style>
