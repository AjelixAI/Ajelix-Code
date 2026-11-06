// useFileOps.js — ONE composable owning every workspace file operation.
// All calls hit /api/storage/* (BFF → Cloud API TenantFileService) with the
// project scope derived LIVE from projectId (ref-aware). Lifecycle handled by the caller
// (FilePanel): every op resolves via refresh callback.
//
// Server ops (verified against StorageEndpoints.cs):
//   GET    /list?path&scope          POST /move   {from,to}
//   POST   /upload (multipart)      POST /copy   {from,to} (auto-suffixes)
//   DELETE /file?path               POST /folder {name}
//   GET    /download?path           DELETE /folder?path
//   GET    /folder-zip?path         (streams <folder>.zip)
//   POST   /transfer {fromScope,from,toScope,to,mode}  (cross-scope move|copy)
// Client-side renames are MoveAsync via /move (rename = same-dir move).
import { ref, computed } from 'vue';

/**
 * Resolve where ONE picked file should land, given the open folder and the
 * file's `webkitRelativePath`.
 *
 * A folder pick (or a directory drop) hands us files carrying their path
 * RELATIVE TO THE PICKED ROOT — "sub/deeper/x.txt". The upload endpoint takes a
 * directory plus a bare filename, so that relative path has to be split into
 * (target directory, filename), and the intermediate directories created first.
 *
 * Extracted from the upload loop purely so it is testable: this is the logic
 * that decides whether a dropped folder keeps its shape or collapses into a
 * flat pile of files at the destination (which is what happened before —
 * reported 2026-10-28).
 *
 * @param {string} dir              the open folder, e.g. "clients" ("" = root)
 * @param {string} relativePath     file.webkitRelativePath, e.g. "sub/a.txt"
 * @returns {{ targetDir: string, name: string, subDir: string }}
 *          `subDir` is the NEW directories to create ("" when none);
 *          `targetDir` is where the upload POST should send the file.
 */
export function resolveUploadTarget(dir, relativePath) {
  const root = (dir || '').replace(/^\/+|\/+$/g, '');
  // Browsers use '/' but a drop from some platforms can carry '\'.
  const rel = (relativePath || '').replace(/\\/g, '/').replace(/^\/+/, '');
  const parts = rel.split('/').filter(Boolean);
  // No relative path (a plain multi-file pick) → the file lands in `dir`.
  if (parts.length <= 1) {
    return { targetDir: root, name: parts[0] || '', subDir: '' };
  }
  const name = parts[parts.length - 1];
  const subDir = parts.slice(0, -1).join('/');
  return { targetDir: root ? `${root}/${subDir}` : subDir, name, subDir };
}

/**
 * Keep every batch request under the server's request-body cap.
 *
 * The API and the BFF both raise Kestrel's default 30 MB to
 * `Storage:MaxUploadBytes` (2 GiB unless configured). Chunking stays well under
 * that rather than at it: a request near the cap is the one most likely to hit a
 * proxy timeout, and several files in flight in parallel is friendlier than one
 * enormous body. A file that alone exceeds the budget still gets its own
 * request — never silently dropped.
 *
 * This is a TRANSPORT split, not a product limit: a single file is bounded by
 * the server (and ultimately the tenant quota), not by this number.
 */
export const MAX_BATCH_BYTES = 256 * 1024 * 1024;   // 256 MB per request

/**
 * Destination path for a same-parent rename.
 *
 * lastIndexOf('/') is -1 for a ROOT-LEVEL file, and `slice(0, -1)` then chopped
 * the final character, producing "file.tx/newName" — so renaming a root file
 * created a FOLDER named after the old file and moved it inside (reported
 * 2026-11-02). Handle the no-slash case explicitly.
 */
export function renameTarget(from, newName) {
  const slash = from.lastIndexOf('/');
  const dir = slash < 0 ? '' : from.slice(0, slash);
  return (dir ? dir + '/' : '') + newName.trim();
}

/** Split a plan into chunks whose summed file size stays under `budget`. */
export function chunkByBytes(plan, budget = MAX_BATCH_BYTES) {
  const out = [];
  let cur = [];
  let bytes = 0;
  for (const p of plan) {
    const size = p.file?.size || 0;
    // A file bigger than the whole budget gets its own request: splitting is
    // impossible, and refusing it here would lose a file the user can send.
    if (cur.length && bytes + size > budget) {
      out.push(cur);
      cur = [];
      bytes = 0;
    }
    cur.push(p);
    bytes += size;
  }
  if (cur.length) out.push(cur);
  return out;
}

export function useFileOps(projectId, onChanged) {
  // projectId may be a ref/computed (FilePanel passes one) or a plain string —
  // normalize once, then derive the scope LIVE so a project switch mid-session
  // is picked up by the next op. Fixes: 'project:[object Object]' on every op
  // + stale captures from the construction-time snapshot.
  const pid = computed(() => (projectId && typeof projectId === 'object' && 'value' in projectId) ? projectId.value : projectId);
  const scope = computed(() => encodeURIComponent('project:' + (pid.value ?? '')));
  const busy = ref(0);                     // > 0 = an op is in flight

  // `patch` describes the tree mutation for the panel's local updater —
  // ops NEVER trigger a full-tree reload anymore. The panel still reconciles
  // touched dirs against server truth in the background.
  async function call(path, init, patch) {
    busy.value++;
    try {
      // JSON bodies MUST declare Content-Type — ASP.NET model binding 415s a
      // text/plain POST body. Multipart uploads pass FormData (browser sets
      // the boundary header); don't override it.
      const isFormData = init?.body instanceof FormData;
      const headers = isFormData ? undefined : { 'Content-Type': 'application/json' };
      const r = await fetch(path, { credentials: 'include', headers, ...init });
      if (!r.ok) {
        let msg = `HTTP ${r.status}`;
        try { msg = (await r.json()).error || msg; } catch { /* body wasn't json */ }
        throw new Error(msg);
      }
      // No patch → skip the callback entirely. FilePanel's patchTree
      // destructures its argument, so anything nullish throws.
      //
      // The guard must be `patch` (nullish), NOT `patch !== undefined`: the
      // folder-drop walker and the folder-chain creator both pass `null`, which
      // sailed through the old check and threw
      //   TypeError: Cannot destructure property 'type' of 'object null'
      // The throw escaped into the drop handler's catch and surfaced as
      // "Operation failed" on EVERY folder drag-and-drop, before any file was
      // sent. Reported 2026-10-29.
      if (patch) onChanged?.(patch);
      return r;
    } finally {
      busy.value = Math.max(0, busy.value - 1);
    }
  }
  const parentOf = (p) => { const i = p.lastIndexOf('/'); return i < 0 ? '' : p.slice(0, i); };
  const baseOf = (p) => { const i = p.lastIndexOf('/'); return i < 0 ? p : p.slice(i + 1); };

  const q = (path = '') => `?path=${encodeURIComponent(path)}`;

  // ── operations ──
  const list = (path = '') => fetch(`/api/storage/list${q(path)}&scope=${scope.value}`, { credentials: 'include' }).then(r => r.ok ? r.json() : Promise.reject(new Error('list failed')));
  const download = (path) => window.open(`/api/storage/download?path=${encodeURIComponent(path)}&scope=${scope.value}`, '_blank');
  const downloadFolderZip = (path = '') => window.open(`/api/storage/folder-zip?path=${encodeURIComponent(path)}&scope=${scope.value}`, '_blank');
  /**
   * Upload progress, for the panel's transfer bar.
   *
   * The user could not tell whether anything was happening: the old code showed
   * a busy hairline at most, and a 40-file folder looked frozen for a minute.
   * Reported 2026-10-29: "There is absolutely no response that files are
   * uploading. We cant leave user guessing."
   *
   * `total`/`done` are FILE counts (what the user counted); `bytesSent`/`bytesTotal`
   * drive the bar. Both matter: a folder of 3 videos is 3 files but 2 GB, so a
   * file-count-only bar sits at 0% for a minute and reads as stuck.
   */
  const progress = ref(null);   // { total, done, bytesSent, bytesTotal, label } | null

  const clearProgress = () => { progress.value = null; };

  /**
   * Create the folder chain implied by a set of files' `webkitRelativePath`s,
   * emitting a tree patch per folder.
   *
   * The BATCH endpoint creates these directories server-side, but it returns
   * only the file paths — so without this the client's tree has files with no
   * folder rows to hold them, and the new root is never expanded. That is the
   * "I dropped a folder and nothing appeared until I refreshed" report
   * (2026-11-01). Both entry points (picker and drop) must call this.
   */
  const ensureFolders = async (files, dir = '') => {
    const seen = new Set();
    for (const f of files) {
      const rel = (f.webkitRelativePath || '').replace(/\\/g, '/');
      const parts = rel.split('/').filter(Boolean);
      // Every ancestor directory of this file, shallowest first.
      for (let i = 1; i < parts.length; i++) {
        const sub = parts.slice(0, i).join('/');
        const full = dir ? `${dir}/${sub}` : sub;
        if (seen.has(full)) continue;
        seen.add(full);
        try {
          await call(`/api/storage/folder?scope=${scope.value}`,
            { method: 'POST', body: JSON.stringify({ path: full }) },
            { type: 'create', dir: parentOf(full), to: full, entry: { name: baseOf(full) } });
        } catch { /* already exists — the upload will report real failures */ }
      }
    }
    return [...seen];
  };

  /**
   * Upload files into `dir` — ONE request for the whole batch.
   *
   * WHY BATCHED: /upload costs two full-tree operations per file server-side (a
   * tenant-wide `du` for the quota, plus a git commit for project scope). A
   * 60-file folder paid 60 `du` walks and 60 commits; that, not bandwidth, was
   * the slowness. /upload-batch checks quota once against the summed size and
   * commits once.
   *
   * WHY NOT A ZIP: a single multipart body is already one stream. Zipping would
   * add CPU on both ends, hide per-file progress behind one opaque blob, and
   * save nothing — these files are already the transport unit. The server
   * "unpacks" by writing each part to its own path.
   *
   * `webkitRelativePath` is honoured per file (folder pick / directory drop), so
   * the tree keeps its shape.
   *
   * Falls back to per-file /upload when the batch is rejected for a reason the
   * batch endpoint cannot express (an older API that has no /upload-batch), so a
   * client/server version skew degrades to "slow but working".
   */
  const uploadFiles = async (files, dir = '') => {
    const list = [...files];
    if (!list.length) return { uploaded: [], failed: [] };

    // Resolve every destination up front: the batch needs the full picture
    // (dirs to declare, per-file target dirs) before the first byte is sent.
    const plan = list.map(f => ({ file: f, ...resolveUploadTarget(dir, f.webkitRelativePath) }));
    const dirs = [...new Set(plan.map(p => p.targetDir).filter(Boolean))];
    const bytesTotal = plan.reduce((n, p) => n + (p.file.size || 0), 0);

    busy.value++;
    progress.value = { total: list.length, done: 0, bytesSent: 0, bytesTotal, label: list.length === 1 ? list[0].name : `${list.length} files` };
    try {
      // Folders FIRST, so the tree has rows to receive the file patches below.
      await ensureFolders(list, dir);
      const dfd = new FormData();
      dfd.append('path', dir || '');
      for (const d of dirs) dfd.append('dirs', d);
      for (const p of plan) {
        dfd.append('file', p.file);
        dfd.append('filePath', p.targetDir);
      }

      // CHUNKED by size. The API has no explicit Kestrel/FormOptions override,
      // so the default 30 MB request-body cap applies. Sending 30 files of up
      // to 12 MB each as ONE body was up to 360 MB — the batch died with 413
      // ("error" with no detail, which surfaced as a bare failure) on any
      // multi-file pick of real documents. Chunking keeps the per-REQUEST cost
      // (one du + one commit) low while never exceeding the cap.
      const chunks = chunkByBytes(plan, MAX_BATCH_BYTES);
      const uploaded = [];
      const failed = [];
      for (const chunk of chunks) {
        const dfd = new FormData();
        dfd.append('path', dir || '');
        for (const d of [...new Set(chunk.map(p => p.targetDir).filter(Boolean))]) dfd.append('dirs', d);
        for (const p of chunk) {
          dfd.append('file', p.file);
          dfd.append('filePath', p.targetDir);
        }

        const r = await fetch(`/api/storage/upload-batch?scope=${scope.value}`, {
          method: 'POST', body: dfd, credentials: 'include',
        });

        if (!r.ok) {
          // 404/405 = the API predates /upload-batch. Degrade rather than fail.
          if (r.status === 404 || r.status === 405) return await uploadFilesSequential(plan, dir);
          let msg = `HTTP ${r.status}`;
          try { msg = (await r.json()).error || msg; } catch { /* not json */ }
          throw new Error(msg);
        }

        const body = await r.json().catch(() => ({}));
        const ok = Array.isArray(body.uploaded) ? body.uploaded : [];
        if (Array.isArray(body.failed)) failed.push(...body.failed);

        // One patch per landed file so the tree fills in as each chunk completes.
        for (const p of ok) {
          const slash = p.lastIndexOf('/');
          const d2 = slash >= 0 ? p.slice(0, slash) : '';
          const name = slash >= 0 ? p.slice(slash + 1) : p;
          onChanged?.({ type: 'upload', dir: d2, entry: { kind: 'file', name, path: p, size: 0 } });
          uploaded.push(p);
        }
        progress.value = progress.value
          ? { ...progress.value, done: uploaded.length, bytesSent: Math.min(bytesTotal, (progress.value.bytesSent || 0) + chunk.reduce((n, p) => n + (p.file.size || 0), 0)) }
          : progress.value;
      }

      if (failed.length) {
        // Include the server's REASON. It used to be dropped, so a partial
        // failure read "Upload failed: <name>" with no cause — and because the
        // throw happened after the successful parts had already patched the
        // tree, the user saw files appear AND an error (reported 2026-11-01).
        const detail = failed
          .map(f => (f.error ? `${f.name} (${f.error})` : f.name))
          .join(', ');
        const err = new Error(
          failed.length === 1
            ? `1 file could not be uploaded: ${detail}`
            : `${failed.length} files could not be uploaded: ${detail}`);
        // Partial success is NOT failure: name how many DID land, so the user
        // is not left thinking the whole upload was lost.
        if (uploaded.length) err.partial = { uploaded: uploaded.length, failed: failed.length };
        throw err;
      }
      return { uploaded, failed };
    } finally {
      busy.value = Math.max(0, busy.value - 1);
      // Leave the bar up briefly so a fast batch is still visibly "done" rather
      // than flashing; the panel clears it on the next transfer.
      setTimeout(clearProgress, 900);
    }
  };

  /** Pre-batch fallback: the old one-request-per-file loop. */
  async function uploadFilesSequential(plan, dir) {
    const errors = [];
    for (const p of plan) {
      const dfd = new FormData();
      dfd.append('path', p.targetDir);
      dfd.append('file', p.file);
      try {
        const r = await fetch(`/api/storage/upload?scope=${scope.value}`, { method: 'POST', body: dfd, credentials: 'include' });
        if (!r.ok) errors.push(p.file.name);
        else onChanged?.({ type: 'upload', dir: p.targetDir, entry: { kind: 'file', name: p.file.name, path: p.targetDir ? `${p.targetDir}/${p.file.name}` : p.file.name, size: p.file.size } });
      } catch { errors.push(p.file.name); }
      progress.value = progress.value
        ? { ...progress.value, done: (progress.value.done || 0) + 1, bytesSent: (progress.value.bytesSent || 0) + (p.file.size || 0) }
        : progress.value;
    }
    if (errors.length) throw new Error(`Upload failed: ${errors.join(', ')}`);
    return { uploaded: plan.map(p => p.targetDir ? `${p.targetDir}/${p.file.name}` : p.file.name), failed: [] };
  }

  const deleteFile = (path) => call(`/api/storage/file${q(path)}&scope=${scope.value}`, { method: 'DELETE' }, { type: 'delete', from: path, entry: { kind: 'file' } });
  const deleteFolder = (path) => call(`/api/storage/folder${q(path)}&scope=${scope.value}`, { method: 'DELETE' }, { type: 'delete', from: path, entry: { kind: 'folder' } });
  const createFolder = (name, dir = '') => {
    const path = dir ? `${dir}/${name}` : name;
    return call(`/api/storage/folder?scope=${scope.value}`, { method: 'POST', body: JSON.stringify({ name, path: dir }) }, { type: 'create', dir, to: path, entry: { name } });
  };
  const rename = async (from, newName) => {
    const to = renameTarget(from, newName);
    await call('/api/storage/move?scope=' + scope.value, { method: 'POST', body: JSON.stringify({ from, to }) }, { type: 'rename', from, to });
    return to;
  };
  const move = (from, to, kind = 'file') =>
    call('/api/storage/move?scope=' + scope.value, { method: 'POST', body: JSON.stringify({ from, to }) }, { type: 'move', from, to, entry: { kind } });
  // Copy a row onto itself → server auto-suffixes "name (1)" INSIDE the
  // same dir. With `dir` given (context-menu "Paste here"), copy to that
  // dir keeping the name (server still auto-suffixes on collision).
  /**
   * Move or copy BETWEEN scopes (My files ↔ workspace ↔ project).
   *
   * /move and /copy take ONE scope and apply it to both ends, so they cannot
   * cross a scope boundary at all. This names both ends; the server checks read
   * on the source and write on the destination, and charges quota only for a
   * COPY (a move changes no bytes tenant-wide).
   *
   * @param from      path relative to `fromScope`
   * @param to        path relative to `toScope`
   * @param toScope   scope token, e.g. 'user', 'workspace:{id}', 'project:{id}'
   * @param mode      'move' | 'copy'
   */
  const transfer = async (from, to, toScope, mode = 'move', fromScope = null) => {
    // `fromScope` is explicit because the caller may not own the scope this
    // composable was built for — the transfer dialog is opened from a panel
    // bound to one project but must name both ends. Defaulting to the bound
    // scope keeps the common case short.
    const body = {
      fromScope: fromScope || decodeURIComponent(scope.value),
      from, toScope, to, mode,
    };
    const r = await call('/api/storage/transfer', { method: 'POST', body: JSON.stringify(body) },
      { type: mode, from, to });
    const j = await r.json();
    return j.path || to;
  };

  const duplicate = async (path, dir = '') => {
    const nm = path.slice(path.lastIndexOf('/') + 1);
    const to = dir ? (dir + '/' + nm) : path;
    const r = await call('/api/storage/copy?scope=' + scope.value, { method: 'POST', body: JSON.stringify({ from: path, to }) }, { type: 'copy', from: path, to, entry: { kind: 'file' } });
    const j = await r.json();
    return j.path || to;
  };
  /**
   * External drop: files AND directories. Directories are walked via
   * webkitGetAsEntry so relative structure is preserved (B2C parity:
   * handleDroppedItems → uploadDroppedFilesToFolder).
   */
  /**
   * Drag-and-drop: collect the dropped tree into ONE flat file list, then hand
   * it to uploadFiles — so a drop costs one request, exactly like a pick.
   *
   * The old walker POSTed /api/storage/folder per directory and uploaded file by
   * file. That made drops both slow and fragile (and it passed a `null` patch
   * into a guard that only skipped `undefined`, which threw "Operation failed"
   * before anything was sent).
   *
   * Relative paths are stamped onto each File the same way a folder pick's
   * `webkitRelativePath` works, so uploadFiles needs no special case for drops.
   */
  async function uploadDropped(items, targetDir = '') {
    const files = [];
    const dirs = [];

    // SNAPSHOT FIRST, AWAIT AFTER.
    //
    // `dataTransfer.items` is a LIVE DataTransferItemList: it is only readable
    // while the drop handler is still running, and the browser clears it as soon
    // as the handler yields. Iterating it with an `await` inside the loop meant
    // the first item was collected and every subsequent one had already
    // vanished — dropping 5 files uploaded 1 (reported 2026-11-01).
    //
    // Resolve every item to its entry (or file) synchronously here, then walk
    // the snapshot asynchronously below.
    const roots = [];
    for (const item of items) {
      const entry = item.webkitGetAsEntry?.();
      if (entry) { roots.push({ entry }); continue; }
      const f = item.getAsFile?.();
      if (f) roots.push({ file: f });
    }

    for (const root of roots) {
      if (root.file) { files.push(root.file); continue; }
      await collect(root.entry, '');
    }

    async function collect(entry, prefix) {
      if (entry.isFile) {
        const file = await new Promise((res, rej) => entry.file(res, rej));
        const rel = prefix ? `${prefix}/${file.name}` : file.name;
        // A plain File has no webkitRelativePath; define it so the shared
        // resolver sees the same shape a folder pick produces.
        try { Object.defineProperty(file, 'webkitRelativePath', { value: rel, configurable: true }); }
        catch { /* non-configurable host object — resolver falls back to flat */ }
        files.push(file);
        return;
      }
      if (entry.isDirectory) {
        const sub = prefix ? `${prefix}/${entry.name}` : entry.name;
        // Record the directory even if it turns out EMPTY — a file-only walk
        // would silently drop empty folders from a dropped tree.
        dirs.push(targetDir ? `${targetDir}/${sub}` : sub);
        const children = await readAll(entry.createReader());
        for (const child of children) await collect(child, sub);
      }
    }

    function readAll(reader) {
      return new Promise((res) => {
        const acc = [];
        const readBatch = () => reader.readEntries(
          (batch) => { if (!batch.length) { res(acc); return; } acc.push(...batch); readBatch(); },
          () => res(acc),
        );
        readBatch();
      });
    }

    // Create the directory chain AND tell the panel about it.
    //
    // This used to pass a `null` patch, so the tree never learned about the
    // folders: the files landed (each file emits its own patch) but there was no
    // folder row to hold them, and the dropped root was never expanded — the
    // upload looked like it did nothing until a manual refresh (reported
    // 2026-11-01). The batch endpoint creates directories server-side too, so
    // this patch is the ONLY thing that puts them in the client's tree.
    const createDir = async (d) => {
      try {
        await call(`/api/storage/folder?scope=${scope.value}`,
          { method: 'POST', body: JSON.stringify({ path: d }) },
          { type: 'create', dir: parentOf(d), to: d, entry: { name: baseOf(d) } });
      } catch { /* already exists / concurrent create — the upload will report real failures */ }
    };

    if (!files.length) {
      for (const d of dirs) await createDir(d);
      return { uploaded: [], failed: [] };
    }

    const result = await uploadFiles(files, targetDir);

    // Empty folders the batch had no file to imply.
    for (const d of dirs) {
      const relToTarget = targetDir ? d.slice(targetDir.length + 1) : d;
      const hasFile = files.some(f => (f.webkitRelativePath || '').startsWith(relToTarget + '/'));
      if (!hasFile) await createDir(d);
    }
    return result;
  }

    return {
    busy,                                  // ref<number> — panel shows a top sync bar when > 0
    progress, clearProgress,
    ensureFolders,
    list, download, downloadFolderZip, uploadFiles, uploadDropped,
    deleteFile, deleteFolder, createFolder, rename, move, duplicate, transfer,
  };
}
