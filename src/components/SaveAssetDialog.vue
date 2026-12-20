<!--
  SaveAssetDialog — name an artifact before saving it to the workspace.

  Saving used to be a bare copy-icon click that always produced "snippet.html":
  the artifact title is often empty, so the filename fell back to a constant.
  This dialog pre-fills a sensible name and lets the user edit it in one step.

  Default-name precedence (no AI call needed — the name is already on disk or
  in the conversation):
    1. the artifact's own title
    2. the first heading in the content (# md, <title>/<h1> for HTML)
    3. the active chat's topic
    4. 'snippet'

  Imperative API: const d = useTemplateRef('d'); await d.value?.open(artifactHash).
-->
<script setup>
import { ref, computed, nextTick, useTemplateRef } from 'vue';
import { WsDialog, WsButton, WsIcon, WsMenu, WsMenuItem } from '../ui/index.js';
import { useChatStore } from '../stores/chat.js';

const chat = useChatStore();
const emit = defineEmits(['saved']);

const visible = ref(false);
const hash = ref('');
const title = ref('');
const ext = ref('txt');
const saving = ref(false);
const error = ref('');
const inputEl = useTemplateRef('inputEl');

// A curated list, NOT a guess. Content sniffing kept misdetecting (Rust read as
// Swift, etc.), so the extension is now a choice the user confirms, with the
// artifact's declared language pre-selected.
const EXTENSIONS = ['html', 'js', 'ts', 'py', 'rb', 'go', 'rs', 'java', 'cs', 'cpp', 'c', 'kt', 'swift', 'php', 'sql', 'sh', 'yaml', 'json', 'css', 'md', 'txt'];

const canSave = computed(() => !!title.value.trim() && !saving.value);

function open(artifactHash, defaultTitle, defaultExt = 'txt') {
  hash.value = artifactHash;
  title.value = defaultTitle;
  ext.value = EXTENSIONS.includes(defaultExt) ? defaultExt : 'txt';
  error.value = '';
  saving.value = false;
  visible.value = true;
  nextTick(() => { inputEl.value?.focus(); inputEl.value?.select(); });
}

async function save() {
  if (!canSave.value) return;
  saving.value = true;
  error.value = '';
  try {
    // Base name may already carry an extension (user typed it); otherwise use
    // the selected one.
    const finalTitle = title.value.trim().includes('.')
      ? title.value.trim()
      : `${title.value.trim()}.${ext.value}`;
    const name = await chat.saveArtifactToWorkspace(hash.value, finalTitle);
    if (name) {
      visible.value = false;
      emit('saved', name);
    } else {
      error.value = 'Could not save — please try again.';
    }
  } finally { saving.value = false; }
}

defineExpose({ open });
</script>

<template>
  <WsDialog :open="visible" title="Save to workspace" width="420px" :dismissible="!saving" @close="visible = false">
    <div class="sa-col">
      <p class="sa-copy">Give the file a name. It lands in the current project's workspace.</p>
      <label class="ws-microlabel" for="sa-title">File name</label>
      <div class="sa-name-row">
        <input id="sa-title" ref="inputEl" v-model="title" class="sa-input"
               placeholder="e.g. sales-dashboard" autocomplete="off"
               @keydown.enter.prevent="save" />
        <WsMenu align="right">
          <template #trigger="{ toggle, open: menuOpen }">
            <button type="button" class="sa-ext" :aria-expanded="menuOpen" aria-label="File extension" @click="toggle">
              <span>.{{ ext }}</span>
              <WsIcon name="chevron-down" :size="12" class="sa-ext-chev" />
            </button>
          </template>
          <template #default="{ close }">
            <div class="sa-ext-list">
              <WsMenuItem v-for="e in EXTENSIONS" :key="e" @click="ext = e; close()">
                <span class="sa-ext-opt">.{{ e }}</span>
                <template #trailing>
                  <WsIcon v-if="ext === e" name="check" :size="12" />
                </template>
              </WsMenuItem>
            </div>
          </template>
        </WsMenu>
      </div>
      <p v-if="error" class="sa-error">{{ error }}</p>
    </div>
    <template #footer>
      <WsButton variant="secondary" :disabled="saving" @click="visible = false">Cancel</WsButton>
      <WsButton variant="primary" :disabled="!canSave" @click="save">
        {{ saving ? 'Saving…' : 'Save to workspace' }}
      </WsButton>
    </template>
  </WsDialog>
</template>

<style scoped>
.sa-col { display: flex; flex-direction: column; gap: 10px; }
.sa-name-row { display: flex; gap: 8px; align-items: stretch; }
.sa-name-row .sa-input { flex: 1 1 0%; min-width: 0; }
.sa-ext {
  flex: none; display: inline-flex; align-items: center; gap: 6px; padding: 8px 10px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink); cursor: pointer;
  font-size: var(--ws-fs-13); font-family: var(--ws-font-mono);
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.sa-ext:hover { background: var(--ws-surface-50); }
.sa-ext:focus-visible, .sa-ext[aria-expanded="true"] { border-color: var(--ws-primary); outline: none; }
.sa-ext-chev { color: var(--ws-muted); }
.sa-ext-list { max-height: 220px; overflow-y: auto; min-width: 110px; }
.sa-ext-opt { font-family: var(--ws-font-mono); font-size: var(--ws-fs-12); }
.sa-copy { margin: 0; font-size: var(--ws-fs-13); color: var(--ws-muted); line-height: 1.5; }
.sa-input {
  width: 100%; padding: 8px 12px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease;
}
.sa-input:focus { border-color: var(--ws-primary); outline: none; }
.sa-hint { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-muted); }
.sa-error { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-error); }
</style>
