// Tool step vocabulary — the "one row pattern" anatomy: verb (inflected by
// status), target chip, meta. Ports the Tool Call Group demo's semantics:
//   pending   → infinitive ("Create")
//   executing → present participle ("Creating")
//   completed → past tense ("Created")
// Raw arguments never appear in the row — only the derived target.

const VERBS = {
  bash: ['Run', 'Running', 'Ran'],
  skill: ['Load skill', 'Loading skill', 'Loaded skill'],
  read_file: ['Read', 'Reading', 'Read'],
  write_file: ['Create', 'Creating', 'Created'],
  edit_file: ['Edit', 'Editing', 'Edited'],
  ocr: ['Analyze', 'Analyzing', 'Analyzed'],
  generate_image: ['Generate image', 'Generating image', 'Generated image'],
  playbook: ['Run playbook', 'Running playbook', 'Ran playbook'],
  transcribe: ['Transcribe', 'Transcribing', 'Transcribed'],
  web_search: ['Search the web', 'Searching the web', 'Searched the web'],
  glob: ['Find files', 'Finding files', 'Found files'],
  grep: ['Search content', 'Searching content', 'Searched content'],
  todo_write: ['Update task list', 'Updating task list', 'Updated task list'],
  memory: ['Save to memory', 'Saving to memory', 'Saved to memory'],
  question: ['Ask', 'Asking', 'Asked'],
};

// index: 0 pending, 1 executing, 2 completed/error
export function verbFor(t) {
  const verbs = VERBS[t.name] || null;
  if (!verbs) {
    const base = String(t.name || 'tool').replace(/_/g, ' ');
    if (t.status === 'executing') return 'Preparing ' + base + '...';
    return base.charAt(0).toUpperCase() + base.slice(1);
  }
  const i = t.status === 'executing' ? 1 : t.status === 'pending' ? 0 : 2;
  return verbs[i];
}

// LIVE group-header verb while running: participle + running target
export function liveVerbFor(t) {
  const verbs = VERBS[t.name];
  if (!verbs) return 'Preparing ' + String(t.name || 'tool').replace(/_/g, ' ');
  return verbs[1];
}

function baseName(p) {
  if (!p) return '';
  return String(p).replace(/\\/g, '/').split('/').pop() || '';
}

/**
 * Strip the sandbox mount prefix so a command chip reads as the user's own
 * workspace rather than the container path the agent happens to run in.
 *
 * `/mnt/workspace` is an implementation detail of the sandbox: the user's tree
 * is "the workspace", and `/mnt/...` in a tool row leaks infrastructure the
 * same way it did in assistant prose (fixed there earlier). Rewriting to
 * `/workspace` keeps the command legible and still truthful about structure.
 *
 * Only the mount root is rewritten — a bare `/mnt` (as in `ls -A /mnt`) stays,
 * because that is genuinely what the agent inspected.
 */
export function scrubSandboxPaths(text) {
  if (!text) return text;
  return String(text).replace(/\/mnt\/workspace/g, '/workspace');
}

// ('cd x && python - <<EOF') or the plain command. Long lines truncate in CSS.
export function commandChip(t) {
  let cmd = '';
  try {
    const raw = typeof t.arguments === 'string' ? t.arguments : JSON.stringify(t.arguments ?? {});
    const obj = JSON.parse(raw);
    cmd = String(obj.command || '');
  } catch { cmd = ''; }
  if (!cmd) return '';
  const first = cmd.split('\n')[0].trim();
  return scrubSandboxPaths(first);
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
  // search-ish tools: show the query/pattern when short
  try {
    const raw = typeof t.arguments === 'string' ? t.arguments : JSON.stringify(t.arguments ?? {});
    const obj = JSON.parse(raw);
    const q = obj.query || obj.pattern || obj.search || '';
    if (typeof q === 'string' && q && q.length <= 40) return q;
  } catch { /* no target */ }
  return '';
}

export function metaFor(t) {
  if (t.status !== 'completed') return '';
  const name = t.name || '';
  if (name === 'write_file' || name === 'edit_file') {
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
