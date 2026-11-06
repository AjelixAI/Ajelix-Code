<script setup>
// PromptLibraryPanel — the ONE prompt-picker surface, hosted in a PrimeVue
// Popover (anchored to the composer's library button). TWO-TIER library:
//   Mine     = scope:user rows (private to me)
//   Company  = scope:org rows (authors shared them; whole org reads)
// Rows are DB-persisted (PromptTemplateEntity, [MultiTenant]); share/unshare
// is the author's or org-admin's beat via POST /:id/share { shared }.
// Full CRUD lives IN this panel (New prompt, edit, delete).
// Keyboard: type to search, up/down to move, Enter inserts, Esc closes.
import { ref, computed, watch, nextTick, useTemplateRef, useId } from 'vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';
import Popover from 'primevue/popover';
import { emitGlobalToast } from '../utils/globalToast.js';
import { useConfirm } from 'primevue/useconfirm';
import { useChatStore } from '../stores/chat.js';
import { usePromptLibrary, filterPrompts } from '../composables/usePromptLibrary.js';
import { WsIcon, WsInput, WsIconButton } from '../ui/index.js';
import UiSpinner from './UiSpinner.vue';

const emit = defineEmits(['pick', 'closed']);
defineProps({ label: { type: String, default: 'Prompt library' } });

const chat = useChatStore();
const confirmSvc = useConfirm();
const lib = usePromptLibrary();
// Template unwrap contract: refs nested inside the plain object  do NOT
// auto-unwrap in templates (only setup-top-level refs do). Alias them here;
// otherwise v-if="libLoading" tests the Ref OBJECT itself — always truthy
// — which pinned the syncing badge on forever (and silenced the empty state).
const libLoading = lib.loading;
const libError = lib.error;
const search = ref('');
const tab = ref('Mine');
const searchId = useId();
const listId = useId();
const activeIdx = ref(0);
const inputEl = useTemplateRef('inputEl');
const pop = useTemplateRef('pop');

// in-panel CRUD: New / Edit live here (delete is a row control)
const editor = ref(null);
const editorTitle = ref('');
const editorBody = ref('');
const editorBusy = ref(false);
function openEditor(entry) {
  editor.value = entry ? { id: entry.id } : {};
  editorTitle.value = entry?.title || '';
  editorBody.value = entry?.body || '';
}
async function commitEditor() {
  if (!editor.value || editorBusy.value) return;
  const t = editorTitle.value.trim();
  const b = editorBody.value.trim();
  if (!t || !b) return;
  editorBusy.value = true;
  try {
    if (editor.value.id) await lib.update(editor.value.id, t, b);
    else { await lib.add(t, b, 'Mine'); lib.noteRecent(t); }
    emitGlobalToast({ severity: 'success', summary: editor.value.id ? 'Prompt updated' : 'Prompt saved', detail: t, life: 3500 });
    editor.value = null;
    nextTick(() => focusSearch());
  } catch (e) {
    emitGlobalToast({ severity: 'error', summary: 'Save failed', detail: 'Could not save the prompt — please contact your administrator.', life: 6000 });
  } finally {
    editorBusy.value = false;
  }
}

// The template ref points at the WsInput COMPONENT — the native <input>
// hangs off $el (PrimeVue's InputText pattern from the pre-rewrite file).
function focusSearch() {
  const el = inputEl.value?.$el instanceof HTMLElement ? inputEl.value.$el : null;
  if (!el) return;
  el.focus();
}

const TABS = computed(() => [
  { key: 'Mine', label: 'Mine', count: lib.mine.value.length },
  { key: 'Company', label: 'Company', count: lib.shared.value.length },
]);

const poolByTab = computed(() => {
  return tab.value === 'Mine' ? lib.mine.value : lib.shared.value;
});

const items = computed(() => filterPrompts(poolByTab.value, search.value));

// clamp selection when the filtered list shrinks under the cursor
watch(items, (list) => { if (activeIdx.value >= list.length) activeIdx.value = Math.max(0, list.length - 1); });

function open(event, opts = {}) {
  search.value = '';
  activeIdx.value = 0;
  // DB is the source of truth: hydrate on every open (cheap single GET;
  // also re-syncs on org switch because the server scopes by resolved org).
  lib.ensureLoaded(chat.activeProject?.orgId ?? null);
  // Anchor per the typed Popover contract: show(event, target?). PrimeVue
  // defers the overlay render (v-if visible), so the panel's own refs are
  // null on first open — the anchor must be an EXTERNAL element. Three
  // shapes reach this function:
  //   1. Button click  -> real event, currentTarget = the button
  //   2. Slash keydown -> real event, currentTarget = the textarea
  //   3. Composer wrap -> plain object { target: composerRoot }
  // NEVER call show() with a shapeless event: show() dereferences
  // event.currentTarget, and a shapeless one throws TypeError (the invisible
  // crash behind "composer loses focus, nothing opens"). Rule: if the event
  // carries NO usable element, walk the wrap.target; if STILL nothing, no-op
  // instead of crashing.
  const isElement = (x) => x instanceof globalThis.Element;
  const anchorEl =
    (event && isElement(event.currentTarget) && event.currentTarget) ||
    (event && isElement(event.target) && event.target) ||
    null;
  if (anchorEl) {
    pop.value.show(event, anchorEl);
  }
  // No usable anchor anywhere: no-op, never crash. (The old fallback branch
  // re-tested the same isElement condition it had just failed — dead code.)
  // Focus policy: the button path wants the caret in the search box; the
  // slash path (user mid-typing) MUST leave the caret in the composer —
  // the panel rides along and closes on the next keystroke.
  if (opts.stealFocus !== false) nextTick(() => focusSearch());
}

function close() {
  pop.value.hide();
}

function pick(entry) {
  lib.noteRecent(entry.title);
  emit('pick', entry);
  pop.value.hide();
}

async function toggleShare(entry, shared) {
  try {
    await lib.setShared(entry.id, shared);
    emitGlobalToast({ severity: 'success', summary: shared ? 'Shared with company' : 'Removed from company', detail: entry.title, life: 3500 });
  } catch (e) {
    emitGlobalToast({ severity: 'error', summary: 'Share failed', detail: 'Could not share the prompt — please contact your administrator.', life: 6000 });
  }
}

function removeMine(entry) {
  confirmSvc.require({
    header: 'Delete prompt',
    message: `Delete "${entry.title}"? This cannot be undone.`,
    acceptLabel: 'Delete', rejectLabel: 'Cancel',
    accept: async () => {
      try {
        await lib.remove(entry.id);
        emitGlobalToast({ severity: 'success', summary: 'Deleted', detail: entry.title, life: 3000 });
      } catch (e) {
        emitGlobalToast({ severity: 'error', summary: 'Delete failed', detail: 'Could not delete the prompt — please contact your administrator.', life: 6000 });
      }
    },
  });
}

function move(delta) {
  if (!items.value.length) return;
  activeIdx.value = Math.min(items.value.length - 1, Math.max(0, activeIdx.value + delta));
  nextTick(() => pop.value.$el?.querySelector('[data-active="true"]')?.scrollIntoView({ block: 'nearest' }));
}

function onListKeydown(e) {
  if (e.key === 'ArrowDown') { e.preventDefault(); move(1); }
  else if (e.key === 'ArrowUp') { e.preventDefault(); move(-1); }
  else if (e.key === 'Enter') { e.preventDefault(); const it = items.value[activeIdx.value]; if (it) pick(it); }
  else if (e.key === 'Escape') { if (editor.value) editor.value = null; else pop.value.hide(); }
}

const rowActive = (i) => i === activeIdx.value;
defineExpose({ open, close });
</script>
<template>
  <Popover ref="pop" class="prompt-pop" @hide="emit('closed')" :pt="{ root: { style: 'width: min(92vw, 25rem); max-height: 62vh;' } }">
    <div class="pl-head">
      <span class="pl-title">{{ label }}</span>
      <div class="pl-head-right">
        <span v-if="libLoading" class="pl-syncing">
          <UiSpinner :size="12" />
          syncing
        </span>
        <button v-if="!editor && tab === 'Mine'" type="button" class="pl-new" @click="openEditor(null)">
          <WsIcon name="plus" :size="14" />
          New prompt
        </button>
      </div>
    </div>

    <!-- Inline editor (create + edit) — CRUD stays in the same surface -->
    <form v-if="editor" class="pl-editor" @submit.prevent="commitEditor">
      <WsInput v-model="editorTitle" placeholder="Prompt name" aria-label="Prompt name" />
      <WsInput v-model="editorBody" multiline :rows="5" placeholder="Prompt text…" aria-label="Prompt text" />
      <div class="pl-editor-actions">
        <button type="button" class="pl-btn-text" @click="editor = null">Cancel</button>
        <button type="submit" class="pl-btn-primary"
                :disabled="editorBusy || !editorTitle.trim() || !editorBody.trim()">
          {{ editorBusy ? 'Saving…' : (editor.id ? 'Save changes' : 'Save prompt') }}
        </button>
      </div>
    </form>

    <div v-show="!editor">
      <!-- Search on top: one trustworthy input, no tab hunting -->
      <div class="pl-search">
        <WsIcon class="pl-search-icon" name="search" :size="14" />
        <WsInput :id="searchId" ref="inputEl" v-model="search" role="combobox" :aria-controls="listId"
                 aria-expanded="true" aria-autocomplete="list" placeholder="Search prompts…" />
      </div>

      <!-- Tier tabs: Mine / Company (the two-tier contract), underline style -->
      <div class="pl-tabs" role="tablist" aria-label="Library tiers">
        <button v-for="t in TABS" :key="t.key" type="button" role="tab" :aria-selected="tab === t.key"
                class="pl-tab" :class="{ active: tab === t.key }"
                @click="tab = t.key; activeIdx = 0">
          {{ t.label }}
          <span class="pl-tab-count">{{ t.count }}</span>
        </button>
      </div>

      <div v-if="libError" class="pl-error">
        {{ libError }}
        <button class="pl-retry" @click="lib.refresh()">Retry</button>
      </div>

      <!-- Rows -->
      <div :id="listId" class="pl-rows" role="listbox" @keydown="onListKeydown">
        <WsPanelEmpty v-if="!items.length && !libLoading" icon="lightbulb"
                      :label="tab === 'Company' ? 'Nothing shared with the company yet' : 'No saved prompts yet'"
                      :hint="tab === 'Company' ? 'Save one from a chat answer and press “Share”' : ''" />

        <div v-for="(entry, i) in items" :key="entry.id" role="option" :aria-selected="rowActive(i)" :data-active="rowActive(i)"
             class="pl-row" :class="{ active: rowActive(i) }"
             tabindex="-1"
             @click="pick(entry)"
             @mousemove="activeIdx = i">
          <span class="pl-row-glyph" aria-hidden="true">
            <WsIcon name="code" :size="14" />
          </span>
          <div class="pl-row-main">
            <div class="pl-row-titleline">
              <span class="pl-row-title ws-truncate">{{ entry.title }}</span>
              <span v-if="entry.cat && entry.cat !== 'Mine'" class="pl-row-cat">{{ entry.cat }}</span>
            </div>
            <span class="pl-row-body ws-truncate">{{ (entry.body || '').split('\n')[0] }}</span>
          </div>

          <!-- Row controls (Mine: edit/share/delete; Company+mine: unshare) -->
          <span v-if="tab === 'Mine'" class="pl-row-actions">
            <WsIconButton small icon="pencil" label="Edit prompt" :aria-label="'Edit ' + entry.title" @click.stop="openEditor(entry)" />
            <WsIconButton small icon="share-alt" label="Share with company" :aria-label="'Share ' + entry.title + ' with the company'" @click.stop="toggleShare(entry, true)" />
            <WsIconButton small danger icon="trash" label="Delete" :aria-label="'Delete ' + entry.title" @click.stop="removeMine(entry)" />
          </span>
          <span v-else-if="tab === 'Company' && entry.mine" class="pl-row-actions">
            <WsIconButton small icon="share-alt" label="Remove from company (unshare)" :aria-label="'Unshare ' + entry.title" @click.stop="toggleShare(entry, false)" />
          </span>
        </div>
      </div>
    </div>
  </Popover>
</template>

<style>
/* Height chain: the ROOT popover box is position:absolute height:auto,
   capped by max-height:62vh. NEVER flex-base the content wrapper to 0 —
   with an indefinite parent that resolves to 0px height + overflow:hidden
   = an invisible overlay that still steals focus (real-browser-only:
   layout collapse does not happen in happy-dom). The rows list below owns
   the ONLY bounded scroll (max-height + overflow-y-auto). */
.prompt-pop .p-popover-content {
  padding: 0;
  /* NO flex-basing here: .p-popover is position:absolute -> height:auto ->
     a bounded flex child (flex-basis 0) resolves to 0px and with
     overflow:hidden becomes THE invisible overlay. The rows list inside
     keeps its own bounded scroll (max-height + overflow-y). */
}
/* Rows = the ONLY bounded scroller: cap by the same 62vh budget the root
   declares; 62vh minus a small allowance for search+tabs+footer keeps rows
   visibly scrollable instead of pushing the panel past the cap. */
.prompt-pop .pl-rows {
  max-height: calc(62vh - 8.5rem);
  overflow-y: auto; overflow-x: hidden;
}
/* Surface card: r10, hairline, menu shadow, 6px padding (the .ws-menu look). */
.prompt-pop {
  background: var(--ws-surface);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg);
  box-shadow: var(--ws-shadow-menu);
  padding: 6px;
  font-family: var(--ws-font-ui);
}
.prompt-pop::before { display: none; }

/* ≤640px: bottom sheet (WsMenu/WsDialog sheet pattern) — the Popover
   INSTANCE and behavior are untouched, only the box moves. */
@media (max-width: 640px) {
  .prompt-pop.p-popover {
    left: 8px !important; right: 8px !important; bottom: calc(8px + env(safe-area-inset-bottom, 0px)) !important;
    top: auto !important; margin: 0 !important;
    width: auto !important;
    transform: none !important;
  }
  .prompt-pop .pl-rows { max-height: 50dvh; }
}
@media (prefers-reduced-motion: reduce) { .prompt-pop * { transition: none !important; } }
</style>

<style scoped>
.pl-head { display: flex; align-items: center; justify-content: space-between; padding: 6px 8px 4px; }
.pl-title { font-size: var(--ws-fs-11); font-weight: 600; letter-spacing: .06em; text-transform: uppercase; color: var(--ws-muted); }
.pl-head-right { display: flex; align-items: center; gap: 6px; }
.pl-syncing { display: inline-flex; align-items: center; gap: 4px; font-size: var(--ws-fs-11); color: var(--ws-muted); }
.pl-new {
  display: inline-flex; align-items: center; gap: 4px; padding: 2px 6px;
  border: 0; border-radius: var(--ws-radius-sm); background: none; cursor: pointer;
  font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-primary);
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.pl-new:hover { background: color-mix(in srgb, var(--ws-primary) 8%, transparent); color: var(--ws-primary-hover); }
.pl-new:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 1px; }

.pl-editor { display: flex; flex-direction: column; gap: 8px; padding: 4px 8px 8px; }
.pl-editor-actions { display: flex; align-items: center; justify-content: flex-end; gap: 8px; }
.pl-btn-text {
  height: 24px; padding: 0 10px; border: 0; border-radius: var(--ws-radius-sm);
  background: none; cursor: pointer;
  font-size: var(--ws-fs-12); font-weight: 500; color: var(--ws-muted);
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.pl-btn-text:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.pl-btn-primary {
  height: 28px; padding: 0 14px; border: 0; border-radius: var(--ws-radius-md);
  background: var(--ws-primary); color: var(--ws-on-primary); cursor: pointer;
  font-size: var(--ws-fs-13); font-weight: 500;
  transition: opacity var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease;
}
.pl-btn-primary:hover { background: var(--ws-primary-hover); }
.pl-btn-primary:disabled { opacity: .4; cursor: not-allowed; }

.pl-search { position: relative; padding: 0 8px 8px; }
.pl-search-icon { position: absolute; left: 20px; top: 50%; transform: translateY(calc(-50% - 4px)); color: var(--ws-muted); pointer-events: none; }
/* WsInput's class does not fall through (scoped data-attr misses the child
   root), so pad the native input via :deep on the wrapper. */
.pl-search :deep(input) { padding-left: 32px; }

.pl-tabs { display: flex; align-items: center; gap: 2px; padding: 0 8px; border-bottom: 1px solid var(--ws-border); margin-bottom: 4px; }
.pl-tab {
  padding: 4px 8px 6px; border: 0; background: none; cursor: pointer; position: relative;
  font-size: var(--ws-fs-12); font-weight: 500; color: var(--ws-muted);
  transition: color var(--ws-dur-fast) ease;
}
.pl-tab:hover { color: var(--ws-ink); }
.pl-tab.active { color: var(--ws-primary); font-weight: 600; }
/* 2px primary underline on the active tab (dashboard tab pattern) */
.pl-tab.active::after {
  content: ''; position: absolute; left: 0; right: 0; bottom: -1px; height: 2px;
  background: var(--ws-primary); border-radius: 1px;
}
.pl-tab-count { font-size: var(--ws-fs-11); font-variant-numeric: tabular-nums; color: var(--ws-muted); margin-left: 2px; }
.pl-tab.active .pl-tab-count { color: var(--ws-primary); }

.pl-error { padding: 4px 8px 8px; font-size: var(--ws-fs-11); color: var(--ws-error); }
.pl-retry { margin-left: 4px; border: 0; background: none; padding: 0; cursor: pointer; color: var(--ws-primary); font-size: var(--ws-fs-11); }
.pl-retry:hover { text-decoration: underline; }



.pl-row {
  display: flex; align-items: flex-start; gap: 10px;
  margin: 0 2px; padding: 8px; border-radius: var(--ws-radius-sm);
  cursor: pointer; color: var(--ws-muted);
  transition: background var(--ws-dur-fast) ease;
}
.pl-row:hover, .pl-row.active { background: var(--ws-surface-50); color: var(--ws-ink); }
.pl-row-glyph {
  flex: none; display: grid; place-items: center; margin-top: 1px;
  width: 22px; height: 22px; border-radius: var(--ws-radius-sm);
  background: color-mix(in srgb, var(--ws-primary) 8%, transparent); color: var(--ws-primary);
}
.pl-row-main { flex: 1; min-width: 0; }
.pl-row-titleline { display: flex; align-items: center; gap: 8px; min-width: 0; }
.pl-row-title { flex: 0 1 auto; font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); }
.pl-row-cat { flex: none; font-size: var(--ws-fs-11); text-transform: uppercase; letter-spacing: .05em; color: var(--ws-muted); }
.pl-row-body { display: block; font-size: var(--ws-fs-11); color: var(--ws-muted); margin-top: 1px; }
.pl-row-actions {
  display: inline-flex; align-items: center; gap: 2px; flex: none;
  opacity: 0; transition: opacity var(--ws-dur-fast) ease;
}
.pl-row:hover .pl-row-actions, .pl-row:focus-within .pl-row-actions { opacity: 1; }
/* touch: controls always visible (no hover to reveal them) */
@media (hover: none) { .pl-row-actions { opacity: 1; } .pl-row { min-height: 44px; } }
</style>
