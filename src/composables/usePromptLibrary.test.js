// Backend contract tests for the prompt library CLIENT composable — the
// server shape (camelCase wire, scope user|org, mine flag) is asserted here
// via a mocked fetch. Guards the two-tier split the UI depends on.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { usePromptLibrary, resetPromptLibraryForTests } from './usePromptLibrary.js';

const realFetch = globalThis.fetch;
let responders = [];

function respond(status, body) {
  // api() consumes res.text() then JSON.parses — the wire contract is text, not json()
  const payload = typeof body === 'string' ? body : JSON.stringify(body);
  return { status, ok: status >= 200 && status < 300, text: async () => payload, json: async () => JSON.parse(payload) };
}

describe('prompt library client ↔ API contract', () => {
  beforeEach(() => {
    resetPromptLibraryForTests();
    responders = [];
    globalThis.fetch = async (url, init) => {
      const path = url.split('?')[0];
      const r = responders.find(x => x.match.test(path) && (!x.method || x.method === (init?.method || 'GET')));
      if (!r) return respond(404, { error: 'route not mocked: ' + path });
      return respond(r.status ?? 200, r.body ?? []);
    };
  });
  afterEach(() => { globalThis.fetch = realFetch; });

  it('GET maps rows into Mine and Company tiers by scope', async () => {
    responders = [{ match: /prompt-library$/, body: [
      { id: 'u1', title: 'My prompt', body: 'A', category: 'Mine', scope: 'user', mine: true },
      { id: 'o1', title: 'Team prompt', body: 'B', category: 'Company', scope: 'org', mine: true },
      { id: 'o2', title: 'Other prompt', body: 'C', category: 'Company', scope: 'org', mine: false },
    ] }];
    const lib = usePromptLibrary();
    await lib.refresh();
    expect(lib.mine.value.map(e => e.id)).toEqual(['u1']);
    expect(lib.shared.value.map(e => e.id)).toEqual(['o1', 'o2']);
  });

  it('share flip posts to /:id/share and then refetches the tiers', async () => {
    const seen = [];
    globalThis.fetch = async (url, init) => {
      const path = url.split('?')[0];
      seen.push({ path, method: init?.method || 'GET' });
      if (path.endsWith('/share')) return respond(204, '');
      return respond(200, [
        seen.some(s => s.method === 'POST' && s.path.endsWith('/u1/share'))
          ? { id: 'u1', title: 'Mine A', body: 'x', scope: 'org', mine: true }
          : { id: 'u1', title: 'Mine A', body: 'x', scope: 'user', mine: true },
      ]);
    };
    const lib = usePromptLibrary();
    await lib.setShared('u1', true);
    expect(seen.some(s => s.method === 'POST' && s.path.endsWith('/u1/share'))).toBe(true);
    expect(lib.shared.value.map(e => e.id)).toEqual(['u1']);   // after refetch it moved tiers
  });

  it('add() POSTs title/body/category and the failure path surfaces errors', async () => {
    let called = null;
    globalThis.fetch = async (url, init) => {
      called = { url, body: JSON.parse(init?.body) };
      return respond(400, { error: 'too long' });
    };
    const lib = usePromptLibrary();
    const ok = await lib.add('T', 'B').catch(() => false);
    expect(ok).toBe(false);                       // failure surfaces as false, no throw
    expect(called?.body?.title).toBe('T');
    expect(called?.body?.category).toBe('Mine');  // created under the user tier by default
  });
});
