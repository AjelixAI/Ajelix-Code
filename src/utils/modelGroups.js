/**
 * Group and filter models by provider, always pinning Ajelix Cloud first.
 *
 * Used by both the chat composer model picker and the Agent Editor model picker
 * so provider grouping, ordering, and search matching stay 100% consistent.
 */

export function isAjelixModel(m) {
  if (!m) return false;
  if (m.official === true) return true;
  const p = String(m.providerName || '').trim().toLowerCase();
  return p === 'ajelix' || p === 'ajelix cloud' || p.startsWith('ajelix ');
}

export function providerLabelFor(m) {
  if (isAjelixModel(m)) return 'Ajelix Cloud';
  const name = String(m?.providerName || '').trim();
  return name || 'Custom';
}

/**
 * Returns [{ provider, isAjelix, models: [...] }] with:
 * - Ajelix Cloud ALWAYS first (when present)
 * - Remaining providers sorted alphabetically
 * - Optional case-insensitive query filtering across displayName, id, and provider
 */
export function groupModelsByProvider(models, query = '') {
  const list = Array.isArray(models) ? models : [];
  const q = String(query || '').trim().toLowerCase();
  const map = new Map();

  for (const m of list) {
    if (!m?.id) continue;
    const provider = providerLabelFor(m);
    if (q) {
      const display = String(m.displayName || '').toLowerCase();
      const id = String(m.id || '').toLowerCase();
      const prov = provider.toLowerCase();
      if (!display.includes(q) && !id.includes(q) && !prov.includes(q)) continue;
    }
    if (!map.has(provider)) {
      map.set(provider, { provider, isAjelix: isAjelixModel(m), models: [] });
    }
    map.get(provider).models.push(m);
  }

  return [...map.values()].sort((a, b) => {
    if (a.isAjelix !== b.isAjelix) return a.isAjelix ? -1 : 1;
    return a.provider.localeCompare(b.provider, undefined, { sensitivity: 'base' });
  });
}
