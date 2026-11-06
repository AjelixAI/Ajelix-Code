// useToolGroupState.js — the tool-row engine, ported verbatim from the old
// ChatMessageRow.vue (auto-follow/pin sweep, group open state machine,
// per-tool memos, live auto-scroll pin). Presentation-free: ToolGroup.vue
// renders what this returns. stream.js MUTATES tool objects in place
// (result: null → value; status flips), so every memo stores the inputs it
// was computed from and recomputes when any of them changes (=== on string
// refs is enough — stream.js REPLACES the string, never edits it in place).
import { ref, computed, watch, nextTick } from 'vue';
import { isToolError } from '../utils/toolVerbs.js';

const UNWRAP_KEYS = ['content', 'command', 'new_string', 'diff', 'code', 'text', 'query', 'old_string'];
const LANG_BY_TOOL = { write_file: null, create_file: null, edit_file: null, bash: 'bash' };
const EXT_LANG = { py: 'python', js: 'javascript', mjs: 'javascript', ts: 'typescript', tsx: 'typescript', jsx: 'javascript',
  sh: 'bash', bash: 'bash', html: 'html', css: 'css', json: 'json', md: 'markdown', yml: 'yaml', yaml: 'yaml', sql: 'sql', csv: 'text', txt: 'text' };
// Read-style tools: the INTERESTING payload arrives in the RESULT (the file
// content streaming in as chunks) — arguments are just the path. A result
// JSON string unwraps like arguments do (the "N: {json}" index prefix
// stripped first — same shape formatToolResult already handles).
const READ_STYLE = new Set(['read_file', 'glob', 'grep', 'web_search', 'ocr_vision']);
const RESULT_KEYS = ['stdout', 'content', 'result', 'data', 'output', 'text'];
// Summary-only tools: their summary line ALREADY carries the whole story
// ('Todo list updated: 1 pending…', 'Asked you a question "…"') and the raw
// arguments are JSON plumbing — expanding them produced the worst screens
// in the app (the user's screenshot). No chevron, no card, nothing to open.
const SUMMARY_ONLY = new Set(['memory']);

const toolMemo = new WeakMap();   // tool → { [key]: { deps, value } }
function memo(t, key, deps, compute) {
  let m = toolMemo.get(t);
  if (!m) { m = {}; toolMemo.set(t, m); }
  const c = m[key];
  if (c && c.deps.length === deps.length && c.deps.every((d, i) => d === deps[i])) return c.value;
  const value = compute();
  m[key] = { deps, value };
  return value;
}

// Unwrap the backend transport envelope ({exitCode, stdout, stderr, …}).
// Prior version only picked non-empty stdout/content — when stdout was
// EMPTY (glob no-matches, read error) it fell back to the raw stringify
// and cards rendered the envelope verbatim (user screenshots, twice).
// Now: stdout → content/… → stderr (exit != 0) → '(no output)' for a
// clean success with nothing on stdout — never the envelope itself.
function unwrapResultPayload(result) {
  let text = typeof result === 'string' ? result : (result ? JSON.stringify(result) : '');
  try {
    let obj = null;
    if (typeof result === 'object' && result && !Array.isArray(result)) obj = result;
    else {
      const startIdx = text.indexOf('{'), endIdx = text.lastIndexOf('}');
      if (endIdx > startIdx) obj = JSON.parse(text.slice(startIdx, endIdx + 1));
    }
    if (obj && typeof obj === 'object' && !Array.isArray(obj)) {
      const found = RESULT_KEYS.map(k => obj[k]).find(v => typeof v === 'string' && v.trim());
      if (found) text = found;
      else {
        const err = typeof obj.stderr === 'string' ? obj.stderr.trim() : '';
        if (err) {
          const code = obj.exitCode != null ? `exit ${obj.exitCode}: ` : '';
          text = code + err;
        } else if (obj.exitCode != null) {
          text = obj.exitCode === 0 ? '(no output)' : `exit ${obj.exitCode}`;
        }
      }
    }
  } catch { /* keep raw */ }
  return text;
}

function rawArgsOf(t) {
  return memo(t, 'rawArgs', [t.arguments], () => {
    if (t.arguments == null) return '';
    const raw = typeof t.arguments === 'string' ? t.arguments : String(t.arguments);
    // Unwrap like the live card: the dominant string field with REAL
    // newlines (the code the model wrote), else pretty-printed JSON.
    try {
      const obj = JSON.parse(raw);
      if (obj && typeof obj === 'object') {
        for (const k of UNWRAP_KEYS) {
          const v = obj[k];
          if (typeof v === 'string' && v.length > 40) {
            // No metadata echo in the body: file_path/path already live in
            // the card header — repeating them above the code read as
            // residue (the 'file_path: /mnt/…' line in the ugly view).
            return v.replace(/\\n/g, '\n').replace(/\\"/g, '"');
          }
        }
        return JSON.stringify(obj, null, 2);
      }
    } catch { /* not JSON — show as-is */ }
    return raw.replace(/\\n/g, '\n').replace(/\\"/g, '"');
  });
}

function rawResultOf(t) {
  return memo(t, 'rawResult', [t.result], () => {
    if (t.result == null) return '';
    // Unwrap the payload (stdout/content/…; the 'N: {json}' index prefix
    // stripped) — the RESULT label then shows what the tool produced,
    // not its transport envelope.
    return unwrapResultPayload(t.result).replace(/\\n/g, '\n');
  });
}

// Static-branch payload picker: ONE text per tool. Structured tools
// (todos/questions) render from their own args inside ToolBodyView — text is
// irrelevant. Read-style tools show the RESULT (the file content); write
// tools show the composed args. bash: the expanded card = command THEN
// output — the command is the payload the user expands for; a result-only
// card hid it (user report: expanded body showed just 'output saved').
function staticTextOf(t) {
  if (READ_STYLE.has(t.name) && t.result != null) return rawResultOf(t);
  return rawArgsOf(t);
}
// Card label: file tools show the file; bash uses section heads instead.
function staticFileOf(t) {
  return fileNameOf(t) || '';
}
// Language for the STATIC detail cards: derive from the tool's file
// argument extension (read/write/edit), bash → bash, else plain text.
function staticLangOf(t) {
  const file = fileNameOf(t) || '';
  const ext = (file.split('.').pop() || '').toLowerCase();
  if (t.name === 'bash') return 'bash';
  return LANG_BY_TOOL[t.name] ?? EXT_LANG[ext] ?? 'text';
}

// LIVE TOOL VIEW — the composing code the model is streaming. The wire
// arguments is JSON whose string fields (content/command/new_string/diff/…)
// hold the real payload. CACHE FIX vs the old ChatMessageRow: the cache key
// was `raw + '|' + result` — an O(len) string concat + Map hash per call on
// potentially hundreds-of-KB payloads. The per-tool WeakMap memo with the
// same dep-tracking as every other helper is behavior-identical (deps are
// compared by ===; stream.js replaces the string on every delta) without
// the giant key.
function liveToolView(t) {
  if (t.arguments == null) return null;
  const raw = typeof t.arguments === 'string' ? t.arguments : String(t.arguments);
  return memo(t, 'liveView', [raw, t.result, t.status], () => {
    let text = '', lang = '', file = '';
    // file + language derive from the ARGUMENTS in both branches (the path
    // is always there; the read-style branch streams the result body but
    // keeps the header label + shiki language of the file being read).
    try {
      const obj = JSON.parse(raw);
      if (obj && typeof obj === 'object') {
        const path = obj.file_path || obj.path || obj.filename || '';
        if (path) file = String(path).replace(/\\/g, '/').split('/').pop() || '';
      }
    } catch {
      // Mid-stream invalid JSON: still extract the file via regex — the
      // header label must show the real filename the moment the model
      // writes it, not a code snippet (the ugly 'first line as title').
      const m = /"(?:file_path|path|filename)"\s*:\s*"([^"]{1,200})"/.exec(raw);
      if (m) file = m[1].replace(/\\/g, '/').split('/').pop() || '';
      // And strip the JSON envelope from the body: everything from the
      // dominant field's opening quote is the composing code — the
      // '{"path":…, "content":' prefix never belongs in the code view.
      for (const k of UNWRAP_KEYS) {
        const vm = new RegExp('"' + k + '"\\s*:\\s*"([\\s\\S]*)$').exec(raw);
        if (vm && vm[1].length > 20) {
          text = vm[1].replace(/\\n/g, '\n').replace(/\\"/g, '"');
          break;
        }
      }
      if (!text) text = raw.replace(/\\n/g, '\n').replace(/\\"/g, '"');
    }
    const ext = (file.split('.').pop() || '').toLowerCase();
    const isReadStyle = READ_STYLE.has(t.name);
    const isExecutingWithResult = t.status === 'executing' && t.result != null;
    if (isReadStyle && isExecutingWithResult) {
      // read-style executing: stream the RESULT body (the file content)
      text = unwrapResultPayload(t.result);
      lang = EXT_LANG[ext] ?? '';
    } else {
      lang = LANG_BY_TOOL[t.name] ?? EXT_LANG[ext] ?? '';
      try {
        const obj = JSON.parse(raw);
        if (obj && typeof obj === 'object') {
          for (const k of UNWRAP_KEYS) {
            const v = obj[k];
            if (typeof v === 'string' && v.length > 40) {
              text = v.replace(/\\n/g, '\n').replace(/\\"/g, '"');
              break;
            }
          }
          if (!text) text = JSON.stringify(obj, null, 2);
        }
      } catch {
        // mid-stream invalid JSON — the raw string IS the composing view
        text = raw.replace(/\\n/g, '\n').replace(/\\"/g, '"');
      }
    }
    // tail: last 3KB keeps the pin meaningful on very large payloads
    const TAIL = 3000;
    if (text.length > TAIL) text = '…' + text.slice(-TAIL);
    return { text, lang, file };
  });
}

// Row identity shown next to the tool name: the file path for
// write/read/edit/glob-style calls — and the COMMAND for bash (the user
// must see what ran without expanding; a bare 'Ran command' hides the
// one fact they came for).
function fileNameOf(t) {
  return memo(t, 'fileName', [t.arguments], () => {
    try {
      const args = typeof t.arguments === 'string' ? JSON.parse(t.arguments || '{}') : (t.arguments || {});
      if (t.name === 'bash') {
        const cmd = args.command || args.cmd || args.script || '';
        // First line only — a multi-line script's tail is plumbing; the
        // full text lives in the expanded card.
        const line = String(cmd).split('\n')[0].trim();
        return line || null;
      }
      return args.file_path || args.path || args.filename || null;
    } catch { return null; }
  });
}

// In-flight tools show a live ticker (tool_executing/tool_complete events).
function toolDuration(t) {
  if (t.startedAt == null) return null;
  const ms = (t.finishedAt ?? (t.status === 'executing' ? Date.now() : null)) - t.startedAt;
  if (ms == null || ms < 0) return null;
  return ms >= 60000 ? `${Math.floor(ms / 60000)}m ${Math.round((ms % 60000) / 1000)}s` : ms >= 1000 ? `${(ms / 1000).toFixed(1)}s` : `${ms}ms`;
}

// Detail gate: the JSON.parse/pretty-print of growing tool arguments
// is quadratic work while deltas stream (each delta replaces t.arguments,
// invalidating the memo). toolHasDetail must stay CHEAP (it gates the
// disclosure affordance on every render); the heavy rawArgsOf/rawResultOf
// run only when the disclosure is OPEN — a collapsed row never parses
// anything.
function toolHasDetail(t) {
  if (SUMMARY_ONLY.has(t.name)) return false;
  // skill: the row ('Loaded skill web-apps-builder') IS the whole story —
  // a JSON card adds nothing (user). Memory pattern.
  if (t.name === 'skill') return false;
  return t.arguments != null || t.result != null;
}

// Whether the row's detail should render LIVE (streaming content): the
// executing row's arguments grow per delta; a completed row's are static.
function isLiveToolDetail(t, streaming) { return streaming && (t.status === 'executing' || t.status === 'pending'); }

function toolKey(t) { return t.id || t; }

export function useToolGroupState(toolsSource, streaming) {
  const tools = computed(() => {
    const v = typeof toolsSource === 'function' ? toolsSource() : toolsSource.value;
    return v || [];
  });

  // ── Group state machine (the demo's) ──
  //   streaming → open (progress visible), unless the user closed it.
  //   settled   → auto-collapsed when the run finishes; a click reopens.
  // Both user signals are explicit refs so the computed never dead-ends:
  // the old form (`streaming ? true : false`) made settled groups
  // permanently unopenable (user-reported: "does not open on click").
  const groupClosed = ref(false);   // user closed during the run
  const groupReopened = ref(false); // user reopened after settling
  const groupOpen = computed(() => {
    if (groupClosed.value) return false;
    if (streaming.value) return true;
    return groupReopened.value;
  });
  watch(streaming, (live) => {
    if (live) {
      // a new run: start open, forget the previous turn's pin state
      groupClosed.value = false;
      groupReopened.value = false;
    } else {
      // run finished: auto-collapse (demo 'collapse when finished')
      groupReopened.value = false;
    }
  });

  // ── Demo group summary: LIVE step while running ('Running python… · step
  // 3 of 5'), else 'Worked for 10s' + progress percentage. ──
  const runningIndex = computed(() => tools.value.findIndex(t => t.status === 'executing' || t.status === 'pending'));
  const runningTool = computed(() => runningIndex.value >= 0 ? tools.value[runningIndex.value] : null);
  const groupTotalSecs = computed(() => {
    // WALL-CLOCK working time for the group: first tool's start → last tool's
    // finish (or now while anything is still running).
    //
    // This is deliberately NOT the sum of tool durations. Summing drops the
    // time the model spent thinking between calls, so a turn with three tools
    // and long gaps reported a few hundred ms when it actually took half a
    // minute. "Worked for" is how long the group worked, gaps included.
    //
    // Timing exists only for tools observed live (startedAt is set by the
    // stream, not persisted on the wire). A group reloaded from history has
    // none — return null so the header shows just 'N steps', never a lying
    // 'Worked for 0s'.
    let start = null;
    let end = null;
    for (const t of tools.value) {
      if (t.startedAt == null) continue;
      if (start == null || t.startedAt < start) start = t.startedAt;
      const f = t.finishedAt ?? Date.now();
      if (end == null || f > end) end = f;
    }
    if (start == null) return null;
    const ms = Math.max(0, end - start);
    const secs = Math.round(ms / 1000);
    // A sub-second group read as "Worked for 0s", which looks broken. Say what
    // it actually was instead of rounding it away.
    if (ms < 1000) return '<1s';
    return ms >= 60000 ? `${Math.floor(secs / 60)}m ${secs % 60}s` : `${secs}s`;
  });
  const groupProgressPct = computed(() => {
    const n = tools.value.length || 1;
    const done = tools.value.filter(t => t.status === 'completed').length;
    const half = runningIndex.value >= 0 ? 0.5 : 0;
    return Math.round(((done + half) / n) * 100);
  });
  const toolSpinning = computed(() => tools.value.some(t => t.status === 'executing'));
  const tcgState = computed(() => {
    if (tools.value.some(t => isToolError(t))) return 'error';
    if (runningIndex.value >= 0) return 'running';
    return 'done';
  });

  function onGroupToggle() {
    if (streaming.value) {
      groupClosed.value = !groupClosed.value;
    } else {
      // settled: the only user signal is reopened (the group auto-
      // collapsed when the run finished)
      groupReopened.value = !groupReopened.value;
    }
  }

  // ── AUTO-FOCUS LIVE TOOL ──
  // While the run streams, the CURRENTLY EXECUTING row auto-expands so the
  // user sees what's happening right now (the group card header alone says
  // '6 of 7 actions' with no live detail). Rules:
  //   • a tool entering 'executing' opens its detail — unless the user
  //     manually toggled THAT row (their click wins for the whole run).
  //   • when it completes it auto-collapses — again unless user-pinned.
  //   • only ONE row auto-open at a time (the newest executor); a manual
  //     interaction pins the row (userPinnedTools) until the next run.
  //     Auto logic never touches pinned rows.
  const openRows = ref(new Set());
  const userPinnedTools = ref(new Set());
  const autoFollowTool = ref(null);   // id of the tool the engine auto-opened
  function isRowOpen(t) {
    // pending rows DO auto-open — the composing phase streams the whole
    // file content as arguments; gating them closed hid exactly the live
    // tail this feature exists for (user-reported: no code while writing).
    // The row button stays disabled; only auto-open/onRowToggle decide.
    return openRows.value.has(t.id || t);
  }

  // Row toggle: button-based (the demo's way), replacing the nested-
  // <details> binding. The auto-follow/pin engine semantics are unchanged:
  // a user toggle pins the row; pending rows are inert (disabled button).
  function onRowToggle(t) {
    if (t.status === 'pending') return;
    const key = toolKey(t);
    const set = new Set(openRows.value);
    if (set.has(key)) {
      set.delete(key);
    } else {
      set.add(key);
      if (autoFollowTool.value === key) autoFollowTool.value = null;
    }
    const pin = new Set(userPinnedTools.value); pin.add(key); userPinnedTools.value = pin;
    openRows.value = set;
  }

  // Watch the tool list: on a NEW active row (not pinned, not already
  // open), close the previously auto-followed row and open this one. On
  // completion of the auto-followed row, collapse it. Whole thing is inert
  // when not streaming (history rows keep their persisted open state).
  watch(() => tools.value.map(t => t.status + ':' + (t.id || t)).join('|'), () => {
    if (!streaming.value) return;
    const list = tools.value;
    // Follow PENDING too: for write_file-style calls the composing phase is
    // the long part (the whole file content streams as argumentsSoFar) —
    // auto-opening only on 'executing' missed exactly the live tail the
    // feature exists for (user-reported).
    const active = list.filter(t => t.status === 'pending' || t.status === 'executing');
    const newest = active[active.length - 1];
    const newestKey = newest ? (newest.id || newest) : null;
    // THE INVARIANT (user contract): exactly the newest ACTIVE tool's row is
    // open; every completed row collapses — enforced by a sweep, not by
    // tracking one followed key. The previous per-key bookkeeping leaked:
    // the executing upgrade REPLACES the delta slot's id ('delta-0' → real
    // toolCallId) and delta keys REUSE across iterations (each batch starts
    // at index 0), so orphaned 'delta-N' keys accumulated in openRows —
    // a reused key then read as 'already open', skipping BOTH auto-open and
    // auto-collapse: the 'Updated task list' row stuck open with its static
    // Arguments/Result view (user-reported).
    const ids = new Set(list.map(t => t.id || t));
    // 1. Prune orphaned keys (ids that no longer exist on any slot).
    let set = null;
    const mutate = () => { if (!set) set = new Set(openRows.value); return set; };
    for (const key of openRows.value) {
      if (!ids.has(key)) { set = mutate(); set.delete(key); }
    }
    // 2. Collapse every completed, open, NON-pinned row (the sweep — also
    //    heals anything the old leak left open).
    for (const t of list) {
      const key = t.id || t;
      if (t.status === 'completed' && openRows.value.has(key) && !userPinnedTools.value.has(key)) {
        set = mutate(); set.delete(key);
        if (autoFollowTool.value === key) autoFollowTool.value = null;
      }
    }
    // 3. Open the newest active row unless pinned or already open.
    if (newestKey != null && newestKey !== autoFollowTool.value
        && !userPinnedTools.value.has(newestKey) && !openRows.value.has(newestKey)) {
      set = mutate(); set.add(newestKey);
      autoFollowTool.value = newestKey;
    } else if (newestKey != null) {
      autoFollowTool.value = newestKey;   // keep the follow pointer on the active row
    }
    if (set) openRows.value = set;
  }, { deep: false });
  watch(streaming, (s) => { if (!s) { userPinnedTools.value = new Set(); autoFollowTool.value = null; }
    // Reset the whole detail-open set with the run: a new run must not
    // inherit the previous run's open rows (stale ids would also keep
    // summary-only rows open through the toolHasDetail gate if the set
    // leaked across runs).
    if (!s) openRows.value = new Set(); });

  // ── Auto-scroll pin for the live body ──
  // Collect the live pre per tool id; when the executing row's body grows,
  // keep its scroller pinned to the bottom.
  const livePres = new Map();   // toolKey → HTMLElement
  // User-intent release: ONLY real wheel/touch/pointer events release the
  // auto-scroll pin — never 'scroll' events. The programmatic pin itself
  // fires scroll events, and with content growing between frames a scroll
  // handler read atBottom=false and permanently released the pin (the
  // 'still not auto-scrolling' report): the same synthetic-events-are-not-
  // user-intent lesson as the toggle self-pinning. Wheel-down at bottom
  // re-arms the pin.
  const livePinReleased = new Set();
  function releaseLivePin(t) { livePinReleased.add(t.id || t); }
  // Rearm looks the scroller up in livePres rather than trusting
  // e.currentTarget: the event is re-emitted from ToolBodyView, so by the
  // time the parent listener runs, currentTarget is the row wrapper (no
  // overflow) — the real scroller only exists on the exposed bodyEl.
  function rearmLivePin(t) {
    const key = t.id || t;
    const el = livePres.get(key);
    if (el && el.scrollHeight - el.scrollTop - el.clientHeight < 24) livePinReleased.delete(key);
  }
  function setLivePre(t, el) {
    const key = t.id || t;
    if (el) livePres.set(key, el); else livePres.delete(key);
    if (el) el.scrollTop = el.scrollHeight;
  }
  // Pin loop: the arguments watch below fires per arguments growth; the
  // rAF here also covers renders the watch misses (e.g. the same-tick id
  // swap). Runs only while the row streams — started/stopped by the
  // streaming watch.
  let livePinRaf = null;
  function startLivePinLoop() {
    if (livePinRaf != null) return;
    const tick = () => {
      for (const [key, el] of livePres) {
        if (!livePinReleased.has(key)) el.scrollTop = el.scrollHeight;
      }
      livePinRaf = requestAnimationFrame(tick);
    };
    livePinRaf = requestAnimationFrame(tick);
  }
  function stopLivePinLoop() {
    if (livePinRaf != null) { cancelAnimationFrame(livePinRaf); livePinRaf = null; }
    livePres.clear(); livePinReleased.clear();
  }
  watch(streaming, (s) => { if (s) startLivePinLoop(); else stopLivePinLoop(); }, { immediate: true });
  watch(() => {
    const t = tools.value.find(x => x.status === 'executing' || x.status === 'pending');
    return t ? (t.arguments || '') : '';
  }, () => {
    nextTick(() => {
      for (const [key, el] of livePres) {
        if (!livePinReleased.has(key)) el.scrollTop = el.scrollHeight;
      }
    });
  });

  return {
    // group
    groupOpen, onGroupToggle, tcgState, runningIndex, runningTool,
    groupTotalSecs, groupProgressPct, toolSpinning,
    // rows
    isRowOpen, onRowToggle, toolKey,
    toolHasDetail, isLiveToolDetail, toolDuration,
    rawArgsOf, rawResultOf, staticTextOf, staticFileOf, staticLangOf, liveToolView,
    // live pin
    setLivePre, releaseLivePin, rearmLivePin,
  };
}
