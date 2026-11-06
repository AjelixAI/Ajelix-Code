<!--
  LabDashboard — DEV-ONLY parity fixture (route /lab, gated in router.js by
  import.meta.env.DEV). Renders the shell surfaces with the exact content of
  interactive_workspace_dashboard.html so a screenshot diff can be taken
  against the reference at the same viewport.

  Presentational only: props in, no store reads. Real shell components are
  used (WsSidebar, WsTopNav, WsRail) once they exist; until then this file
  hosts the inline stand-ins it needs for parity measurement.
-->
<script setup>
import { reactive, ref } from 'vue';
import WsIcon from '../ui/WsIcon.vue';
import WsCollapse from '../ui/WsCollapse.vue';
import WsStatusIcon from '../ui/WsStatusIcon.vue';
import WsChip from '../ui/WsChip.vue';

const state = reactive({
  projectName: 'Default project',
  projectInitial: 'D',
  conversation: 'Excel File Template Request',
  agent: 'General agent',
  user: 'Platform Admin',
  chats: [
    'Excel File Template Request',
    'Build Excel File Template',
    'Dental Clinic Website Playbook',
    'Assistant Capabilities Overview',
    'Powerful Excel Revenue Forecasting',
  ],
  activeChat: 'Excel File Template Request',
  theme: 'light',
});

const RAIL = [
  { view: 'Workspace', icon: 'folder' },
  { view: 'Tasks', icon: 'check-circle' },
  { view: 'Skills', icon: 'bolt' },
  { view: 'Playbooks', icon: 'book' },
  { view: 'Knowledge', icon: 'database' },
  { view: 'MCP', icon: 'server' },
  { view: 'Agents', icon: 'users' },
];
const railView = ref('Workspace');

const steps = [
  { status: 'done', verb: 'Asked', target: 'Excel template → Budget tracker', dur: '8.2s',
    open: false,
    body: 'q' },
  { status: 'done', verb: 'Created', target: 'build_budget.py', dur: '4.9s',
    open: true,
    code: `from openpyxl import Workbook
wb = Workbook()
ws = wb.active
ws.title = "Summary"
wb.save("budget_tracker.xlsx")` },
  { status: 'done', verb: 'Executed', target: 'python build_budget.py', dur: '5.9s',
    open: false,
    code: 'Successfully generated budget_tracker.xlsx (3 sheets, formulas verified).' },
];
const groupOpen = ref(true);
const toggled = reactive({});
function toggleStep(i) { toggled[i] = !toggled[i]; }

</script>

<template>
  <div class="lab">
    <!-- ── Left sidebar (reference .sidebar) ── -->
    <aside class="lab-sidebar">
      <div class="lab-side-head">
        <div class="lab-proj" role="button" tabindex="0">
          <span class="lab-proj-badge">{{ state.projectInitial }}</span>
          <span class="lab-proj-info">
            <b>{{ state.projectName }}</b>
            <small>Current workspace</small>
          </span>
          <WsIcon name="chevron-down" :size="12" style="color: var(--ws-muted)" />
        </div>
        <button type="button" class="lab-newchat"><WsIcon name="plus" :size="14" /> New chat</button>
      </div>
      <div class="lab-side-search">
        <WsIcon name="search" :size="14" />
        <input type="text" placeholder="Search chats..." aria-label="Search chats" />
      </div>
      <div class="lab-chatlist">
        <span class="ws-microlabel lab-sectitle">Recent conversations</span>
        <button v-for="(c, i) in state.chats" :key="c" type="button" class="lab-chatitem"
                :class="{ active: c === state.activeChat }">{{ c }}</button>
      </div>
    </aside>

    <!-- ── Main stage ── -->
    <main class="lab-stage">
      <header class="lab-topnav">
        <div class="lab-nav-left">
          <span>{{ state.projectName }}</span>
          <span>·</span>
          <span class="lab-nav-current">{{ state.conversation }}</span>
        </div>
        <div class="lab-nav-right">
          <div class="lab-agentmode">{{ state.agent }} <WsIcon name="angle-down" :size="12" /></div>
          <div class="lab-userprofile">
            <span class="lab-avatar">P</span>
            <span>{{ state.user }}</span>
            <WsIcon name="chevron-down" :size="12" style="color: var(--ws-muted)" />
          </div>
        </div>
      </header>

      <div class="lab-canvas">
        <div class="lab-canvas-inner">
          <!-- the tool group (reference .group) -->
          <div class="lab-group" data-open="true" data-state="done">
            <button type="button" class="lab-ghead" @click="groupOpen = !groupOpen">
              <WsStatusIcon state="done" :size="14" />
              <span class="lab-summary"><b>Worked for 19s</b> · 3 steps completed</span>
              <svg class="ws-chev" :data-open="String(groupOpen)" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3.5l4.5 4.5L6 12.5" /></svg>
            </button>
            <div class="lab-progress"><i style="width: 100%" /></div>
            <WsCollapse :open="groupOpen">
              <div class="lab-steps">
                <div v-for="(s, i) in steps" :key="s.verb" class="lab-step" :data-status="s.status" :data-open="String(s.open)">
                  <button type="button" class="lab-row" @click="toggleStep(i)">
                    <WsStatusIcon state="done" :size="14" />
                    <span class="lab-verb">{{ s.verb }}</span>
                    <WsChip class="lab-target">{{ s.target }}</WsChip>
                    <span class="lab-spacer" />
                    <small class="lab-dur">{{ s.dur }}</small>
                    <svg class="ws-chev" :data-open="String(!!s.open)" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3.5l4.5 4.5L6 12.5" /></svg>
                  </button>
                  <WsCollapse :open="!!s.open">
                    <div class="lab-body">
                      <p v-if="s.body === 'q'" class="lab-qtitle">What kind of Excel template do you need?</p>
                      <ul v-if="s.body === 'q'" class="lab-opts">
                        <li class="lab-opt" data-on="true"><span class="lab-radio" /><div><b>Budget tracker</b><span>Income, expenses, and summary charts</span></div></li>
                      </ul>
                      <pre v-else class="lab-code"><code>{{ s.code }}</code></pre>
                    </div>
                  </WsCollapse>
                </div>
              </div>
            </WsCollapse>
          </div>
        </div>
      </div>

      <footer class="lab-inputfooter">
        <div class="lab-inputcontainer">
          <textarea rows="1" class="lab-prompt" placeholder="Ask anything or prompt the agent..." aria-label="Prompt"></textarea>
          <div class="lab-inputactions">
            <div class="lab-actions-left">
              <button type="button" class="lab-toolicon" aria-label="Attach file"><WsIcon name="paperclip" :size="14" /></button>
              <button type="button" class="lab-toolicon" aria-label="Model tools"><WsIcon name="box" :size="14" /></button>
            </div>
            <div class="lab-actions-right">
              <button type="button" class="lab-toolicon" aria-label="Voice dictation"><WsIcon name="microphone" :size="14" /></button>
              <button type="button" class="lab-send" aria-label="Send message"><WsIcon name="arrow-up" :size="14" /></button>
            </div>
          </div>
        </div>
      </footer>
    </main>

    <!-- ── Right rail (reference .right-sidebar) ── -->
    <nav class="lab-rail">
      <button v-for="r in RAIL" :key="r.view" type="button" class="lab-navlink"
              :class="{ active: railView === r.view }" @click="railView = r.view">
        <WsIcon :name="r.icon" :size="14" /> {{ r.view }}
      </button>
    </nav>
  </div>
</template>

<style scoped>
/* Parity geometry: these rules must mirror the reference dashboard 1:1. */
.lab { display: flex; height: 100vh; width: 100vw; overflow: hidden; background: var(--ws-bg); color: var(--ws-ink); }
.lab-sidebar { width: var(--ws-sidebar-w); background: var(--ws-surface); border-right: 1px solid var(--ws-border); display: flex; flex-direction: column; flex: none; user-select: none; }
.lab-side-head { padding: 12px; border-bottom: 1px solid var(--ws-border); }
.lab-proj { display: flex; align-items: center; gap: 8px; padding: 6px 8px; border-radius: var(--ws-radius-md); cursor: pointer; transition: background .15s ease; }
.lab-proj:hover { background: var(--ws-surface-50); }
.lab-proj-badge { width: 22px; height: 22px; background: var(--ws-primary); color: #fff; border-radius: 4px; display: grid; place-items: center; font-weight: 600; font-size: var(--ws-fs-12); flex: none; }
.lab-proj-info { flex: 1; min-width: 0; display: flex; flex-direction: column; line-height: 1.2; }
.lab-proj-info b { font-size: var(--ws-fs-13); font-weight: 500; }
.lab-proj-info small { font-size: var(--ws-fs-12); color: var(--ws-muted); }
.lab-newchat { margin-top: 8px; width: 100%; display: flex; align-items: center; justify-content: center; gap: 6px; height: 32px; background: var(--ws-surface-50); border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md); font-weight: 500; cursor: pointer; transition: all .15s ease; }
.lab-newchat:hover { background: var(--ws-surface-150); border-color: var(--ws-muted); }
.lab-side-search { padding: 10px 12px; display: flex; align-items: center; gap: 8px; color: var(--ws-muted); border-bottom: 1px solid var(--ws-border); }
.lab-side-search input { border: 0; background: none; outline: none; font: inherit; font-size: var(--ws-fs-13); width: 100%; color: inherit; }
.lab-chatlist { flex: 1; overflow-y: auto; overflow-x: hidden; padding: 8px; display: flex; flex-direction: column; gap: 2px; }
.lab-sectitle { padding: 6px 8px; }
.lab-chatitem { width: 100%; text-align: left; background: none; border: 0; padding: 7px 10px; border-radius: var(--ws-radius-sm); color: var(--ws-muted); cursor: pointer; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; transition: background .1s ease, color .1s ease; }
.lab-chatitem:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.lab-chatitem.active { background: var(--ws-surface-100); color: var(--ws-ink); font-weight: 500; }

.lab-stage { flex: 1; display: flex; flex-direction: column; min-width: 0; background: var(--ws-surface); position: relative; }
.lab-topnav { height: var(--ws-topnav-h); padding: 0 20px; border-bottom: 1px solid var(--ws-border); display: flex; align-items: center; justify-content: space-between; flex: none; }
.lab-nav-left { display: flex; align-items: center; gap: 8px; color: var(--ws-muted); }
.lab-nav-current { color: var(--ws-ink); font-weight: 500; }
.lab-nav-right { display: flex; align-items: center; gap: 16px; }
.lab-agentmode { color: var(--ws-muted); cursor: pointer; display: flex; align-items: center; gap: 4px; padding: 4px 8px; border-radius: var(--ws-radius-sm); transition: background .15s ease; }
.lab-agentmode:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.lab-userprofile { display: flex; align-items: center; gap: 8px; font-weight: 500; cursor: pointer; padding: 4px 8px; border-radius: var(--ws-radius-sm); transition: background .15s ease; }
.lab-userprofile:hover { background: var(--ws-surface-50); }
.lab-avatar { width: 22px; height: 22px; border-radius: 50%; background: var(--ws-primary); color: #fff; font-size: var(--ws-fs-12); display: grid; place-items: center; font-weight: 600; }

.lab-canvas { flex: 1; overflow-y: auto; padding: 32px 16px; display: flex; justify-content: center; }
.lab-canvas-inner { width: 100%; max-width: var(--ws-canvas-max); display: flex; flex-direction: column; gap: 20px; padding-bottom: 40px; }

.lab-group { background: var(--ws-surface); border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg); overflow: hidden; box-shadow: var(--ws-shadow); margin-bottom: 12px; }
.lab-ghead { display: flex; align-items: center; gap: 10px; width: 100%; padding: 11px 14px; background: none; border: 0; text-align: left; cursor: pointer; font-size: var(--ws-fs-13); transition: background .15s ease; }
.lab-ghead:hover { background: var(--ws-surface-50); }
.lab-ghead .lab-summary { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--ws-muted); }
.lab-ghead .lab-summary b { font-weight: 500; color: var(--ws-ink); }
.lab-progress { height: 2px; background: var(--ws-surface-100); }
.lab-progress > i { display: block; height: 100%; background: var(--ws-primary); transition: width .3s ease; }
.lab-steps { border-top: 1px solid var(--ws-border); padding: 0 14px; }
.lab-step + .lab-step { border-top: 1px solid var(--ws-border); }
.lab-row { display: flex; align-items: center; gap: 10px; width: 100%; min-height: 38px; padding: 8px 0; background: none; border: 0; text-align: left; cursor: pointer; font-size: var(--ws-fs-13); color: var(--ws-muted); }
.lab-row:hover { color: var(--ws-ink); }
.lab-step[data-status='done'] .lab-row { color: var(--ws-ink); }
.lab-verb { flex: none; font-weight: 500; white-space: nowrap; }
.lab-target { max-width: 32ch; }
.lab-spacer { flex: 1; }
.lab-dur { flex: none; font-size: var(--ws-fs-12); font-variant-numeric: tabular-nums; color: var(--ws-muted); }
.lab-row .ws-chev { color: var(--ws-muted); }
.lab-body { padding: 2px 2px 14px 26px; font-size: var(--ws-fs-13); color: var(--ws-muted); }
.lab-qtitle { margin: 0 0 8px; font-weight: 500; color: var(--ws-ink); }
.lab-opts { display: flex; flex-direction: column; gap: 6px; margin: 0; padding: 0; list-style: none; }
.lab-opt { display: flex; gap: 10px; align-items: flex-start; padding: 8px 10px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md); cursor: pointer; transition: border-color .15s ease, background .15s ease; }
.lab-opt:hover { background: var(--ws-surface-50); }
.lab-opt .lab-radio { flex: none; width: 14px; height: 14px; margin-top: 3px; border: 1.5px solid var(--ws-muted); border-radius: 50%; display: grid; place-items: center; }
.lab-opt[data-on='true'] { border-color: var(--ws-primary); background: var(--ws-surface-50); }
.lab-opt[data-on='true'] .lab-radio::after { content: ''; width: 6px; height: 6px; border-radius: 50%; background: var(--ws-primary); }
.lab-opt b { display: block; font-weight: 500; color: var(--ws-ink); }
.lab-code { margin: 0; padding: 10px 12px; max-height: 200px; overflow: auto; border-radius: var(--ws-radius-md); background: var(--ws-code-bg); color: var(--ws-ink); font: 400 12px/1.65 var(--ws-font-mono); }

.lab-inputfooter { padding: 12px 24px 20px; display: flex; justify-content: center; flex: none; background: var(--ws-surface); border-top: 1px solid var(--ws-border); }
.lab-inputcontainer { width: 100%; max-width: var(--ws-input-max); border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg); background: var(--ws-surface); padding: 10px 12px; box-shadow: var(--ws-shadow); transition: border-color .15s ease; }
.lab-inputcontainer:focus-within { border-color: var(--ws-primary); }
.lab-prompt { width: 100%; border: 0; background: none; outline: none; resize: none; font: inherit; font-size: var(--ws-fs-13); color: var(--ws-ink); max-height: 120px; min-height: 24px; line-height: 1.5; }
.lab-inputactions { display: flex; align-items: center; justify-content: space-between; margin-top: 6px; }
.lab-actions-left, .lab-actions-right { display: flex; gap: 4px; }
.lab-toolicon { background: none; border: 0; width: 28px; height: 28px; border-radius: var(--ws-radius-md); display: grid; place-items: center; color: var(--ws-muted); cursor: pointer; transition: background .15s ease, color .15s ease; }
.lab-toolicon:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.lab-send { background: var(--ws-ink); color: var(--ws-bg); border: 0; width: 28px; height: 28px; border-radius: var(--ws-radius-md); display: grid; place-items: center; cursor: pointer; transition: transform .1s ease, opacity .15s ease; }
.lab-send:hover { opacity: .9; transform: scale(1.05); }

.lab-rail { width: var(--ws-rail-w); border-left: 1px solid var(--ws-border); padding: 12px 8px; display: flex; flex-direction: column; gap: 2px; flex: none; background: var(--ws-surface); user-select: none; }
.lab-navlink { display: flex; align-items: center; gap: 10px; width: 100%; padding: 8px 10px; background: none; border: 0; border-radius: var(--ws-radius-sm); color: var(--ws-muted); font-size: var(--ws-fs-13); cursor: pointer; text-align: left; transition: background .15s ease, color .15s ease; }
.lab-navlink:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.lab-navlink.active { background: var(--ws-surface-100); color: var(--ws-ink); font-weight: 500; }
</style>
