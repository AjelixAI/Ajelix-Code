// Tool row vocabulary — the row reads `<tool name> ▸ <target>`.
//
// The label IS the function the model called, not a prose renaming of it:
//
//   bash ▸ cargo build --release
//   read_file ▸ app.ts
//   git_commit ▸ feature/steering
//
// The previous table mapped `bash` to "Run/Running/Ran", so a build row read
// "Ran ▸ cargo build --release". That hides which tool executed, and in an
// agent product it hides the tool vocabulary the user should be learning. A
// developer reading the transcript wants the call.
//
// Status is already carried by the row's status icon (spinner / tick / error)
// and by the live group header, so no tense inflection is needed.
//
// Raw arguments never appear in the row — only the derived target.
const TOOL_LABELS = {
  // Filesystem and shell
  bash: 'bash',
  read_file: 'read_file',
  write_file: 'write_file',
  edit_file: 'edit_file',
  apply_patch: 'apply_patch',
  glob: 'glob',
  grep: 'grep',
  // Web and media
  web_search: 'web_search',
  web_fetch: 'web_fetch',
  ocr: 'ocr',
  generate_image: 'generate_image',
  transcribe: 'transcribe',
  // Context and memory
  skill: 'skill',
  playbook: 'playbook',
  memory: 'memory',
  recall: 'recall',
  todo_write: 'todo_write',
  // Interaction
  question: 'question',
  check_artifacts: 'check_artifacts',
  // Git
  git_commit: 'git_commit',
  git_review: 'git_review',
  // Background jobs
  job: 'job',
  job_start: 'job_start',
  job_list: 'job_list',
  job_output: 'job_output',
  job_kill: 'job_kill',
  wait_for_jobs: 'wait_for_jobs',
  // Subagents
  subagent: 'subagent',
};

/**
 * The call's name as the row shows it.
 *
 * A known tool renders as itself (`read_file`). An MCP tool keeps its
 * server-qualified id (`context7__resolve-library-id`) because that is how the
 * model addresses it and how the user would look it up. An unknown name is
 * shown as-is rather than prettified: hiding an unrecognised tool behind prose
 * makes an unfamiliar call harder to identify, not easier.
 */
export function toolLabel(t) {
  const name = String(t?.name || 'tool');
  return TOOL_LABELS[name] || name;
}

export function verbFor(t) {
  return toolLabel(t);
}

// LIVE group-header label while running. Same name as the row; the header's
// spinner is what distinguishes "running" from "done", so inflecting the verb
// here would only restate the status.
export function liveVerbFor(t) {
  return toolLabel(t);
}

/**
 * Live progress label for a tool call while the model is still streaming its
 * arguments (`status === 'pending'`). Replaces the static "composing…" with
 * live line/file/size counts so long apply_patch / write_file calls feel alive.
 */
export function composingMetaFor(t) {
  const raw = typeof t?.arguments === 'string' ? t.arguments : '';
  if (raw.length < 24) return 'composing…';
  const name = t?.name || '';
  const escapedNl = (raw.match(/\\n/g) || []).length;
  const literalNl = (raw.match(/\n/g) || []).length;
  const lines = escapedNl + literalNl;

  if (name === 'apply_patch') {
    const files = (raw.match(/\*\*\*\s+(?:Add|Update|Delete)\s+File:/g) || []).length;
    if (files > 1 && lines > 0) return `${files} files · ${lines} lines`;
    if (lines > 0) return `${lines} line${lines === 1 ? '' : 's'}`;
  }
  if (['write_file', 'edit_file', 'create_file'].includes(name) && lines > 0) {
    return `${lines} line${lines === 1 ? '' : 's'}`;
  }
  if (lines >= 2) return `${lines} lines`;
  if (raw.length >= 1024) return `${(raw.length / 1024).toFixed(1)} KB`;
  if (raw.length >= 40) return `${raw.length} chars`;
  return 'composing…';
}

/** First line of a command: the row shows what ran, not a multi-line script. */
function firstLine(command) {
  const line = String(command || '').split('\n')[0].trim();
  return line;
}

function baseName(p) {
  if (!p) return '';
  return String(p).replace(/\\/g, '/').split('/').pop() || '';
}

// ('cd x && python - <<EOF') or the plain command. Long lines truncate in CSS.
export function commandChip(t) {
  let cmd;
  try {
    const raw = typeof t.arguments === 'string' ? t.arguments : JSON.stringify(t.arguments ?? {});
    const obj = JSON.parse(raw);
    cmd = String(obj.command || '');
  } catch { cmd = ''; }
  if (!cmd) return '';
  const first = cmd.split('\n')[0].trim();
  return first;
}

export function targetFor(t) {
  const name = t.name || '';
  if (name === 'bash') return commandChip(t);
  if (name === 'playbook') {
    try {
      const raw = typeof t.arguments === 'string' ? t.arguments : JSON.stringify(t.arguments ?? {});
      const obj = JSON.parse(raw);
      return baseName(obj.playbook_name || obj.name || obj.playbook || '');
    } catch { return ''; }
  }
  if (name === 'question') {
    // the recorded answer pair carries the meaning: '"Q"="A"'
    const r = typeof t.result === 'string' ? t.result : '';
    const m = /="([^"]*)"/.exec(r);
    return m ? m[1] : 'you';
  }
  if (name === 'todo_write') {
    try {
      const raw = typeof t.arguments === 'string' ? t.arguments : JSON.stringify(t.arguments ?? {});
      const obj = JSON.parse(raw);
      const list = Array.isArray(obj) ? obj : (Array.isArray(obj?.todos) ? obj.todos : []);
      return list.length ? `${list.length} task${list.length === 1 ? '' : 's'}` : '';
    } catch { return ''; }
  }
  if (name === 'apply_patch') {
    const raw = typeof t.arguments === 'string' ? t.arguments : JSON.stringify(t.arguments ?? {});
    const matches = [...raw.matchAll(/\*\*\*\s+(?:Add|Update|Delete)\s+File:\s*([^\r\n\\"]+)/g)];
    if (matches.length) {
      const first = baseName(matches[0][1].trim());
      return matches.length > 1 ? `${first} +${matches.length - 1}` : first;
    }
    return '';
  }
  if (['write_file', 'edit_file', 'read_file'].includes(name)) {
    try {
      const raw = typeof t.arguments === 'string' ? t.arguments : JSON.stringify(t.arguments ?? {});
      const obj = JSON.parse(raw);
      return baseName(obj.file_path || obj.path || obj.filename || '');
    } catch {
      const raw = typeof t.arguments === 'string' ? t.arguments : '';
      const m = /"(?:file_path|path|filename)"\s*:\s*"([^"]{1,200})"/.exec(raw);
      return m ? baseName(m[1]) : '';
    }
  }
  // Tools whose arguments name a concrete thing the row should show. Reading an
  // empty row tell the user nothing: `job_output ▸` does not say which job, and
  // `subagent ▸` does not say which task was delegated.
  const arg = (obj, ...keys) => {
    for (const key of keys) {
      const value = obj[key];
      if (typeof value === 'string' && value.trim()) return value.trim();
      if (Number.isFinite(value)) return String(value);
    }
    return '';
  };
  try {
    const raw = typeof t.arguments === 'string' ? t.arguments : JSON.stringify(t.arguments ?? {});
    const obj = JSON.parse(raw);

    // Background jobs: unified `job` tool + legacy job_* history rows.
    if (name === 'job') {
      const action = arg(obj, 'action');
      const detail = obj.command ? firstLine(obj.command) : arg(obj, 'id', 'job_id');
      return detail ? `${action} ${detail}`.trim() : action;
    }
    if (['job_output', 'job_kill'].includes(name)) return arg(obj, 'id', 'job_id');
    if (name === 'job_start') return firstLine(obj.command);

    // Delegation: prefer the model's own short description, then the name.
    if (name === 'subagent') return arg(obj, 'description', 'name');

    // Git: the reviewable unit is the branch or message.
    if (name === 'git_commit') return arg(obj, 'branch', 'message');
    if (name === 'git_review') return arg(obj, 'base', 'branch');

    // Applies a named file when the patch header gives one.
    if (name === 'apply_patch') return baseName(arg(obj, 'path', 'file_path'));

    // MCP tool arguments: show the first scalar, since the tool name is already
    // the server-qualified id and the argument is the only specific detail.
    if (name.includes('__') && !arg(obj, 'query', 'path')) {
      const first = Object.values(obj).find((v) => typeof v === 'string' && v.trim());
      return first ? String(first).slice(0, 40) : '';
    }

    // search-ish tools: show the query/pattern when short
    const q = arg(obj, 'query', 'pattern', 'search');
    if (q && q.length <= 40) return q;
  } catch { /* no target */ }
  return '';
}

/**
 * Added/removed line counts for a file step, or null when the tool carries none.
 *
 * Preferred source is `metadata` (structured, sent live over SSE); the fallback
 * parses the persisted result text, because that is what survives a reload and
 * a transcript must not change its mind about a diff after refreshing.
 */
export function diffStats(t) {
  if (t.status !== 'completed') return null;
  const m = t.metadata;
  if (m && Number.isFinite(m.added)) {
    return { added: m.added, removed: Number.isFinite(m.removed) ? m.removed : 0, created: !!m.created };
  }
  const text = typeof t.result === 'string' ? t.result : '';
  // "Wrote path (+12 −3)" / "Wrote path (+12)" / "Edited path (+2 −1)"
  const hit = /\+(\d+)(?:\s*\u2212(\d+))?\)?\s*$/.exec(text.trim());
  if (!hit) return null;
  return {
    added: Number(hit[1]),
    removed: hit[2] ? Number(hit[2]) : 0,
    created: /^Wrote /.test(text) && !hit[2],
  };
}

export function metaFor(t) {
  if (t.status !== 'completed') return '';
  const name = t.name || '';
  if (name === 'write_file' || name === 'edit_file' || name === 'apply_patch') {
    // A diff is the signal a dev wants, not the size of what was written.
    // "40 lines" said nothing about whether one identifier changed or the file
    // was rewritten; `+3 −1` says exactly that.
    const d = diffStats(t);
    if (d) return '';
    try {
      const raw = typeof t.arguments === 'string' ? t.arguments : JSON.stringify(t.arguments ?? {});
      const obj = JSON.parse(raw);
      const body = obj.content || obj.new_string || '';
      if (typeof body === 'string' && body) {
        const lines = body.split('\n').length;
        return `${lines} line${lines === 1 ? '' : 's'}`;
      }
    } catch { /* no meta */ }
  }
  if (name === 'playbook') {
    try {
      const raw = typeof t.arguments === 'string' ? t.arguments : JSON.stringify(t.arguments ?? {});
      const obj = JSON.parse(raw);
      return baseName(obj.playbook_name || obj.name || obj.playbook || '');
    } catch { /* no meta */ }
  }
  if (name === 'skill') {
    try {
      const raw = typeof t.arguments === 'string' ? t.arguments : JSON.stringify(t.arguments ?? {});
      const obj = JSON.parse(raw);
      // wire arg is skill_name (SkillTool.cs schema)
      return baseName(obj.skill_name || obj.skill || obj.name || '');
    } catch { /* no meta */ }
  }
  return '';
}

// Error surface: structured results with a non-zero exit or an error string.
export function isToolError(t) {
  const r = t.result;
  if (r && typeof r === 'object') {
    if (r.exitCode != null && Number(r.exitCode) !== 0) return true;
    if (typeof r.error === 'string' && r.error.trim()) return true;
  }
  return false;
}
