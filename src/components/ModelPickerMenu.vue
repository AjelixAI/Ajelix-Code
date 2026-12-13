<!--
  ModelPickerMenu — searchable, provider-grouped model selector built on WsMenu.
  Always pins Ajelix Cloud on top, followed by other providers alphabetically.
  Shared between ChatComposer (quiet pill trigger) and AgentEditorDialog (full-width select trigger).
-->
<script setup>
import { computed, nextTick, ref, watch } from 'vue';
import { WsIcon, WsMenu, WsMenuItem } from '../ui/index.js';
import { groupModelsByProvider } from '../utils/modelGroups.js';

const props = defineProps({
  models: { type: Array, default: () => [] },
  modelValue: { type: String, default: '' },
  allowReset: { type: Boolean, default: false },
  resetLabel: { type: String, default: 'Agent default' },
  resetHint: { type: String, default: 'Reset override' },
  align: { type: String, default: 'left' },
  searchPlaceholder: { type: String, default: 'Search models…' },
  fullWidth: { type: Boolean, default: false },
});

const emit = defineEmits(['select']);

const menuOpen = ref(false);
const query = ref('');
const searchInput = ref(null);

const groups = computed(() => groupModelsByProvider(props.models, query.value));
const totalVisible = computed(() => groups.value.reduce((n, g) => n + g.models.length, 0));
const showGroupHeaders = computed(() => groups.value.length > 1 || (groups.value.length === 1 && !groups.value[0].isAjelix));

watch(menuOpen, async (open) => {
  if (open) {
    query.value = '';
    await nextTick();
    searchInput.value?.focus?.({ preventScroll: true });
  } else {
    query.value = '';
  }
});

function pick(id, close) {
  close();
  emit('select', id);
}

function onSearchEnter(close) {
  const first = groups.value[0]?.models?.[0];
  if (first) pick(first.id, close);
}
</script>

<template>
  <div :class="fullWidth ? 'mp-full' : 'mp-inline'">
  <WsMenu v-model:open="menuOpen" :align="align">
    <template #trigger="{ toggle, open }">
      <slot name="trigger" :toggle="toggle" :open="open" />
    </template>
    <template #default="{ close }">
      <div class="mp-panel">
        <div class="mp-search-wrap">
          <WsIcon name="search" :size="12" class="mp-search-icon" />
          <input
            ref="searchInput"
            v-model="query"
            type="text"
            class="mp-search"
            :placeholder="searchPlaceholder"
            aria-label="Search models"
            @keydown.enter.prevent="onSearchEnter(close)"
          />
          <button
            v-if="query"
            type="button"
            class="mp-search-clear"
            aria-label="Clear model search"
            @click="query = ''; searchInput?.focus()"
          >
            <WsIcon name="x" :size="11" />
          </button>
        </div>

        <div class="mp-list">
          <WsMenuItem v-if="allowReset && !query" @click="pick(null, close)">
            <span class="mp-opt">
              <span class="mp-opt-label">{{ resetLabel }}</span>
              <span class="mp-opt-hint">{{ resetHint }}</span>
            </span>
          </WsMenuItem>

          <div v-if="!totalVisible" class="mp-empty">
            No matching models
          </div>

          <template v-for="(g, gi) in groups" :key="g.provider">
            <div v-if="gi > 0 || (allowReset && !query)" class="mp-sep" role="separator" />
            <div v-if="showGroupHeaders" class="mp-group-hdr">
              {{ g.provider }}
            </div>
            <WsMenuItem
              v-for="m in g.models"
              :key="m.id"
              :data-model-id="m.id"
              @click="pick(m.id, close)"
            >
              <span class="mp-opt">
                <span class="mp-opt-label">{{ m.displayName || m.id }}</span>
                <span v-if="m.displayName && m.displayName !== m.id" class="mp-opt-id">{{ m.id }}</span>
              </span>
              <template #trailing>
                <WsIcon v-if="modelValue === m.id" name="check" :size="12" />
              </template>
            </WsMenuItem>
          </template>
        </div>
      </div>
    </template>
  </WsMenu>
  </div>
</template>

<style scoped>
.mp-inline {
  display: inline-flex;
  min-width: 0;
}
.mp-full {
  display: flex;
  width: 100%;
}
.mp-full :deep(.ws-menu-anchor) {
  display: flex;
  width: 100%;
}
.mp-panel {
  display: flex;
  flex-direction: column;
  width: 276px;
  max-width: calc(100vw - 24px);
}
.mp-search-wrap {
  position: relative;
  display: flex;
  align-items: center;
  padding: 4px 4px 6px;
  border-bottom: 1px solid var(--ws-border);
  margin-bottom: 4px;
}
.mp-search-icon {
  position: absolute;
  left: 12px;
  color: var(--ws-muted);
  pointer-events: none;
}
.mp-search {
  width: 100%;
  height: 28px;
  padding: 0 24px 0 26px;
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-sm);
  background: var(--ws-surface);
  color: var(--ws-ink);
  font-size: var(--ws-fs-12);
  font-family: var(--ws-font-ui);
  outline: none;
  transition: border-color var(--ws-dur-fast) ease;
}
.mp-search:focus {
  border-color: var(--ws-primary);
}
.mp-search::placeholder {
  color: var(--ws-muted);
}
.mp-search-clear {
  position: absolute;
  right: 9px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 16px;
  height: 16px;
  border: 0;
  border-radius: var(--ws-radius-sm);
  background: transparent;
  color: var(--ws-muted);
  cursor: pointer;
}
.mp-search-clear:hover {
  color: var(--ws-ink);
  background: var(--ws-hover);
}
.mp-list {
  max-height: 280px;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
}
.mp-sep {
  height: 1px;
  background: var(--ws-border);
  margin: 4px 6px;
}
.mp-group-hdr {
  padding: 5px 10px 3px;
  font-size: 10px;
  font-weight: 600;
  letter-spacing: 0.05em;
  text-transform: uppercase;
  color: var(--ws-muted);
  user-select: none;
}
.mp-opt {
  display: flex;
  flex-direction: column;
  min-width: 0;
  gap: 1px;
}
.mp-opt-label {
  font-size: var(--ws-fs-13);
  color: var(--ws-ink);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.mp-opt-id,
.mp-opt-hint {
  font-size: var(--ws-fs-11);
  color: var(--ws-muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.mp-opt-id {
  font-family: var(--ws-font-mono);
}
.mp-empty {
  padding: 14px 10px;
  text-align: center;
  font-size: var(--ws-fs-12);
  color: var(--ws-muted);
}
</style>
