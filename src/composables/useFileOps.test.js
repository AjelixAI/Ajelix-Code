import { describe, it, expect, vi } from 'vitest';
import { resolveUploadTarget, useFileOps, chunkByBytes, MAX_BATCH_BYTES, renameTarget } from './useFileOps.js';

/**
 * Uploading a folder collapsed into a flat pile.
 *
 * Two separate faults, same symptom ("folder upload does not work"):
 *
 *  1. There was no folder picker at all — the only file input had `multiple`
 *     and no `webkitdirectory`, so a browser could not offer a directory.
 *  2. `uploadFiles` ignored `webkitRelativePath`, so even a DIRECTORY DROP (which
 *     does produce relative paths) sent every file to the destination directory
 *     under its bare name. "docs/a/report.pdf" and "docs/b/report.pdf" landed as
 *     one file.
 *
 * These pin the path arithmetic that (2) got wrong. The upload loop itself is
 * thin enough to read; this is the part where a mistake is silent.
 */
describe('resolveUploadTarget', () => {
  it('puts a plain multi-file pick in the open folder', () => {
    // No webkitRelativePath: this is the ordinary "pick 3 files" case and must
    // not grow a directory.
    expect(resolveUploadTarget('clients', 'a.txt'))
      .toEqual({ targetDir: 'clients', name: 'a.txt', subDir: '' });
  });

  it('keeps the picked folder as a subdirectory of the open folder', () => {
    // The reported case: pick the folder "docs" (containing notes.md) while
    // "clients" is open → clients/docs/notes.md, not clients/notes.md.
    expect(resolveUploadTarget('clients', 'docs/notes.md'))
      .toEqual({ targetDir: 'clients/docs', name: 'notes.md', subDir: 'docs' });
  });

  it('recreates a deep chain', () => {
    expect(resolveUploadTarget('', 'a/b/c/x.txt'))
      .toEqual({ targetDir: 'a/b/c', name: 'x.txt', subDir: 'a/b/c' });
  });

  it('composes a deep chain under the open folder', () => {
    expect(resolveUploadTarget('clients/acme', 'src/lib/x.ts'))
      .toEqual({ targetDir: 'clients/acme/src/lib', name: 'x.ts', subDir: 'src/lib' });
  });

  it('does not double the slash at the scope root', () => {
    // "" + "/docs" would POST path="/docs", which the server normalises but
    // which compared unequal to the tree's own keys and broke row matching.
    expect(resolveUploadTarget('', 'docs/notes.md').targetDir).toBe('docs');
    expect(resolveUploadTarget(null, 'docs/notes.md').targetDir).toBe('docs');
  });

  it('tolerates a leading slash and Windows separators', () => {
    // Some platforms hand back "\\docs\\notes.md"; a naive split on '/' would
    // treat the whole thing as one filename.
    expect(resolveUploadTarget('clients', '/docs/notes.md'))
      .toEqual({ targetDir: 'clients/docs', name: 'notes.md', subDir: 'docs' });
    expect(resolveUploadTarget('clients', 'docs\\notes.md'))
      .toEqual({ targetDir: 'clients/docs', name: 'notes.md', subDir: 'docs' });
  });

  it('trims a trailing slash on the open folder', () => {
    expect(resolveUploadTarget('clients/', 'a.txt').targetDir).toBe('clients');
    expect(resolveUploadTarget('/clients/', 'docs/a.txt').targetDir).toBe('clients/docs');
  });

  it('reports no subDir when the file sits at the picked root', () => {
    // "docs/notes.md" picked at root → creates "docs", which IS the subDir.
    // A single-segment path means the file belongs directly in `dir`.
    expect(resolveUploadTarget('clients', 'notes.md').subDir).toBe('');
  });

  it('never yields a traversal path from the split alone', () => {
    // Browsers do not produce ".." here, but the resolver must not MANUFACTURE
    // a path that looks like one: the server is the rejecting layer, and it can
    // only reject what it is shown.
    const r = resolveUploadTarget('clients', 'docs/../../etc/passwd');
    expect(r.targetDir.startsWith('clients/')).toBe(true);
  });
});

/**
 * Uploads are BATCHED: one multipart request for a whole pick or folder drop.
 *
 * Why this matters (reported 2026-10-29: "why is it so slow?"): /upload costs
 * two full-tree operations PER FILE server-side — a tenant-wide `du` for quota
 * and a git commit for project scope. A 60-file folder paid 60 `du` walks and
 * 60 commits. /upload-batch checks quota once against the summed size and
 * commits once.
 *
 * No zip layer: a single multipart body is already one stream, and zipping
 * would hide per-file progress behind one opaque blob and add CPU on both ends.
 */
describe('batched upload', () => {
  function harness({ onChanged } = {}) {
    const calls = [];
    globalThis.fetch = vi.fn(async (url, init) => {
      const u = String(url);
      calls.push({ url: u, init });
      if (u.includes('/api/storage/upload-batch')) {
        return { ok: true, status: 200, json: async () => ({ uploaded: ['docs/a.txt', 'docs/sub/b.txt'], failed: [] }) };
      }
      return { ok: true, status: 200, json: async () => ({}) };
    });
    return { ops: useFileOps('proj-1', onChanged), calls };
  }

  const withRel = (name, rel) => {
    const f = new File(['x'], name, { type: 'text/plain' });
    Object.defineProperty(f, 'webkitRelativePath', { value: rel, configurable: true });
    return f;
  };

  it('sends ONE request for a multi-file pick', async () => {
    const { ops, calls } = harness();
    await ops.uploadFiles([withRel('a.txt', 'a.txt'), withRel('b.txt', 'b.txt')], '');

    const uploads = calls.filter(c => c.url.includes('/storage/upload'));
    expect(uploads.length).toBe(1);
    expect(uploads[0].url).toContain('/upload-batch');
  });

  it('declares every target directory and each file\'s own directory', async () => {
    const { ops, calls } = harness();
    await ops.uploadFiles([withRel('a.txt', 'docs/a.txt'), withRel('b.txt', 'docs/sub/b.txt')], '');

    const fd = calls.find(c => c.url.includes('/upload-batch')).init.body;
    expect(fd.getAll('dirs')).toEqual(['docs', 'docs/sub']);
    expect(fd.getAll('filePath')).toEqual(['docs', 'docs/sub']);
    expect(fd.getAll('file').length).toBe(2);
  });

  it('publishes progress with both a file count and a byte count', async () => {
    // A folder of 3 videos is 3 files but 2 GB: a count-only bar sits at 0% for
    // a minute and reads as stuck.
    const { ops } = harness();
    const p = ops.uploadFiles([withRel('a.txt', 'a.txt')], '');
    const during = ops.progress.value;
    expect(during).not.toBeNull();
    expect(during.total).toBe(1);
    expect(during.bytesTotal).toBeGreaterThan(0);
    await p;
  });

  it('falls back to per-file uploads when the API has no batch route', async () => {
    // Version skew: an older API 404s /upload-batch. Degrade to "slow but
    // working" rather than failing the whole transfer.
    const calls = [];
    globalThis.fetch = vi.fn(async (url) => {
      const u = String(url);
      calls.push(u);
      if (u.includes('/upload-batch')) return { ok: false, status: 404, json: async () => ({}) };
      return { ok: true, status: 200, json: async () => ({}) };
    });
    const ops = useFileOps('proj-1', () => {});
    await ops.uploadFiles([withRel('a.txt', 'a.txt'), withRel('b.txt', 'b.txt')], '');

    expect(calls.filter(u => u.includes('/api/storage/upload?')).length).toBe(2);
  });

  it('reports per-file failures instead of silently succeeding', async () => {
    globalThis.fetch = vi.fn(async () => ({
      ok: true, status: 200,
      json: async () => ({ uploaded: ['a.txt'], failed: [{ name: 'b.txt', error: 'nope' }] }),
    }));
    const ops = useFileOps('proj-1', () => {});
    await expect(ops.uploadFiles([withRel('a.txt', 'a.txt'), withRel('b.txt', 'b.txt')], ''))
      .rejects.toThrow(/b\.txt/);
  });
});

describe('uploadDropped (folder drag-and-drop)', () => {
  const mkEntry = (name, children = []) => ({
    name, isFile: false, isDirectory: true,
    createReader() {
      let sent = false;
      return { readEntries(cb) { if (sent) return cb([]); sent = true; cb(children); } };
    },
  });
  const mkFileEntry = (name) => ({ name, isFile: true, isDirectory: false, file: (res) => res(new File(['x'], name)) });

  it('collapses a dropped tree into ONE batch request', async () => {
    // The old walker POSTed a folder per directory and uploaded file by file.
    const calls = [];
    globalThis.fetch = vi.fn(async (url) => {
      const u = String(url);
      calls.push(u);
      if (u.includes('/upload-batch')) return { ok: true, status: 200, json: async () => ({ uploaded: [], failed: [] }) };
      return { ok: true, status: 200, json: async () => ({}) };
    });
    const ops = useFileOps('proj-1', () => {});

    const tree = mkEntry('docs', [mkEntry('sub', [mkFileEntry('b.txt')])]);
    await ops.uploadDropped([{ webkitGetAsEntry: () => tree }], '');

    expect(calls.filter(u => u.includes('/upload-batch')).length).toBe(1);
    // The batch creates directories server-side, but it returns only FILE
    // paths — so the client must also create them to put rows in the tree.
    // Without this the upload landed and the panel showed nothing until a
    // manual refresh (reported 2026-11-01).
    expect(calls.filter(u => u.includes('/api/storage/folder')).length).toBeGreaterThan(0);
  });

  it('creates a dropped folder that contains no files', async () => {
    // A file-only walk would silently drop empty folders.
    const calls = [];
    globalThis.fetch = vi.fn(async (url, init) => {
      calls.push({ u: String(url), body: init?.body });
      return { ok: true, status: 200, json: async () => ({}) };
    });
    const ops = useFileOps('proj-1', () => {});
    await ops.uploadDropped([{ webkitGetAsEntry: () => mkEntry('empty') }], '');

    const folderPosts = calls.filter(c => c.u.includes('/api/storage/folder'));
    expect(folderPosts.length).toBe(1);
    expect(JSON.parse(folderPosts[0].body)).toEqual({ path: 'empty' });
  });
});

/**
 * Multi-file upload failed with a bare error (reported 2026-10-29).
 *
 * Batching sent EVERY picked file as one multipart body. The API sets no
 * Kestrel/FormOptions override, so ASP.NET's default 30 MB request cap applies;
 * the composer allows 30 files of up to 12 MB each, i.e. up to 360 MB in one
 * request. Confirmed against the live API: a 40 MB body returns
 * `413` with an EMPTY body — which the client surfaced as a contentless
 * "Upload failed", the exact report.
 *
 * Chunks keep each REQUEST cheap (one `du` + one commit) without ever exceeding
 * the cap.
 */
describe('batch chunking', () => {
  it('splits a plan so no request exceeds the budget', () => {
    const MB = 1024 * 1024;
    const plan = Array.from({ length: 10 }, (_, i) => ({ file: { size: 5 * MB, name: `f${i}` }, targetDir: '' }));
    const chunks = chunkByBytes(plan, 20 * MB);

    expect(chunks.length).toBeGreaterThan(1);
    for (const c of chunks) {
      const bytes = c.reduce((n, p) => n + p.file.size, 0);
      expect(bytes).toBeLessThanOrEqual(20 * MB);
    }
    // Nothing is lost or duplicated by the split.
    expect(chunks.flat()).toHaveLength(10);
  });

  it('keeps small picks in ONE request', () => {
    // The chunking must not defeat the point of batching.
    const plan = Array.from({ length: 3 }, (_, i) => ({ file: { size: 1000, name: `f${i}` }, targetDir: '' }));
    expect(chunkByBytes(plan, 20 * 1024 * 1024)).toHaveLength(1);
  });

  it('gives an over-budget file its own request instead of dropping it', () => {
    // A 25 MB file alone exceeds the 20 MB budget; refusing it here would lose
    // a file the server would actually accept (its cap is 30 MB).
    const MB = 1024 * 1024;
    const plan = [
      { file: { size: 1 * MB, name: 'a' }, targetDir: '' },
      { file: { size: 25 * MB, name: 'big' }, targetDir: '' },
      { file: { size: 1 * MB, name: 'c' }, targetDir: '' },
    ];
    const chunks = chunkByBytes(plan, 20 * MB);
    expect(chunks.flat().map(p => p.file.name)).toEqual(['a', 'big', 'c']);
    const bigChunk = chunks.find(c => c.some(p => p.file.name === 'big'));
    expect(bigChunk).toHaveLength(1);
  });

  it('defaults to a budget safely under the server cap', () => {
    // The API and BFF raise Kestrel's 30 MB default to Storage:MaxUploadBytes
    // (512 MiB). The chunk budget sits well under it: multipart boundaries and
    // sibling form fields take a few KB, and a request near the cap is the one
    // most likely to hit a proxy timeout.
    expect(MAX_BATCH_BYTES).toBeLessThan(512 * 1024 * 1024);
    // ...and far enough above a single ordinary file that batching still batches.
    expect(MAX_BATCH_BYTES).toBeGreaterThan(12 * 1024 * 1024);
  });

  it('uploads a multi-file pick in more than one request when it must', async () => {
    const MB = 1024 * 1024;
    const requests = [];
    globalThis.fetch = vi.fn(async (url, init) => {
      if (String(url).includes('/upload-batch')) {
        requests.push(init.body.getAll('file').map(f => f.name));
        const names = init.body.getAll('file').map(f => f.name);
        return { ok: true, status: 200, json: async () => ({ uploaded: names, failed: [] }) };
      }
      return { ok: true, status: 200, json: async () => ({}) };
    });
    const ops = useFileOps('p1', () => {});

    // 6 × 60 MB = 360 MB > the 256 MB chunk budget, so this MUST split.
    const files = Array.from({ length: 6 }, (_, i) => {
      const f = new File(['x'], `f${i}.bin`);
      Object.defineProperty(f, 'size', { value: 60 * MB });
      return f;
    });
    await ops.uploadFiles(files, '');

    expect(requests.length).toBeGreaterThan(1);
    expect(requests.flat().sort()).toEqual(files.map(f => f.name).sort());
  });
});

/**
 * "I dragged a folder in, it worked, but the panel never updated — I had to
 * refresh." (reported 2026-11-01)
 *
 * The batch endpoint creates directories SERVER-side but returns only file
 * paths. Nothing told the client's tree, so the files landed with no folder row
 * to hold them and the dropped root was never expanded.
 */
describe('folder upload patches the tree', () => {
  it('emits a create patch for every directory in the chain', async () => {
    const patches = [];
    globalThis.fetch = vi.fn(async (url) => {
      const u = String(url);
      if (u.includes('/upload-batch')) {
        return { ok: true, status: 200, json: async () => ({ uploaded: ['docs/sub/a.txt'], failed: [] }) };
      }
      return { ok: true, status: 200, json: async () => ({}) };
    });
    const ops = useFileOps('proj-1', (p) => patches.push(p));

    const f = new File(['x'], 'a.txt');
    Object.defineProperty(f, 'webkitRelativePath', { value: 'docs/sub/a.txt', configurable: true });
    await ops.uploadFiles([f], '');

    const created = patches.filter(p => p.type === 'create').map(p => p.to);
    expect(created).toContain('docs');
    expect(created).toContain('docs/sub');
  });

  it('creates the chain before sending the files', async () => {
    // Order matters: the file patch targets a directory row, so the row must
    // exist first or the row is added to a directory the tree never renders.
    const order = [];
    globalThis.fetch = vi.fn(async (url) => {
      const u = String(url);
      order.push(u.includes('/upload-batch') ? 'batch' : 'folder');
      if (u.includes('/upload-batch')) return { ok: true, status: 200, json: async () => ({ uploaded: [], failed: [] }) };
      return { ok: true, status: 200, json: async () => ({}) };
    });
    const ops = useFileOps('proj-1', () => {});

    const f = new File(['x'], 'a.txt');
    Object.defineProperty(f, 'webkitRelativePath', { value: 'docs/a.txt', configurable: true });
    await ops.uploadFiles([f], '');

    expect(order.indexOf('folder')).toBeLessThan(order.indexOf('batch'));
  });
});

/**
 * "It uploads files, but still shows error." (reported 2026-11-01)
 *
 * The batch endpoint returns { uploaded, failed }. The client threw whenever
 * `failed` was non-empty — AFTER the successful parts had already patched the
 * tree — and the message dropped `f.error`, so the toast read
 *
 *     Upload failed: distillation-research-plan.md
 *
 * with no cause, while the files sat there in the panel. Both halves are wrong:
 * a partial success is not a failure, and the server's reason must survive.
 */
describe('partial batch failures', () => {
  const withRel = (name, rel) => {
    const f = new File(['x'], name, { type: 'text/plain' });
    Object.defineProperty(f, 'webkitRelativePath', { value: rel, configurable: true });
    return f;
  };

  function harness(body) {
    globalThis.fetch = vi.fn(async (url) => {
      const u = String(url);
      if (u.includes('/upload-batch')) return { ok: true, status: 200, json: async () => body };
      return { ok: true, status: 200, json: async () => ({}) };
    });
    return useFileOps('p1', () => {});
  }

  it('keeps the server reason in the message', async () => {
    const ops = harness({
      uploaded: ['docs/ok.csv'],
      failed: [{ name: 'bad.md', error: 'Invalid file name.' }],
    });

    await expect(ops.uploadFiles([withRel('bad.md', 'docs/bad.md')], ''))
      .rejects.toThrow(/Invalid file name/);
  });

  it('marks the error as PARTIAL when some files landed', async () => {
    // The panel uses this to show "N uploaded" alongside the warning instead of
    // claiming the whole upload failed.
    const ops = harness({
      uploaded: ['docs/a.csv', 'docs/b.csv'],
      failed: [{ name: 'c.md', error: 'empty file' }],
    });

    await ops.uploadFiles([withRel('c.md', 'docs/c.md')], '')
      .then(() => { throw new Error('expected a rejection'); })
      .catch(e => {
        expect(e.partial).toEqual({ uploaded: 2, failed: 1 });
      });
  });

  it('does NOT mark partial when nothing landed', async () => {
    const ops = harness({ uploaded: [], failed: [{ name: 'x.md', error: 'empty file' }] });
    await ops.uploadFiles([withRel('x.md', 'x.md')], '')
      .then(() => { throw new Error('expected a rejection'); })
      .catch(e => { expect(e.partial).toBeUndefined(); });
  });
});

/**
 * "I dropped multiple files, it only uploaded one." (reported 2026-11-01)
 *
 * `dataTransfer.items` is a LIVE DataTransferItemList. It is readable only while
 * the drop handler runs, and the browser clears it the moment the handler yields
 * at an `await`. The old loop resolved one item, awaited the recursive walk, and
 * by then the rest of the list was empty — so N dropped files produced 1 upload.
 *
 * The fix snapshots every item synchronously, before any await.
 */
describe('dropping MULTIPLE items', () => {
  /** A list that empties itself as soon as anything awaits, exactly like the
   *  browser's live DataTransferItemList. */
  function liveItemList(files) {
    let cleared = false;
    const items = files.map(name => ({
      webkitGetAsEntry: () => (cleared ? null : { isFile: true, isDirectory: false, name,
        file: (res) => res(new File(['x'], name)) }),
      getAsFile: () => (cleared ? null : new File(['x'], name)),
    }));
    // A getter-backed array whose contents vanish on the first microtask.
    const list = {
      length: items.length,
      [Symbol.iterator]: function* () {
        for (const it of items) {
          if (cleared) return;
          yield it;
        }
      },
    };
    Promise.resolve().then(() => { cleared = true; });
    return list;
  }

  it('uploads every dropped file, not just the first', async () => {
    const sent = [];
    globalThis.fetch = vi.fn(async (url, init) => {
      const u = String(url);
      if (u.includes('/upload-batch')) {
        const names = init.body.getAll('file').map(f => f.name);
        sent.push(...names);
        return { ok: true, status: 200, json: async () => ({ uploaded: names, failed: [] }) };
      }
      return { ok: true, status: 200, json: async () => ({}) };
    });
    const ops = useFileOps('p1', () => {});

    await ops.uploadDropped(liveItemList(['a.txt', 'b.txt', 'c.txt']), '');

    expect(sent.sort()).toEqual(['a.txt', 'b.txt', 'c.txt']);
  });
});

/**
 * Renaming a ROOT-LEVEL file created a folder instead.
 *
 * `from.lastIndexOf('/')` is -1 when the path has no slash, and `slice(0, -1)`
 * chopped the last character: renaming "rootfile.txt" produced the destination
 * "rootfile.tx/renamed.txt", so the move created a folder named "rootfile.tx"
 * and put the file inside it (reproduced live 2026-11-02).
 */
describe('renameTarget', () => {
  it('renames a root-level file in place, never into a folder', () => {
    expect(renameTarget('rootfile.txt', 'renamed.txt')).toBe('renamed.txt');
    expect(renameTarget('a.md', 'b.md')).toBe('b.md');
  });

  it('keeps the parent directory for nested paths', () => {
    expect(renameTarget('docs/a.txt', 'b.txt')).toBe('docs/b.txt');
    expect(renameTarget('a/b/c.txt', 'd.txt')).toBe('a/b/d.txt');
  });

  it('trims the new name', () => {
    expect(renameTarget('docs/a.txt', '  b.txt  ')).toBe('docs/b.txt');
  });

  it('never produces a destination containing the old file name as a folder', () => {
    for (const from of ['rootfile.txt', 'a.md', 'x']) {
      const to = renameTarget(from, 'new.txt');
      expect(to.startsWith(from.slice(0, -1) + '/')).toBe(false);
    }
  });
});
