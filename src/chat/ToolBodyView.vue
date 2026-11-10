<!--
  ToolBodyView — per-tool content renderer (port of components/ToolBody.vue;
  logic unchanged, chrome rebuilt on tokens + WsCodeBlock/WsStatusIcon).
  The expanded body shows the tool's artifact:
    bash        → terminal: "$ command" line + output (errors red)
    code tools  → file-head (mono name + copy) + code pre
    todo_write  → task list with status icons (spinner / check / circle)
    question    → question + bordered radio options, picked marked
  Never raw JSON plumbing.

  Scroll-pin contract: the tool group's rAF loop targets the SCROLLER inside
  the live body. The old file relied on emit fall-through, which silently
  missed fragment roots (multi-root template) — wheel/touchmove are bound
  explicitly on the real scrollable elements here, and bodyEl (the live
-->
<script setup>
import { computed, ref } from 'vue';
import WsStatusIcon from '../ui/WsStatusIcon.vue';
import { WsIcon } from '../ui/index.js';
import WsCodeBlock from '../ui/WsCodeBlock.vue';
import { isToolError, scrubSandboxPaths } from '../utils/toolVerbs.js';

// @wheel.passive/@touchmove.passive compile to onWheelPassive /
// onTouchmovePassive props — the plain 'wheel'/'touchmove' emits never
// matched, so the listeners leaked as fallthrough attrs on the fragment
// root (Vue warn spam per tool body). Declare the passive keys.
const emit = defineEmits(['wheel', 'touchmove', 'wheelPassive', 'touchmovePassive']);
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
  if (n === 'skill') return 'skill';
  return 'code';
});
// bash command: full multi-line command from the arguments JSON.
// scrubSandboxPaths hides the /mnt/workspace mount exactly as the compact chip
// does — the expanded body is still user-facing text.
const fullCmd = computed(() => {
  if (props.cmd && !props.cmd.trimStart().startsWith('{')) return scrubSandboxPaths(props.cmd);
  const obj = parseLoose(props.tool.arguments);
  return scrubSandboxPaths(obj && typeof obj.command === 'string' ? obj.command : props.cmd);
});
const codeFile = computed(() => {
  const f = props.file || '';
  return f.includes('/') ? (f.split('/').pop() || f) : f;
});

// skill/read-style bodies: the result IS the story — one muted line
// Result line: unwrap the {exitCode,stdout,stderr,timedOut,durationMs}
// transport envelope the backend wraps outputs in — the story is stdout
// (or the error), never the envelope itself (user-reported raw JSON).
function unwrapEnvelope(r) {
  if (r == null) return '';
  if (typeof r === 'object' && !Array.isArray(r)) {
    const found = [r.stdout, r.content, r.result, r.data, r.output]
      .find(v => typeof v === 'string' && v.trim());
    if (found) return found;
    const err = typeof r.stderr === 'string' ? r.stderr.trim() : '';
    if (err) return (r.exitCode != null ? `exit ${r.exitCode}: ` : '') + err;
    if (r.exitCode != null) return r.exitCode === 0 ? '(no output)' : `exit ${r.exitCode}`;
    return typeof r.error === 'string' ? r.error : '';
  }
  const text = String(r);
  const start = text.indexOf('{'), end = text.lastIndexOf('}');
  if (start >= 0 && end > start) {
    try {
      const obj = JSON.parse(text.slice(start, end + 1));
      const found = [obj.stdout, obj.content, obj.result, obj.data, obj.output]
        .find(v => typeof v === 'string' && v.trim());
      if (found) return found;
      const err = typeof obj.stderr === 'string' ? obj.stderr.trim() : '';
      if (err) return (obj.exitCode != null ? `exit ${obj.exitCode}: ` : '') + err;
      if (obj.exitCode != null) return obj.exitCode === 0 ? '(no output)' : `exit ${obj.exitCode}`;
    } catch { /* keep raw */ }
  }
  return text;
}
const resultLine = computed(() => {
  if (kind.value !== 'code' || kind.value === 'skill') return '';
  const r = props.tool.result;
  const text = unwrapEnvelope(r);
  return text && !props.text ? String(text).trim() : '';
});
// Skill tool: the name IS the outcome — 'Loaded skill web-apps-builder'
// needs no card. The row already carries it.
const skillName = computed(() => {
  if (kind.value !== 'skill') return '';
  const obj = parseLoose(props.tool.arguments);
  return obj?.skill_name || obj?.skill || obj?.name || '';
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

const copySource = computed(() => kind.value === 'code' ? props.text : fullCmd.value);
// WsCodeBlock owns copy for the static code card; the terminal variant gets
// its own copy affordance (old ToolBody had one on every pre — kept).
const copied = ref(false);
async function copyCode() {
  try {
    await navigator.clipboard.writeText(copySource.value);
    copied.value = true;
    setTimeout(() => { copied.value = false; }, 1400);
  } catch { /* denied */ }
}

// Scrollable body element for the live auto-scroll pin (the pin loop
// targets THIS element). One ref; v-if branches reassign it on mount.
const bodyEl = ref(null);
function forwardWheel(e) { emit('wheel', e); }
function forwardTouch(e) { emit('touchmove', e); }
defineExpose({ bodyEl });
</script>

<template>
  <!-- Task list — reference .tasks: status icon + label, active ink -->
  <div v-if="kind === 'todos' && todos.length" class="tb-tasks">
    <div v-for="(t, i) in todos" :key="t.id || i" class="tb-task" :data-s="t.status">
      <WsStatusIcon :state="t.status === 'in_progress' ? 'running' : t.status === 'completed' ? 'done' : 'pending'" :size="14" class="tb-st" />
      <span class="tb-task-label">{{ t.content }}</span>
    </div>
  </div>
  <div v-else-if="kind === 'todos'" class="tb-plain"><p>Task list updated.</p></div>

  <!-- Question — reference .opts: bordered radio rows, picked marked primary -->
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

  <!-- bash — reference .term: "$ command" line, output below, errors red.
       Terminal variant of WsCodeBlock: white-space pre-wrap, muted prompt
       line styling handled by the slot spans. -->
  <div v-else-if="fullCmd" ref="bodyEl" class="tb-term-wrap">
    <WsCodeBlock variant="terminal" class="tb-term"><template #default><span class="tb-m">$ {{ fullCmd }}</span><template v-if="out">
<span :class="isToolError(tool) ? 'tb-e' : ''">{{ out }}</span></template></template></WsCodeBlock>
    <button v-if="!live" type="button" class="tb-copy tb-copy--overlay" :aria-label="copied ? 'Copied' : 'Copy command'" @click="copyCode">
      <WsStatusIcon v-if="copied" state="done" :size="12" />
      <WsIcon v-else name="copy" :size="14" />
      <span class="tb-copy-lbl">{{ copied ? 'Copied' : '' }}</span>
    </button>
  </div>

  <!-- skill: name IS the story — one muted line, no card (user) -->
  <div v-else-if="kind === 'skill'" class="tb-plain">
    <p>{{ skillName ? `Skill instructions for "${skillName}" are now available to the agent.` : 'Skill instructions loaded — available to the agent.' }}</p>
  </div>

  <!-- read-style: the result IS the story — one muted line -->
  <div v-else-if="resultLine && !text" class="tb-plain"><p>{{ resultLine }}</p></div>

  <!-- Everything else — file body: mono head + copy, then code pre.
       LIVE branch: own pre (the pin loop needs the element + streaming
       text grows per delta; WsCodeBlock is for the settled card). -->
  <template v-else>
    <div v-if="live" ref="bodyEl" class="tb-pre" tabindex="0" @wheel.passive="forwardWheel" @touchmove.passive="forwardTouch">{{ text }}</div>
    <!-- Copy rides the CARD's corner (same overlay grammar as the
         terminal variant); the filename is a plain label above. The old
         in-head copy floated outside the card — 'above the content'
         while Ran's sat on the card (user-reported mismatch). -->
    <!-- Terminal grammar: the '$ cmd' line lives INSIDE the grey card as
         a muted mono line — the filename must do the same, not float
         above it (user: 'file name inside the grey area vs read result
         different'). Card = [fname mono muted] + [content]; copy
         overlays the shared card's corner. -->
    <div v-else class="tb-static">
      <div class="tb-static-card">
        <button class="tb-copy tb-copy--overlay" type="button" :aria-label="copied ? 'Copied' : 'Copy code'" @click="copyCode">
          <WsStatusIcon v-if="copied" state="done" :size="12" />
          <WsIcon v-else name="copy" :size="14" />
          <span class="tb-copy-lbl">{{ copied ? 'Copied' : '' }}</span>
        </button>
        <span class="tb-fname">{{ codeFile || lang || 'code' }}</span>
        <WsCodeBlock :code="text" :file="''" class="tb-static-block" @wheel.passive="forwardWheel" @touchmove.passive="forwardTouch" />
      </div>
    </div>
  </template>
</template>


<style scoped>
.tb-pre {
  margin: 0; padding: 10px 12px; max-height: 220px; overflow: auto;
  border-radius: var(--ws-radius-md); background: var(--ws-code-bg); color: var(--ws-ink);
  font: 400 var(--ws-fs-12)/1.65 var(--ws-font-mono);
  tab-size: 2; white-space: pre-wrap; word-break: break-word; overflow-wrap: anywhere;
}
.tb-m { color: var(--ws-muted); }
.tb-e { color: var(--ws-error); }
.tb-term-wrap { position: relative; }
/* Terminal copy = same overlay grammar as the filehead copy: primeicons
   glyph, top-right corner of the code card. The raw ⧉ text char drew a
   different shape AND sat below-left (in-flow after the pre). */
.tb-copy--overlay {
  position: absolute; top: 6px; right: 6px; z-index: 1;
  background: var(--ws-surface);
}
.tb-term :deep(.ws-code-pre) { padding-right: 44px; }
.tb-static-block :deep(.ws-code-pre) { max-height: 220px; }

/* Task list — reference .tasks */
.tb-tasks { margin: 0; padding: 0; list-style: none; display: flex; flex-direction: column; gap: 6px; }
.tb-task { display: flex; align-items: center; gap: 8px; font-size: var(--ws-fs-13); color: var(--ws-muted); }
.tb-task[data-s="in_progress"] { color: var(--ws-ink); }
.tb-task[data-s="pending"] { opacity: .7; }
.tb-st { flex: none; }
.tb-task-label { min-width: 0; overflow-wrap: anywhere; }
.tb-plain p { margin: 0; font-size: var(--ws-fs-13); color: var(--ws-muted); }

/* Question — reference .opts */
.tb-q { display: flex; flex-direction: column; gap: 12px; }
.tb-q-block { display: flex; flex-direction: column; gap: 8px; }
.tb-q-title { margin: 0; font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); }
.tb-opts { display: flex; flex-direction: column; gap: 6px; margin: 0; padding: 0; list-style: none; }
.tb-opt {
  display: flex; gap: 10px; align-items: flex-start; padding: 8px 10px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
}
.tb-opt .radio {
  flex: none; width: 14px; height: 14px; margin-top: 3px;
  border: 1.5px solid var(--ws-muted); border-radius: 50%;
  display: grid; place-items: center; opacity: .6;
}
.tb-opt[data-on="true"] { border-color: var(--ws-primary); }
.tb-opt[data-on="true"] .radio { border-color: var(--ws-primary); opacity: 1; }
.tb-opt[data-on="true"] .radio::after { content: ""; width: 6px; height: 6px; border-radius: 50%; background: var(--ws-primary); }
.tb-opt b { display: block; font-weight: 500; color: var(--ws-ink); }
.tb-opt[data-on="false"] b { color: var(--ws-muted); }
.tb-opt span { font-size: var(--ws-fs-12); color: var(--ws-muted); }
.tb-opt div { min-width: 0; }
.tb-opt div span { display: block; overflow-wrap: anywhere; }

/* Copy affordance (terminal + static file head) */
.tb-copy {
  display: inline-flex; align-items: center; gap: 4px; height: 24px; padding: 0 6px;
  border: 0; border-radius: var(--ws-radius-sm); background: none; color: var(--ws-muted);
  font-size: var(--ws-fs-12); cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.tb-copy:hover { background: var(--ws-surface-100); color: var(--ws-ink); }
.tb-copy:active { color: var(--ws-primary); }
.tb-copy-lbl:empty { display: none; }
.tb-copy-ico { font-size: var(--ws-fs-12); line-height: 1; }
.tb-static-card {
  position: relative;
  padding: 10px 12px; border-radius: var(--ws-radius-md);
  background: var(--ws-code-bg);
  display: flex; flex-direction: column; gap: 6px;
}
/* Filename = first line INSIDE the card, muted mono — the terminal
   '$ cmd' grammar. Truncates instead of wrapping (a name, not content). */
.tb-fname {
  display: block; min-width: 0; max-width: calc(100% - 40px);
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  font: 400 var(--ws-fs-12) var(--ws-font-mono); color: var(--ws-muted);
}
/* The inner code card surrenders its own chrome — the host card owns it. */
.tb-static-card :deep(.ws-code-pre) {
  padding: 0 44px 0 0; margin: 0; max-height: 220px;
  background: none; border-radius: 0;
}
</style>
