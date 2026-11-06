<script setup>
import { computed } from 'vue';
import { WsStatusIcon } from '../ui/index.js';
import { iconSvgOf, iconColorOf } from '../utils/fileIcon.js';

const props = defineProps({
  file: { type: Object, required: true },
  removable: { type: Boolean, default: false },
  clickable: { type: Boolean, default: false },
});
const emit = defineEmits(['remove', 'open']);
const filename = computed(() => props.file.filename || props.file.name || 'file');
const title = computed(() => filename.value
  + (props.file.uploadError ? ' (upload failed)' : (props.file.busy ? ' (uploading…)' : (props.clickable ? ' (open)' : ''))));
</script>

<template>
  <component :is="clickable ? 'button' : 'div'" :type="clickable ? 'button' : null"
           class="ws-attach" :class="[
             file.uploadError ? 'ws-attach--error' : (file.busy ? 'ws-attach--uploading' : ''),
             clickable ? 'ws-attach--clickable' : '',
           ]"
           :title="title" :aria-label="clickable ? `Open ${filename}` : null"
           @click="clickable && emit('open')">
    <img v-if="file.previewUrl" :src="file.previewUrl" class="ws-attach-thumb" alt="" />
    <svg v-else viewBox="0 0 24 24" fill="none" class="ws-attach-art" :class="iconColorOf(filename)" v-html="iconSvgOf(filename)"></svg>
    <span class="ws-attach-name">{{ filename }}</span>
    <WsStatusIcon v-if="file.busy" state="running" :size="12" class="ws-attach-status" />
    <WsStatusIcon v-else-if="file.uploadError" state="error" :size="12" class="ws-attach-status ws-attach-status--failed" />
    <span v-if="file.busy" class="sr-only" role="status">uploading</span>
    <span v-else-if="file.uploadError" class="sr-only" role="status">upload failed</span>
    <button v-if="removable" type="button" class="ws-attach-x"
            title="Remove" aria-label="Remove attachment" @click.stop="emit('remove')">
      <svg viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor"
           stroke-width="1.6" stroke-linecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18" /></svg>
    </button>
  </component>
</template>

<style scoped>
.ws-attach {
  display: inline-flex; align-items: center; gap: 6px;
  min-width: 0; max-width: 220px;
  height: 28px; padding: 0 6px 0 4px;
  border-radius: var(--ws-radius-md);
  border: 1px solid var(--ws-border);
  background: var(--ws-surface-50);
  position: relative;
  overflow: hidden;
  font: inherit;
}
.ws-attach--uploading { border-color: color-mix(in srgb, var(--ws-primary) 40%, var(--ws-border)); }
.ws-attach--error { border-color: var(--ws-error); }
.ws-attach--clickable { cursor: pointer; }
.ws-attach--clickable:hover { background: var(--ws-surface-100); border-color: var(--ws-primary); }
.ws-attach--clickable:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 1px; }
.ws-attach-thumb,
.ws-attach-art { width: 20px; height: 20px; flex: none; border-radius: var(--ws-radius-sm); }
.ws-attach-thumb { object-fit: cover; background: var(--ws-surface-100); }
.ws-attach-name {
  flex: 1 1 auto; min-width: 0;
  font-size: var(--ws-fs-12); line-height: 1.4;
  color: var(--ws-ink);
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  text-align: left;
}
.ws-attach-status { flex: none; color: var(--ws-primary); }
.ws-attach-status--failed { color: var(--ws-error); }
.ws-attach-x {
  position: relative; flex: none;
  display: grid; place-items: center;
  width: 20px; height: 20px; padding: 0;
  border: 0; border-radius: var(--ws-radius-sm);
  background: none; color: var(--ws-muted);
  cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.ws-attach-x:hover { background: color-mix(in srgb, var(--ws-error) 12%, transparent); color: var(--ws-error); }
.ws-attach-x:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 1px; }
</style>
