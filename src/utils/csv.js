// csv.js — RFC 4180-ish delimiter-text parsing for the preview panel's
// DataTable view. No dependencies, constant memory, quote-aware (commas and
// newlines inside quoted fields are honored). Kept deliberately tiny: the
// browser ships no CSV parser, everything else here is PrimeVue stock.

/**
 * Sniff the delimiter of a delimited-text file from a sample of lines.
 * Counts candidates OUTSIDE quotes; the most frequent wins.
 */
export function sniffDelimiter(sample) {
  const candidates = [',', ';', '\t', '|'];
  const count = { ',': 0, ';': 0, '\t': 0, '|': 0 };
  let best = ',', bestCount = 0, inQ = false;
  for (const ch of sample.slice(0, 4096)) {
    if (ch === '"') { inQ = !inQ; continue; }
    if (inQ) continue;
    const c = candidates.indexOf(ch);
    if (c !== -1 && ++count[ch] > bestCount) { bestCount = count[ch]; best = ch; }
  }
  return best;
}

/**
 * Parse delimited text into an array of rows (arrays of strings).
 * Handles: quoted fields, escaped quotes ("") inside quotes,
 * delimiters/newlines inside quoted fields, CRLF endings.
 */
export function parseDelimited(text, delimiter) {
  const rows = [];
  let row = [];
  let field = '';
  let inQ = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (inQ) {
      if (ch === '"') {
        if (text[i + 1] === '"') { field += '"'; i++; }
        else inQ = false;
      } else field += ch;
    } else if (ch === '"') inQ = true;
    else if (ch === delimiter) { row.push(field); field = ''; }
    else if (ch === '\n') { row.push(field); field = ''; rows.push(row); row = []; }
    else if (ch === '\r') continue;
    else field += ch;
  }
  if (field !== '' || row.length) { row.push(field); rows.push(row); }
  return rows;
}

/**
 * Build a DataTable model. Numeric-looking columns are typed as Number
 * (all non-empty values parse) so DataTable sorts numerically, not
 * lexically. Column fields are safe ids (c1..cN), headers deduped.
 */
export function toGridModel(rows) {
  if (!rows.length) return { columns: [], rows: [] };
  const used = new Set();
  const dataRows = rows.slice(1);
  const columns = rows[0].map((raw, ci) => {
    const header = (raw && raw.trim()) || `Column ${ci + 1}`;
    let field = `c${ci + 1}`;
    while (used.has(field)) field += '_';
    used.add(field);
    const numeric = dataRows.length > 0 && dataRows.every(r => {
      const v = String(r[ci] ?? '').trim();
      return v === '' || Number.isFinite(Number(v.replace(/,/g, '')));
    });
    return { field, header, numeric, ci };
  });
  const out = dataRows.map((r, i) => {
    const o = { __i: i };
    columns.forEach((c) => {
      const raw = r[c.ci] ?? '';
      const v = String(raw).trim();
      o[c.field] = c.numeric && v !== '' ? Number(v.replace(/,/g, '')) : raw;
    });
    return o;
  });
  return { columns, rows: out };
}
