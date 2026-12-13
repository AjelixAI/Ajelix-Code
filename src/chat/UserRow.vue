<!--
  UserRow — the right-aligned user turn (port of the old ChatMessageRow's
  user template). Behavior preserved:
    • playbook chip vs text bubble (parsePlaybookTag; editing hides chip)
    • image attachments → zoom emit (lightbox stays in ChatConversation,
      Esc closes it) + keyboard activation
    • inline edit textarea: Enter save / Escape cancel; save gated on
      isStreaming; @keydown.stop so Space TYPES (the conversation scroller
      has a keydown handler that would otherwise hijack it) — the FIX from
      the old comment, implemented via .stop on the textarea
    • version arrows ‹ n/N › → goToVersion (slot-root resolution, selection
      index)
    • footer: MessageActions user variant (retry/copy/save-as-prompt/edit),
      always visible for reachability
-->
<script setup>
import { ref, computed, nextTick, useTemplateRef } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { parsePlaybookTag } from '../utils/playbookTags.js';
import { parseEditRequestTag } from '../utils/editRequestTag.js';
import { WsIcon, WsIconButton } from '../ui/index.js';
import MessageActions from './MessageActions.vue';
import FileAttachmentChip from '../components/FileAttachmentChip.vue';

const props = defineProps({
  msg: { type: Object, required: true },
  streaming: { type: Boolean, default: false },
  contentText: { type: String, default: '' },
});
const emit = defineEmits(['zoom']);

const chat = useChatStore();
const playbookTag = computed(() => parsePlaybookTag(props.contentText));
// Edit-with-AI directive: the chat sends a tagged one-liner, not prose, so this
// renders as a chip exactly like a playbook run (Regression guard: the raw
// "Work on the file …" paragraph was shown instead).
const editTag = computed(() => parseEditRequestTag(props.contentText));
const files = computed(() => Array.isArray(props.msg.files) ? props.msg.files : []);
const images = computed(() => {
  const c = props.msg.content;
  if (!Array.isArray(c)) return [];
  return c.filter(p => p?.type === 'image_url').map(p => {
    const url = p.image_url?.url || '';
    if (url.startsWith('data:image')) return url;
    if (url.startsWith('ajelix-attachment://')) {
      const path = url.slice('ajelix-attachment://'.length).split('?')[0];
      return `/api/storage/download?path=${path}&scope=project:${path.split('/')[0]}`;
    }
    return null;
  }).filter(Boolean);
});

function openLightbox(src) { emit('zoom', src); }
function openFile(file) {
  const path = String(file.storagePath || file.path || '').replace(/^\/mnt\/(?:workspace\/)?/, '');
  if (!path) return;
  chat.previewFile = { path, name: file.filename || file.name || path.split('/').pop(), size: file.size ?? null };
}
// Keyboard activation for the zoomable attachment (role="button" affordance).
function onImageKeydown(e, src) {
  if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); openLightbox(src); }
}

// Version arrows bind to the SLOT ROOT the row displays (web
// hasMessageVersions/getAllMessageVersions bind to the rendered row object —
// in the web client that IS the slot root; the cloud conversation swaps in a clone of
// the selected version tagged displayOf = root id, so resolve through it).
// With the version-stamp classification (versionsOf counts only edit
// siblings) plain follow-ups and run rows carry NO version list — the
// phantom n+1 counters are gone. The index follows the SELECTION (web
// getCurrentMessageVersion/getCurrentVersionIndex), not the row id: a
// displayed version clone is not itself in the list.
const versionRoot = computed(() => {
  if (props.msg.displayOf) return chat.messages.find(m => m.id === props.msg.displayOf) || props.msg;
  return props.msg;
});
const versionCount = computed(() => chat.versionsOf(versionRoot.value.id).length);
const versionIndex = computed(() => chat.currentVersionIndex(versionRoot.value));

// Edit-in-place (morphing bubble): textarea swaps in for the text; Save
// re-sends the edited text as the next turn. The FIX: @keydown.stop keeps
// the conversation scroller's onUserIntent handler from seeing Space (and
// ArrowUp etc.) typed into the textarea — the old code lost Space typing
// to the scroller's keydown delegation.
const editing = ref(false);
const editText = ref('');
const editArea = useTemplateRef('editArea');
function startEdit() {
  editText.value = props.contentText || '';
  editing.value = true;
  nextTick(() => editArea.value?.focus());
}
function cancelEdit() { editing.value = false; }
function saveEdit() {
  const t = editText.value.trim();
  editing.value = false;
  if (t && t !== props.contentText && !chat.isStreaming) chat.sendMessage(t, { editOf: props.msg });
}
</script>

<template>
  <!-- Playbook UI directives render as compact chips (the instruction text
       is internal plumbing — the user actioned a panel/button, not typed
       prose). History rows replay the same chip; editing hides it. -->
  <div v-if="playbookTag && !editing" class="user-col">
    <div class="playbook-chip" :title="playbookTag.kind === 'play' ? 'Playbook run started' : 'Playbook creation started'">
      <WsIcon name="list" :size="14" class="pb-glyph" />
      <div class="pb-body">
        <span class="pb-title">{{ playbookTag.kind === 'play' ? playbookTag.name : 'Save as playbook' }}</span>
        <span class="pb-meta">{{ playbookTag.kind === 'play' ? 'Running step by step — see the Tasks panel' : 'Your workflow will be saved for one-click replay' }}</span>
      </div>
    </div>
  </div>
  <!-- Edit-with-AI directive: same chip treatment as a playbook run. The
       instruction text is plumbing, not something the user typed. -->
  <div v-else-if="editTag && !editing" class="user-col">
    <div class="playbook-chip" :title="`Edit ${editTag.kind} ${editTag.path}`">
      <WsIcon name="pencil" :size="14" class="pb-glyph" />
      <div class="pb-body">
        <span class="pb-title">{{ editTag.name || editTag.path }}</span>
        <span class="pb-meta">{{ editTag.what || 'Reading it, then asking what to change' }}</span>
      </div>
    </div>
  </div>
  <div v-else class="user-col">
    <div class="user-bubble">
      <div v-if="files.length" class="user-files" aria-label="Attached files">
        <FileAttachmentChip v-for="(f, i) in files" :key="msg.id + '-file-' + i"
                            :file="f" clickable @open="openFile(f)" />
      </div>
      <div v-if="images.length" class="user-imgs">
        <img v-for="(u, i) in images" :key="msg.id + '-img-' + i" :src="u"
             class="user-img" alt="attached image" role="button" tabindex="0"
             title="View image" aria-label="View attached image"
             @click="openLightbox(u)" @keydown="onImageKeydown($event, u)" />
      </div>
      <textarea v-if="editing" ref="editArea" v-model="editText" rows="2"
                aria-label="Edit message text" class="user-edit"
                @keydown.stop
                @keydown.enter.exact.prevent="saveEdit"
                @keydown.escape="cancelEdit"></textarea>
      <p v-else-if="contentText" class="user-text">{{ contentText }}</p>
      <div v-if="editing" class="user-edit-actions">
        <button type="button" class="user-cancel" @click="cancelEdit">Cancel</button>
        <button type="button" class="user-save" @click="saveEdit">Save</button>
      </div>
    </div>
    <!-- Version arrows: ‹ n/N › swing this row's CONTENT and the whole
         downstream branch when versions exist. MessageActions (retry/copy/
         save-as-prompt/edit) sits beside them, always visible. -->
    <div class="user-foot">
      <template v-if="versionCount > 1">
        <WsIconButton icon="chevron-left" small label="Previous message"
                      :disabled="versionIndex === 0" @click="chat.goToVersion(versionRoot, -1)" />
        <span class="ver-counter">{{ versionIndex + 1 }}/{{ versionCount }}</span>
        <WsIconButton icon="chevron-right" small label="Next message"
                      :disabled="versionIndex >= versionCount - 1" @click="chat.goToVersion(versionRoot, 1)" />
      </template>
      <MessageActions :msg="msg" variant="user" :streaming="streaming" :run-active="chat.isStreaming" :text="contentText"
                      @edit="startEdit" />
    </div>
  </div>
</template>

<style scoped>
.user-col { display: flex; flex-direction: column; align-items: flex-end; max-width: 85%; }
.user-bubble {
  width: 100%;
  background: var(--ws-surface-100); color: var(--ws-ink);
  border-radius: var(--ws-radius-lg); border-top-right-radius: var(--ws-radius-sm);
  padding: 10px 16px;
}
.user-text { margin: 0; font-size: var(--ws-fs-15); line-height: 1.6; white-space: pre-wrap; overflow-wrap: anywhere; }
.user-imgs { display: flex; flex-wrap: wrap; gap: 8px; margin-bottom: 8px; }
.user-files { display: flex; flex-wrap: wrap; gap: 6px; margin-bottom: 8px; }
.user-img {
  max-height: 192px; border-radius: var(--ws-radius-md);
  border: 1px solid var(--ws-border); cursor: zoom-in; display: block;
}
.user-edit {
  width: 100%; background: transparent; color: var(--ws-ink); border: 0; resize: none;
  font: inherit; font-size: var(--ws-fs-15); line-height: 1.6;
}
.user-edit:focus { outline: none; }
.user-edit-actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 8px; }
.user-cancel {
  border: 0; background: none; padding: 4px 8px; cursor: pointer;
  border-radius: var(--ws-radius-sm); font-size: var(--ws-fs-12); color: var(--ws-muted); font-family: inherit;
  transition: color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.user-cancel:hover { color: var(--ws-ink); background: var(--ws-surface-50); }
.user-save {
  border: 0; padding: 4px 12px; cursor: pointer;
  border-radius: var(--ws-radius-sm); font-size: var(--ws-fs-12); color: var(--ws-on-primary);
  background: var(--ws-primary); font-family: inherit; font-weight: 500;
  transition: background var(--ws-dur-fast) ease;
}
.user-save:hover { background: var(--ws-primary-hover); }

/* Playbook chip — white card, primary-tinted glyph, title + meta (tokens) */
.playbook-chip {
  display: inline-flex; align-items: center; gap: 9px;
  max-width: 352px; padding: 8px 12px;
  background: var(--ws-surface); border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg); border-top-right-radius: var(--ws-radius-sm);
  cursor: default;
}
.pb-glyph {
  width: 32px; height: 32px; flex-shrink: 0; padding: 6px; box-sizing: border-box;
  background: var(--ws-primary-light); color: var(--ws-primary); border-radius: var(--ws-radius-md);
}
.pb-body { display: flex; flex-direction: column; gap: 1px; min-width: 0; }
.pb-title { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; line-height: 1.3; }
.pb-meta { font-size: var(--ws-fs-11); color: var(--ws-muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; line-height: 1.3; }

/* Footer: version arrows + actions, right-aligned under the bubble */
.user-foot { display: flex; align-items: center; justify-content: flex-end; gap: 4px; margin-top: 6px; }
.ver-counter { font-size: var(--ws-fs-12); color: var(--ws-muted); padding: 0 4px; font-weight: 500; font-variant-numeric: tabular-nums; }
</style>
