// Tool presentation helpers — ported from the B2C portal (agent.js formatToolName /
// formatGeneratingLabel + the B2C tool row's 80-char result cap) and extended for the
// Cloud agents that return structured JSON results ({ exitCode, stdout, ... }).

const TOOL_NAMES = {
  bash: 'Ran command',
  skill: 'Loaded skill',
  read_file: 'Read file',
  write_file: 'Created file',
  edit_file: 'Edited file',
  ocr: 'Analyzed image',
  generate_image: 'Generated image',
  playbook: 'Ran playbook',
  transcribe: 'Transcribed audio',
  web_search: 'Searched the web',
  glob: 'Found files',
  grep: 'Searched content',
  todo_write: 'Updated task list',
  memory: 'Saved to memory',
  question: 'Asked you a question',
};

const GENERATING_LABELS = {
  bash: 'Running command...',
  write_file: 'Creating file...',
  edit_file: 'Editing file...',
  read_file: 'Reading file...',
  skill: 'Loading skill...',
  web_search: 'Searching the web...',
  ocr: 'Analyzing image...',
  generate_image: 'Generating image...',
  playbook: 'Running playbook...',
  transcribe: 'Transcribing audio...',
  glob: 'Finding files...',
  grep: 'Searching content...',
  todo_write: 'Updating task list...',
  memory: 'Saving to memory...',
  question: 'Preparing question...',
};

export function formatToolName(name) {
  if (!name) return 'Tool';
  const raw = String(name);
  // MCP tools are namespaced `<server>__<tool>`. When both segments are the
  // same ("fetch__fetch"), repeating them reads as a bug, not a namespace.
  const duplicateMcp = raw.match(/^([^_]+)__\1$/i);
  if (duplicateMcp) return duplicateMcp[1].replace(/\b\w/g, l => l.toUpperCase());
  return TOOL_NAMES[name] || raw.replace(/_/g, ' ').replace(/\s+/g, ' ').trim().replace(/\b\w/g, l => l.toUpperCase());
}

export function formatGeneratingLabel(name) {
  return GENERATING_LABELS[name] || 'Preparing action...';
}

/**
 * Short, human-friendly version of a tool result for the compact tool row.
 * Cloud agents often return JSON payloads — flatten to the meaningful bits:
 *   { exitCode: 0, stdout: 'text' }      → 'text'
 *   { result: 'text', ... }              → 'text'
 *   'File saved: /path'                  → '/path'
 * Falls back to the raw string; returns null when nothing should be shown.
 */
export function formatToolResult(result, toolName) {
  if (result == null) return null;
  let text;
  if (typeof result === 'object') {
    // structured payload: prefer stdout / content / result / data
    text = [result.stdout, result.content, result.result, result.data].find(v => typeof v === 'string' && v.trim()) || null;
    if (!text) {
      const err = result.stderr || result.error;
      if (typeof err === 'string' && err.trim()) text = (result.exitCode != null ? `exit ${result.exitCode}: ` : '') + err;
    }
  } else {
    text = String(result);
    // Cloud read_file (and friends) prefix serialized payloads with an index —
    // "1: {json}". Strip the prefix, then unwrap the first {...} object.
    const start = text.indexOf('{');
    const end = text.lastIndexOf('}');
    if (start >= 0 && end > start) {
      try {
        const obj = JSON.parse(text.slice(start, end + 1));
        const found = [obj.stdout, obj.content, obj.result, obj.data].find(v => typeof v === 'string' && v.trim());
        if (found) text = found;
      } catch { /* keep raw text */ }
    }
  }
  if (text == null) return null;
  text = String(text).trim();
  if (!text) return null;
  // file tools: the path carries the meaning — show just resource substring
  if (toolName === 'write_file' && text.startsWith('File saved: ')) text = text.slice('File saved: '.length);
  // single newlines inside command output collapse; keep truncated head
  text = text.replace(/\s*\n\s*/g, ' ');
  return text.length > 80 ? text.slice(0, 80) + '…' : text;
}

/** B2C formatModelName: catalog display name first, else prettified id. */
export function formatModelName(modelId, catalog = []) {
  if (!modelId) return 'AI';
  const found = catalog.find(m => m.id === modelId);
  if (found && found.displayName) return found.displayName;
  let name = String(modelId).replace(/^@preset\/ajelix-/i, '');
  return name.split(/[-_.]/).filter(Boolean)
    .map(w => w.charAt(0).toUpperCase() + w.slice(1))
    .join(' ');
}
