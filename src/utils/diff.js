/**
 * Unified-diff parsing for the Changes panel.
 *
 * Extracted from ChangesPanel.vue because this is load-bearing logic that had
 * three rendering bugs in a row (CRLF padding, doubled +/- markers, git
 * plumbing lines leaking into the view) — all invisible to any test while it
 * lived inside a component.
 */

/**
 * Diff text → renderable rows with real line numbers.
 *
 * Numbers come from the hunk headers, not from counting: `@@ -a,b +c,d @@`
 * resets both counters, and each later line advances the old counter
 * (context/deletion), the new counter (context/addition), or both. Counting
 * from the top of the file instead would drift on every hunk.
 *
 * Deleted rows carry only the old number, added rows only the new one — how a
 * real git client renders them.
 *
 * Skipped entirely: git's plumbing header (`diff --git`, `index abc..def`,
 * `--- a/x`, `+++ b/x`, mode/rename lines) because the file row already names
 * the file, and the `\ No newline at end of file` marker. Hunk headers keep
 * only their trailing context (usually the enclosing function), since the
 * numbers are already in the gutter.
 */
export function diffLines(text, limit = 600) {
  if (!text) return [];
  const rows = [];
  let oldNo = 0;
  let newNo = 0;

  for (const raw of text.split('\n')) {
    // git on Windows emits CRLF; a stray \r pads every row and makes a blank
    // context line look non-empty.
    const line = raw.endsWith('\r') ? raw.slice(0, -1) : raw;

    if (isPlumbing(line)) continue;
    if (line.startsWith('\\')) continue;   // "\ No newline at end of file"

    const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$/.exec(line);
    if (hunk) {
      oldNo = Number(hunk[1]);
      newNo = Number(hunk[2]);
      rows.push({ text: (hunk[3] || '').trim(), kind: 'hunk', oldNo: null, newNo: null });
      if (rows.length >= limit) break;
      continue;
    }

    // The leading marker is dropped: the sign column renders it.
    if (line.startsWith('+')) {
      rows.push({ text: line.slice(1), kind: 'add', newNo: newNo++, oldNo: null });
    } else if (line.startsWith('-')) {
      rows.push({ text: line.slice(1), kind: 'del', oldNo: oldNo++, newNo: null });
    } else if (line.startsWith(' ')) {
      rows.push({ text: line.slice(1), kind: 'ctx', oldNo: oldNo++, newNo: newNo++ });
    } else if (line.length === 0) {
      continue;                            // trailing newline at EOF
    } else {
      rows.push({ text: line, kind: 'ctx', oldNo: null, newNo: null });
    }
    if (rows.length >= limit) break;
  }
  return rows;
}

function isPlumbing(line) {
  return line.startsWith('diff --git')
    || line.startsWith('index ')
    || line.startsWith('new file mode')
    || line.startsWith('deleted file mode')
    || line.startsWith('similarity index')
    || line.startsWith('dissimilarity index')
    || line.startsWith('rename from')
    || line.startsWith('rename to')
    || line.startsWith('old mode')
    || line.startsWith('new mode')
    || line.startsWith('+++')
    || line.startsWith('---');
}
