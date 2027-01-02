// Full-history Markdown export for AjelixCode Desktop (native Save As dialog)
// with clean browser fallback when running outside Tauri.

const DEFAULT_PAGE_LIMIT = 200;
const DEFAULT_MAX_PAGES = 200;
const BLOB_REVOKE_DELAY_MS = 60_000;

export function sanitizeExportFilename(title) {
  const raw = String(title || '')
    .replace(/[<>:"/\\|?*\x00-\x1F]+/g, ' ')
    .trim()
    .replace(/\s+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 80);
  return (raw || 'chat') + '.md';
}

function messageIdOf(m) {
  return m?.id ?? m?.Id ?? null;
}

function createdAtMsOf(m) {
  const v = m?.createdAt ?? m?.CreatedAt;
  if (v == null) return null;
  const ms = typeof v === 'number' ? v : Date.parse(v);
  return Number.isFinite(ms) ? ms : null;
}

export async function fetchAllChatMessages(chatId, apiFetch, {
  pageLimit = DEFAULT_PAGE_LIMIT,
  maxPages = DEFAULT_MAX_PAGES,
} = {}) {
  const encodedId = encodeURIComponent(chatId);
  // Desktop host honours `?all=1` to return the entire persisted chat in one
  // read-only call without base64-hydrating attachments or mutating active_chat_id.
  // Remote/browser servers that ignore `?all=1` return `hasMore: true`, in which
  // case we paginate backwards identically to web chat.
  let page = await apiFetch(`/api/chats/${encodedId}?all=1&limit=${pageLimit}`);
  const chunks = [];
  const seen = new Set();

  const collectUnique = (rows) => {
    const out = [];
    for (const row of rows || []) {
      const id = messageIdOf(row);
      if (id != null) {
        if (seen.has(id)) continue;
        seen.add(id);
      }
      out.push(row);
    }
    return out;
  };

  chunks.push(collectUnique(page?.messages || []));

  let pages = 1;
  let prevOldest = null;
  while (page?.hasMore === true && pages < maxPages) {
    const timestamps = (page.messages || []).map(createdAtMsOf).filter(t => t != null);
    if (!timestamps.length) break;
    const oldest = Math.min(...timestamps);
    if (prevOldest != null && oldest >= prevOldest) break;
    prevOldest = oldest;

    pages += 1;
    const beforeIso = new Date(oldest).toISOString();
    page = await apiFetch(`/api/chats/${encodedId}?before=${encodeURIComponent(beforeIso)}&limit=${pageLimit}`);
    const older = collectUnique(page?.messages || []);
    if (!older.length) break;
    chunks.unshift(older);
  }

  const all = [];
  for (const chunk of chunks) all.push(...chunk);
  return all;
}

export function formatChatMarkdown(title, turns, assistantLabel = 'AjelixCode') {
  const lines = ['# ' + (title || 'Conversation'), ''];
  for (const t of turns || []) {
    if (!t || t.isCheckpoint) continue;
    if (t.role !== 'user' && t.role !== 'assistant' && t.role !== 'system') continue;
    const who = t.role === 'user' ? 'You' : t.role === 'system' ? 'System' : assistantLabel;
    const body = typeof t.content === 'string'
      ? t.content
      : Array.isArray(t.content)
        ? t.content.filter(p => p && p.type === 'text' && typeof p.text === 'string').map(p => p.text).join('\n')
        : '';
    const reasoning = typeof t.reasoning === 'string' ? t.reasoning.trim() : '';
    if (!body.trim() && !reasoning) continue;
    lines.push('**' + who + '**:', '');
    if (t.role === 'assistant' && reasoning) {
      lines.push('<details>', '<summary>Reasoning</summary>', '', reasoning, '', '</details>', '');
    }
    if (body.trim()) {
      lines.push(body.trim(), '');
    }
  }
  return lines.join('\n');
}

export function downloadMarkdownBlob(filename, markdown, { revokeDelayMs = BLOB_REVOKE_DELAY_MS } = {}) {
  const blob = new Blob([markdown], { type: 'text/markdown;charset=utf-8' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.style.display = 'none';
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), revokeDelayMs);
}
