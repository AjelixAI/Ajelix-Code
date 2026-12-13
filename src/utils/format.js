// format.js — the three small helpers that used to be hand-rolled at
// 4 (lang labels), 3 (byte sizes) and ~8 (case-insensitive field picks)
// different sites. One home stops the drift (the copies already disagreed:
// one had `yml`, another didn't; one rounded KB to 0 digits, another 1).

// ── Language display names ──────────────────────────────────────────────
// Map an editor-language id (js, py, csharp…) to its human name. Unknown
// ids capitalize ("rust" → "Rust"); empty → "Code".
const LANG_LABELS = {
  js: 'JavaScript', jsx: 'JSX', ts: 'TypeScript', tsx: 'TSX', py: 'Python',
  sql: 'SQL', bash: 'Shell', sh: 'Shell', html: 'HTML', css: 'CSS',
  json: 'JSON', yaml: 'YAML', yml: 'YAML', text: 'Code', md: 'Markdown',
  vb: 'Visual Basic', csis: 'C#', csharp: 'C#', fsharp: 'F#',
  javascript: 'JavaScript', typescript: 'TypeScript', python: 'Python',
};

export function langLabel(lang) {
  const l = (lang || '').toLowerCase();
  return LANG_LABELS[l] || (l ? l.charAt(0).toUpperCase() + l.slice(1) : 'Code');
}

// ── Byte sizes ──────────────────────────────────────────────────────────
// B / KB (0 decimals) / MB (1 decimal) / GB (1 decimal).
export function formatBytes(bytes) {
  if (bytes == null) return '';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1048576) return `${(bytes / 1024).toFixed(0)} KB`;
  if (bytes < 1073741824) return `${(bytes / 1048576).toFixed(1)} MB`;
  return `${(bytes / 1073741824).toFixed(1)} GB`;
}

// ── Case-insensitive field pick ─────────────────────────────────────────
// Server JSON casing varies between rows/versions (camel vs Pascal vs
// snake). pick(raw, 'chatId') tries chatId → ChatId → chat_id.
export function pick(raw, key) {
  if (raw == null) return undefined;
  if (raw[key] !== undefined) return raw[key];
  const pascal = key.charAt(0).toUpperCase() + key.slice(1);
  if (raw[pascal] !== undefined) return raw[pascal];
  const snake = key.replace(/[A-Z]/g, (m) => '_' + m.toLowerCase());
  if (raw[snake] !== undefined) return raw[snake];
  const Snake = snake.charAt(0).toUpperCase() + snake.slice(1);
  return raw[Snake];
}

// ── Relative time (chat + file-history surfaces) ──
// "2 min ago" / "yesterday" / "Sep 14" — compact, no year for recent dates.
export function timeAgo(dateInput) {
  const d = dateInput instanceof Date ? dateInput : new Date(dateInput);
  if (isNaN(d.getTime())) return '';
  const diff = Date.now() - d.getTime();
  const min = Math.floor(diff / 60000);
  if (min < 1) return 'just now';
  if (min < 60) return `${min} min ago`;
  const h = Math.floor(min / 60);
  if (h < 24) return `${h} h ago`;
  const days = Math.floor(h / 24);
  if (days === 1) return 'yesterday';
  if (days < 7) return `${days} days ago`;
  // older: month + day, year when not the current one
  const opts = { month: 'short', day: 'numeric' };
  if (d.getFullYear() !== new Date().getFullYear()) opts.year = 'numeric';
  return d.toLocaleDateString(undefined, opts);
}
