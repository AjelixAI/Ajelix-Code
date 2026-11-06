<!--
  ToolBody — per-tool content renderer, ported from the approved
  "Tool Call Group" demo. The expanded body shows the tool's artifact in
  the demo's shapes:
    bash        → terminal pre: "$ command" line + output (errors red)
    code tools  → file-head (mono name + copy button) + code pre
    todo_write  → task list with status icons (check / spin / circle)
    question    → question + bordered radio options, picked marked
  Never raw JSON plumbing.
-->
<script setup>
import { computed, ref } from 'vue';
import { isToolError } from '../utils/toolVerbs.js';

const emit = defineEmits(['wheel', 'touchmove']);
const props = defineProps({
  tool: { type: Object, required: true },
  text: { type: String, default: '' },      // unwrapped code text (code path)
  cmd: { type: String, default: '' },       // bash: the command
  out: { type: String, default: '' },       // bash: the output (may be empty)
  lang: { type: String, default: '' },
  file: { type: String, default: '' },
  live: { type: Boolean, default: false },
  statusWord: { type: String, default: '' },
});

// Parse the first valid JSON object in a string (tolerates the wire's
// "N: {json}" index prefix and trailing junk from mid-stream deltas).
function parseLoose(raw) {
  if (raw == null) return null;
  const s = typeof raw === 'string' ? raw : JSON.stringify(raw);
  const start = s.indexOf('{');
  if (start < 0) return null;
  try { return JSON.parse(s.slice(start)); } catch { /* mid-stream */ }
  let depth = 0, end = -1, inStr = false, esc = false;
  for (let i = start; i < s.length; i++) {
    const ch = s[i];
    if (esc) { esc = false; continue; }
    if (ch === '\\') { esc = true; continue; }
    if (ch === '"') inStr = !inStr;
    if (inStr) continue;
    if (ch === '{') depth++;
    else if (ch === '}') { depth--; if (depth === 0) { end = i; break; } }
  }
  if (end < 0) return null;
  try { return JSON.parse(s.slice(start, end + 1)); } catch { return null; }
}

const kind = computed(() => {
  const n = props.tool.name || '';
  if (n === 'todo_write' || n === 'todo_read') return 'todos';
  if (n === 'question' || n === 'asked_question') return 'questions';
  return 'code';
});
// bash command: full multi-line command from the arguments JSON
const fullCmd = computed(() => {
  if (props.cmd && !props.cmd.trimStart().startsWith('{')) return props.cmd;
  const obj = parseLoose(props.tool.arguments);
  return obj && typeof obj.command === 'string' ? obj.command : props.cmd;
});
const codeFile = computed(() => {
  const f = props.file || '';
  return f.includes('/') ? (f.split('/').pop() || f) : f;
});

// skill/read-style bodies: the result IS the story — one muted line
const resultLine = computed(() => {
  if (kind.value !== 'code') return '';
  const r = props.tool.result;
  const text = typeof r === 'string' ? r : (r && typeof r === 'object' ? (r.stdout || r.content || '') : '');
  return text && !props.text ? String(text).trim() : '';
});

const todos = computed(() => {
  if (kind.value !== 'todos') return [];
  const obj = parseLoose(props.tool.arguments) || parseLoose(props.tool.result);
  const list = Array.isArray(obj) ? obj : (Array.isArray(obj?.todos) ? obj.todos : []);
  return list.filter(t => t && typeof t.content === 'string');
});

const questions = computed(() => {
  if (kind.value !== 'questions') return [];
  const obj = parseLoose(props.tool.arguments) || parseLoose(props.tool.result);
  const list = Array.isArray(obj?.questions) ? obj.questions : [];
  return list
    .map(q => typeof q === 'string'
      ? { header: '', question: q, options: [] }
      : { header: q?.header || '', question: q?.question || '', options: Array.isArray(q?.options) ? q.options : [] })
    .filter(q => q.question);
});
// The user's picks: the tool result IS the formatted answer
// ('"question"="picked labels"' pairs — answerQuestion's wire contract).
const picks = computed(() => {
  if (kind.value !== 'questions') return {};
  const result = typeof props.tool.result === 'string' ? props.tool.result : '';
  const map = {};
  const re = /"([^"]+)"="([^"]*)"/g;
  let m;
  while ((m = re.exec(result))) map[m[1]] = m[2];
  return map;
});
function picksFor(q) {
  const answer = picks.value[q.question];
  if (!answer || answer === 'Unanswered') return [];
  return answer.split(' / ').flatMap(part => part.split(', ').map(s => s.trim()));
}
function isPicked(q, label) { return picksFor(q).includes(label); }
function customPicksFor(q) {
  const all = picksFor(q);
  return all.filter(p => !q.options.some(o => (o.label || '') === p));
}

// Copy (demo .icon-btn behavior: label swaps to 'Copied' for 1.4s)
const copied = ref(false);
async function copyCode() {
  try {
    await navigator.clipboard.writeText(copySource.value);
    copied.value = true;
    setTimeout(() => { copied.value = false; }, 1400);
  } catch { /* denied */ }
}
const copySource = computed(() => kind.value === 'code' ? props.text : fullCmd.value);

// Scrollable body element for the live auto-scroll pin (the pin loop
// targets THIS element).
const bodyEl = ref(null);
defineExpose({ bodyEl });
</script>

<template>
  <!-- Task list — demo .tasks: status icon + label, active colored -->
  <div v-if="kind === 'todos' && todos.length" class="tb-tasks">
    <div v-for="(t, i) in todos" :key="t.id || i" :data-s="t.status">
      <span class="tb-st" aria-hidden="true">
        <svg v-if="t.status === 'in_progress'" class="tb-spin" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><circle cx="8" cy="8" r="5.5" opacity=".25"/><path d="M8 2.5a5.5 5.5 0 015.5 5.5"/></svg>
        <svg v-else-if="t.status === 'completed'" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8.5l3 3 6-7"/></svg>
        <svg v-else viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6"><circle cx="8" cy="8" r="5.25"/></svg>
      </span>
      <span class="tb-task-label">{{ t.content }}</span>
    </div>
  </div>
  <div v-else-if="kind === 'todos'" class="tb-plain"><p>Task list updated.</p></div>

  <!-- Question — demo .opts: bordered radio rows, picked marked primary -->
  <div v-else-if="kind === 'questions' && questions.length" class="tb-q">
    <div v-for="(q, i) in questions" :key="i" class="tb-q-block">
      <p class="tb-q-title">{{ q.question }}</p>
      <ul v-if="q.options.length" class="tb-opts">
        <li v-for="(o, j) in q.options" :key="j" class="tb-opt" :data-on="String(isPicked(q, o.label))">
          <span class="radio" aria-hidden="true"></span>
          <div><b>{{ o.label }}</b><span>{{ o.description }}</span></div>
        </li>
      </ul>
      <ul v-if="customPicksFor(q).length" class="tb-opts">
        <li v-for="(p, j) in customPicksFor(q)" :key="'c' + j" class="tb-opt" data-on="true">
          <span class="radio" aria-hidden="true"></span>
          <div><b>{{ p }}</b><span></span></div>
        </li>
      </ul>
    </div>
  </div>

  <!-- bash — demo .term: "$ command" line, output below, errors red -->
  <pre v-else-if="fullCmd" ref="bodyEl" class="tb-pre" tabindex="0"><span class="tb-m">$ {{ fullCmd }}</span><template v-if="out">
<span :class="isToolError(tool) ? 'tb-e' : ''">{{ out }}</span></template></pre>

  <!-- skill / read-style: the result IS the story — one muted line -->
  <div v-else-if="resultLine && !text" class="tb-plain"><p>{{ resultLine }}</p></div>

  <!-- Everything else — demo file body: mono head + copy, then code pre -->
  <template v-else>
    <div class="tb-filehead">
      <span class="tb-fname">{{ codeFile || lang || 'code' }}</span>
      <button class="tb-copy" type="button" :aria-label="copied ? 'Copied' : 'Copy code'" @click="copyCode">
        <svg v-if="!copied" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 5.5V4A1.5 1.5 0 009 2.5H4A1.5 1.5 0 002.5 4v5A1.5 1.5 0 004 10.5h1.5"/></svg>
        <svg v-else viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8.5l3 3 6-7"/></svg>
        <span class="tb-copy-lbl">{{ copied ? 'Copied' : '' }}</span>
      </button>
    </div>
    <pre ref="bodyEl" class="tb-pre" tabindex="0">{{ text }}</pre>
  </template>
</template>

<style scoped>
/* Demo token mapping (our colors): hairline var(--ws-hairline), chip/code bg
   var(--ws-surface-100) / var(--ws-code-bg), ink var(--ws-ink), muted var(--ws-muted), primary var(--ws-accent),
   error var(--ws-error). */
.tb-pre {
  margin: 0; padding: 10px 12px; max-height: 220px; overflow: auto;
  border-radius: 6px; background: var(--ws-code-bg); color: var(--ws-ink);
  font: 400 12px/1.65 'SF Mono', ui-monospace, SFMono-Regular, Menlo, monospace;
  tab-size: 2; white-space: pre-wrap; word-break: break-word; overflow-wrap: anywhere;
}
.tb-m { color: var(--ws-muted); }
.tb-e { color: var(--ws-error); }
.tb-filehead {
  display: flex; align-items: center; gap: 8px; margin-bottom: 6px;
  font: 400 12px 'SF Mono', ui-monospace, SFMono-Regular, Menlo, monospace;
}
.tb-fname { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.tb-copy {
  display: inline-flex; align-items: center; gap: 4px; height: 24px; padding: 0 6px;
  border: 0; border-radius: 4px; background: none; color: var(--ws-muted);
  font: 400 12px inherit; cursor: pointer;
}
.tb-copy:hover { background: var(--ws-surface-100); color: var(--ws-ink); }
.tb-copy-lbl:empty { display: none; }

/* Task list — demo .tasks */
.tb-tasks { margin: 0; padding: 0; list-style: none; display: flex; flex-direction: column; gap: 6px; }
.tb-tasks > div { display: flex; align-items: center; gap: 8px; font-size: var(--ws-fs-13); }
.tb-st { flex: none; width: 14px; height: 14px; display: inline-grid; place-items: center; color: var(--ws-muted); }
.tb-tasks > div[data-s="in_progress"] { color: var(--ws-ink); }
.tb-tasks > div[data-s="in_progress"] .tb-st { color: var(--ws-accent); }
.tb-tasks > div[data-s="pending"] { opacity: .7; }
.tb-task-label { min-width: 0; overflow-wrap: anywhere; }
.tb-plain p { margin: 0; font-size: var(--ws-fs-13); color: var(--ws-muted); }
.tb-spin { animation: tbSpin .8s linear infinite; }
@keyframes tbSpin { to { transform: rotate(360deg); } }

/* Question — demo .opts */
.tb-q { display: flex; flex-direction: column; gap: 12px; }
.tb-q-block { display: flex; flex-direction: column; gap: 8px; }
.tb-q-title { margin: 0; font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); }
.tb-opts { display: flex; flex-direction: column; gap: 6px; margin: 0; padding: 0; list-style: none; }
.tb-opt {
  display: flex; gap: 10px; align-items: flex-start; padding: 8px 10px;
  border: 1px solid var(--ws-hairline); border-radius: 6px;
}
.tb-opt .radio {
  flex: none; width: 14px; height: 14px; margin-top: 3px;
  border: 1.5px solid var(--ws-muted); border-radius: 50%;
  display: grid; place-items: center; opacity: .6;
}
.tb-opt[data-on="true"] { border-color: var(--ws-accent); }
.tb-opt[data-on="true"] .radio { border-color: var(--ws-accent); opacity: 1; }
.tb-opt[data-on="true"] .radio::after { content: ""; width: 6px; height: 6px; border-radius: 50%; background: var(--ws-accent); }
.tb-opt b { display: block; font-weight: 500; color: var(--ws-ink); }
.tb-opt[data-on="false"] b { color: var(--ws-muted); }
.tb-opt span { font-size: var(--ws-fs-12); color: var(--ws-muted); }
.tb-opt div { min-width: 0; }
.tb-opt div span { display: block; overflow-wrap: anywhere; }

@media (prefers-reduced-motion: reduce) { .tb-spin { animation-duration: 2s; } }
</style>
