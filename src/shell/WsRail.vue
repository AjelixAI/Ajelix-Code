<!--
  WsRail — the right utility rail (reference: .right-sidebar, 160px).
  Icon+label nav links over the panel registry; EXCLUSIVE dock: clicking a
  link opens that panel (closes whatever else was docked), clicking the
  active link closes it. Badges on the Tasks link: primary spinner while an
  agent streams, muted dot when the conversation carries open todos.
  ≤1100px: icon-only 48px (native title tooltips carry the names).
  ≤900px: hidden entirely — destinations move into WsTopNav's panels menu.

  Store-free by design: streaming/todo state arrives as props; dock state
  comes from the shell (dockPanel + openDock via useShell).
-->
<script setup>
import { computed } from 'vue';
import { VISIBLE_PANELS } from './registry.js';
import WsIcon from '../ui/WsIcon.vue';
import { useShell } from './useShell.js';
import { useUpdater } from '../utils/updater.js';

defineProps({
  /** Agent currently streaming — Tasks link shows a running spinner. */
  streaming: { type: Boolean, default: false },
  /** Conversation has pending/in-progress todos — Tasks link shows a dot. */
  pendingTodos: { type: Boolean, default: false },
});

const shell = useShell();
const updater = useUpdater();

const settingsTitle = computed(() => {
  if (updater.state.value === 'installed' && updater.availableVersion.value) {
    return `Settings — Update v${updater.availableVersion.value} ready (restart to apply)`;
  }
  if (updater.hasUpdate.value && updater.availableVersion.value) {
    return `Settings — Update v${updater.availableVersion.value} available (Ctrl+,)`;
  }
  return 'Settings (Ctrl+,)';
});

const activeName = computed(() => shell.dockPanel.value);
const runningPlaybooksCount = computed(() => shell?.runningPlaybookIds?.value?.length || 0);

function onNav(name) {
  // openDock already implements toggle: same name → closes.
  shell.openDock(name);
}
</script>

<template>
  <nav class="ws-rail" :class="{ icons: shell.isRailIcons.value }" aria-label="Panels">
    <button v-for="p in VISIBLE_PANELS" :key="p.name" type="button"
            class="ws-rail-link" :class="{ active: activeName === p.name }"
            :aria-pressed="activeName === p.name"
            :title="p.label"
            @click="onNav(p.name)">
      <span class="ws-rail-ico" aria-hidden="true">
        <WsIcon :name="p.icon" :size="14" />
        <!-- live badges: open todos while streaming → spinner; idle open todos → dot -->
        <span v-if="p.name === 'tasks' && streaming && pendingTodos" class="ws-rail-badge ws-rail-badge--spin" aria-hidden="true">
          <span class="ws-spin ws-rail-spinner"></span>
        </span>
        <span v-else-if="p.name === 'tasks' && pendingTodos" class="ws-rail-badge ws-rail-badge--dot" aria-hidden="true"></span>
        <span v-else-if="p.name === 'playbooks' && runningPlaybooksCount > 0" class="ws-rail-badge ws-rail-badge--spin" aria-hidden="true">
          <span class="ws-spin ws-rail-spinner"></span>
        </span>
      </span>
      <span v-if="!shell.isRailIcons.value" class="ws-rail-label">{{ p.label }}</span>
      <span v-if="p.name === 'playbooks' && runningPlaybooksCount > 0 && !shell.isRailIcons.value"
            class="ws-rail-count" :title="`${runningPlaybooksCount} playbook${runningPlaybooksCount > 1 ? 's' : ''} running`">
        {{ runningPlaybooksCount }}
      </span>
    </button>

    <div class="ws-rail-spacer" aria-hidden="true"></div>

    <button type="button"
            class="ws-rail-link ws-rail-settings"
            :class="{ active: shell.settingsOpen.value }"
            :title="settingsTitle"
            @click="shell.openSettings('general')">
      <span class="ws-rail-ico" aria-hidden="true">
        <WsIcon name="sliders-h" :size="14" />
        <span v-if="updater.hasUpdate.value" class="ws-rail-badge ws-rail-badge--update" aria-hidden="true"></span>
      </span>
      <span v-if="!shell.isRailIcons.value" class="ws-rail-label">Settings</span>
    </button>
  </nav>
</template>

<style scoped>
.ws-rail {
  width: var(--ws-rail-w); flex: none;
  padding: 12px 8px;
  display: flex; flex-direction: column; gap: 2px;
  border-left: 1px solid var(--ws-border);
  background: var(--ws-surface);
  user-select: none;
}
.ws-rail-link {
  display: flex; align-items: center; gap: 10px;
  width: 100%; padding: 8px 10px;
  background: none; border: 0; border-radius: var(--ws-radius-sm);
  color: var(--ws-muted); font-size: var(--ws-fs-13);
  cursor: pointer; text-align: left;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.ws-rail-link:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.ws-rail-link.active { background: var(--ws-surface-100); color: var(--ws-ink); font-weight: 500; }
.ws-rail-link:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; }
.ws-rail-ico { position: relative; flex: none; width: 16px; height: 16px; display: inline-grid; place-items: center; color: inherit; }
.ws-rail-label { min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.ws-rail-spacer { flex: 1; }
.ws-rail-settings { margin-top: 6px; padding-top: 9px; border-top: 1px solid var(--ws-border); border-radius: 0 0 var(--ws-radius-sm) var(--ws-radius-sm); }

/* badges float at the icon's top-right, sized for the 14px glyph */
.ws-rail-badge { position: absolute; top: -4px; right: -4px; }
.ws-rail-badge--dot {
  width: 6px; height: 6px; border-radius: 999px;
  background: var(--ws-primary);
}
.ws-rail-badge--update {
  width: 7px; height: 7px; border-radius: 999px;
  background: #f59e0b;
  box-shadow: 0 0 0 1.5px var(--ws-surface);
}
.ws-rail-badge--spin { width: 10px; height: 10px; display: grid; place-items: center; background: var(--ws-surface); border-radius: 999px; }
.ws-rail-count {
  margin-left: auto;
  min-width: 16px;
  height: 16px;
  padding: 0 5px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--ws-primary) 14%, transparent);
  color: var(--ws-primary);
  font-size: 10px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  line-height: 1;
}
.ws-rail-spinner {
  width: 9px; height: 9px; border-radius: 999px; display: inline-block;
  border: 1.5px solid var(--ws-border); border-top-color: var(--ws-primary);
}

/* ≤1100px: icon-only 48px — labels drop, tooltips carry the names */
@media (max-width: 1100px) {
  .ws-rail { width: 48px; padding: 12px 4px; }
  .ws-rail-link { justify-content: center; padding: 8px 0; }
}

/* ≤900px: rail hidden — destinations move into the TopNav panels menu */
@media (max-width: 900px) {
  .ws-rail { display: none; }
}
</style>
