// useAttachments.js — chat attachment staging (extracted from stores/chat.js).
// Attach ANY file the agent can read (images, CSV/PDF/docx/text/code…).
//
// Delivery: IMAGES inline as base64 (vision models need the pixels; capped at
// 8MB → ~10.7MB JSON). EVERYTHING ELSE uploads to project storage in the
// background and the send carries the /mnt/workspace path — the agent reads
// the file on demand via its tools (no token blowup, no 413s, no size cliff).
// `uploading` counts in-flight storage uploads; sendMessage awaits it so a
// send can't outrun its own attachments.
import { ref, reactive } from 'vue';

import { compressImage, blobToBase64 } from '../utils/compressImage.js';
import { importNativePaths, readExternalImageFile } from '../utils/api.js';

const NATIVE_IMAGE_RE = /\.(png|jpe?g|webp|gif)$/i;

export function useAttachments({ onError, scope } = {}) {
  const pendingFiles = ref([]);
  const uploading = ref(0);   // storage uploads in flight
  // TWO limits, because the two kinds of attachment cost the request DIFFERENT
  // things — one shared cap was wrong:
  //
  //   • IMAGES ride INLINE as base64 in the send body. They are the only thing
  //     that can 413, so they get the tight cap and the byte budget.
  //   • FILES upload to workspace storage and the send carries only a short
  //     text path note ("/mnt/workspace/chat-attachments/x.csv (x.csv)") — a few
  //     dozen bytes each. Ten was an arbitrary ceiling on something that costs
  //     the prompt nothing; a user attaching 20 CSVs was refused for no reason.
  //
  // 10 images is also the practical vision limit: past that, models lose track
  // of which image is which.
  const MAX_IMAGES = 10;
  const MAX_FILES = 30;   // path notes only — generous, still bounded
  /** IMAGE cap, applied to the ORIGINAL before compression. A vision model
   *  receives the image at ~1568px, so a larger upload is wasted bytes — but the
   *  cap must be generous enough for a legitimate phone photo (HEIC/JPEG ~4MB,
   *  PNG screenshots larger). Images are the only kind that ride INLINE, so this
   *  is really a ceiling on the send body. */
  const MAX_IMAGE_BYTES = 12 * 1024 * 1024;

  /** FILE cap — uploads to storage, costs the send body nothing, and is bounded
   *  server-side by Storage:MaxUploadBytes (512 MiB) plus the tenant quota.
   *
   *  This used to be the same 12 MB as images, which refused perfectly ordinary
   *  documents (a 40 MB deck, a 200 MB video) for no reason tied to the file
   *. The image
   *  cap's justification — inline base64 against a send body — does not apply
   *  to a file that is streamed to disk.
   *
   *  2 GiB matches the server transport ceiling (Storage:MaxUploadBytes). The
   *  real budget is the tenant QUOTA, which the server enforces per upload; this
   *  only prevents the browser from streaming something the server will refuse
   *  outright. */
  const MAX_FILE_BYTES = 2 * 1024 * 1024 * 1024;

  // TOTAL inline-image budget, enforced on the COMPRESSED bytes that will
  // actually go on the wire.
  //
  // Images ship inline as base64 (x1.33), so this budget is a hard ceiling on
  // the send body: 16MB raw → ~21.3MB base64, comfortably under Kestrel's 30MB
  // default with room for the text and JSON envelope.
  //
  // Measuring AFTER compression is what makes 10 images safe: a 6MB photo
  // becomes ~250-600KB at 1568px, so ten of them total ~3-8MB instead of 60MB.
  // The cap is still enforced dynamically because compressed size varies with
  // content (a noise/texture image can be 3-5x a photo at the same dimensions).
  const MAX_INLINE_IMAGE_BYTES = 16 * 1024 * 1024;

  // Scope is passed pre-encoded by the caller (chat.js attScope: 'project:<id>'
  // or 'user'). Guard the fallback: a missing/degenerate scope must NOT hit
  // the wire as 'project:' (empty project id = TenantFileService 400/empty
  // listing) — degrade to the user scope instead.
  const resolvedScope = () => {
    const s = scope?.value || '';
    return s && s !== 'project%3A' ? s : 'user';
  };

  // Track image decode promises so takeForSend can wait for them — an
  // immediate send after attaching a large image previously carried
  // data: null (the FileReader resolves AFTER the snapshot), and the send
  // dropped the image silently (no part at all in the wire payload).
  const imageDecodes = new Set();   // entry → Promise<void>

  /**
   * Bytes actually committed to the wire, per staged image.
   *
   * MUST be tracked separately from `entry.size`: while a batch is being
   * compressed, `entry.size` still holds the ORIGINAL size (6MB), so summing it
   * made every concurrent image see the others' pre-compression sizes and the
   * whole batch tripped the budget. The budget can only count bytes that are
   * already measured — an in-flight image has committed nothing yet.
   */
  const measuredImageBytes = new Map();   // entry -> compressed byte count

  // One image measured at a time — see the call site for why concurrency
  // breaks the budget. Failures do not poison the chain.
  let imageQueue = Promise.resolve();
  function enqueueImageJob(job) {
    const run = imageQueue.then(job, job);
    imageQueue = run.catch(() => {});
    return run;
  }

  /** Bytes committed so far by images that finished compressing. */
  const committedImageBytes = () =>
    [...measuredImageBytes.values()].reduce((n, b) => n + b, 0);

  function acceptFiles(fileList) {
    // Counted, not silently dropped: picking 12 files and having 2 vanish with
    // no message reads as a bug ("did it attach? did I miss?"). One message for
    // the whole overage, not one per file.
    const overCap = [];

    Array.from(fileList || []).forEach((file) => {
      // Count per KIND: images and stored files have separate ceilings.
      const isImg = (file.type || '').startsWith('image/');
      const cap = isImg ? MAX_IMAGES : MAX_FILES;
      const used = pendingFiles.value.filter((f) => (f.contentType || '').startsWith('image/') === isImg).length;
      if (used >= cap) { overCap.push({ kind: isImg ? 'image' : 'file', cap }); return; }
      // The cap depends on the KIND: images are inlined and bounded by the send
      // body; files are streamed to storage and bounded by the server.
      const limit = isImg ? MAX_IMAGE_BYTES : MAX_FILE_BYTES;
      if (file.size > limit) {
        const mb = Math.round(limit / 1024 / 1024);
        onError?.(`\u201c${file.name}\u201d is too large (max ${mb} MB per ${isImg ? 'image' : 'file'}).`);
        return;
      }
      const isImage = isImg;

      // Non-images upload to storage and cost the request body nothing, so they
      // skip the inline budget entirely.
      if (!isImage) {
        stageFile(file);
        return;
      }

      // Images are INLINE. Reserve the slot now (so MAX_FILES and the byte
      // budget see concurrent attachments), then compress and MEASURE — the
      // budget can only be enforced on the bytes that will really be sent.
      // A 6MB photo becomes ~250-600KB at 1568px; enforcing on the original
      // would refuse images that actually fit.
      // reactive(), not a plain object: the async decode writes entry.busy /
      // entry.data afterwards. A raw object pushed into ref([]) is stored as-is,
      // so those writes never notify Vue and the chip's spinner kept running
      // after the upload had finished. Reactive proxies the
      // object, so every later assignment re-renders the chip.
      const entry = reactive({
        filename: file.name || 'image-' + crypto.randomUUID().slice(0, 8) + '.jpg',
        contentType: file.type || 'application/octet-stream',
        size: file.size,        // updated to the compressed size once known
        data: null,             // filled by the compress+read below
        storagePath: null,
        uploadError: null,
        previewUrl: URL.createObjectURL(file),
        compressing: true,
        busy: true,     // spinner until the decode settles (see the chip)
      });
      pendingFiles.value.push(entry);

      // MEASURED SERIALLY, not concurrently.
      //
      // Compression is async, so ten images started at once all check the
      // budget before any of them has measured — every one sees the others'
      // placeholders, every one passes, and the batch blows the budget
      // (reproduced: 10 × 2MB compressed = 20MB against a 16MB cap, none
      // rejected). Serialising makes each check see the FINAL sizes of the
      // ones before it, which is the only way the total is actually bounded.
      //
      // It also avoids ten concurrent canvas downscales, which jank a phone.
      const decode = enqueueImageJob(async () => {
        try {
          const out = await compressImage(file);
          const bytes = out.blob.size;

          if (committedImageBytes() + bytes > MAX_INLINE_IMAGE_BYTES) {
            const mb = Math.round(MAX_INLINE_IMAGE_BYTES / 1024 / 1024);
            entry.uploadError = true;
            onError?.(`Images are limited to ${mb} MB total per message — \u201c${file.name}\u201d was not added. Send it in a second message.`);
            return;
          }

          entry.data = await blobToBase64(out.blob);
          entry.size = bytes;
          measuredImageBytes.set(entry, bytes);
          if (out.compressed) {
            entry.contentType = out.type;
            entry.filename = entry.filename.replace(/\.[^.]+$/, '') + '.jpg';
          }
        } catch {
          entry.uploadError = true;
          onError?.(`Could not read \u201c${entry.filename}\u201d — removed from the message.`);
        } finally {
          entry.compressing = false;
          entry.busy = false;
        }
      });
      imageDecodes.add(entry);
      void decode.then(() => imageDecodes.delete(entry));
    });

    if (overCap.length) {
      // One line per kind, so the number quoted matches the limit that applied.
      const images = overCap.filter((o) => o.kind === 'image').length;
      const files = overCap.filter((o) => o.kind === 'file').length;
      const bits = [];
      if (images) bits.push(`${images} image${images === 1 ? '' : 's'} (max ${MAX_IMAGES} per message)`);
      if (files) bits.push(`${files} file${files === 1 ? '' : 's'} (max ${MAX_FILES} per message)`);
      onError?.(`Not added: ${bits.join(' and ')}.`);
    }
  }

  /** Stage a NON-image: it uploads to storage and rides the send as a path. */
  function stageFile(file) {
    // reactive() for the same reason as stageImage: the upload settles later and
    // writes busy / storagePath / uploadError. A raw object inside ref([]) never
    // notifies Vue, so the chip's spinner outlived the upload.
    const entry = reactive({
      filename: file.name || ('file-' + crypto.randomUUID().slice(0, 8)),
      contentType: file.type || 'application/octet-stream',
      size: file.size,
      data: null,
      storagePath: null,
      uploadError: null,
      previewUrl: null,
      // `busy` drives the chip's spinner. It must be EXPLICIT: the chip cannot
      // infer "still working" from the absence of a storagePath, because an
      // image never gets one (it rides inline) and so showed a spinner forever.
      busy: true,
      // Scope the upload used, so a cancel can delete the stored blob.
      uploadScope: null,
    });
    pendingFiles.value.push(entry);
    // Background storage upload → path reference for the agent.
    uploading.value++;
    const dfd = new FormData();
    const dir = 'chat-attachments';
    dfd.append('path', dir);
    dfd.append('file', file);
    // Scope captured ONCE before the fetch: a project switch between the
    // upload and its listing previously put the bytes in project A and
    // queried project B — the match missed and the fallback path pointed
    // at a file that didn't exist in the sending chat's workspace.
    const uploadScope = resolvedScope();
    // Kept on the entry so a cancel can DELETE the blob it produced. Without it
    // the scope is unknown at removal time and the file is orphaned in storage.
    entry.uploadScope = uploadScope;
    fetch(`/api/storage/upload?scope=${uploadScope}`, { method: 'POST', body: dfd, credentials: 'include' })
      .then(async (r) => {
        if (!r.ok) {
          let msg = `HTTP ${r.status}`;
          try {
            const body = await r.json();
            msg = body?.error || body?.message || msg;
          } catch { /* body wasn't json */ }
          throw new Error(msg);
        }
        // Server may auto-suffix on collision; the stored file is what the
        // agent will read. Confirm via the listing (upload returns no path).
        // The entry's own upload path wins the name match: an existing
        // same-named file would otherwise bind the agent to STALE content.
        const list = await fetch(`/api/storage/list?path=${encodeURIComponent(dir)}&scope=${uploadScope}`, { credentials: 'include' }).then(x => x.json());
        const files = list.files || list.Files || [];
        const byUploadTime = files.filter(f => (f.name ?? f.Name) === entry.filename);
        const match = byUploadTime.length ? byUploadTime[byUploadTime.length - 1] : {};
        entry.storagePath = (match.path ?? match.Path) || (dir + '/' + entry.filename);
        // The Workspace panel caches its tree and only re-reads on this event.
        // Without it the uploaded file existed on the server but the panel kept
        // showing the pre-upload listing until a manual refresh (reported
        // 2026-10-29: "I added file to chat. But it appeared only when I
        // refreshed"). Same channel FilePreview / KnowledgeBase already use.
        // Guarded: a notify failure must never be mistaken for an UPLOAD
        // failure. This sits inside the upload's .then(), so a throw here
        // (no window in a worker/SSR, or a listener that throws) fell through
        // to .catch() and marked a perfectly good upload as failed.
        try {
          window.dispatchEvent(new CustomEvent('aj:workspace-changed', {
            detail: { type: 'upload', dir, name: entry.filename },
          }));
        } catch { /* notify is best-effort */ }
      })
      .catch((err) => {
        entry.uploadError = true;
        const reason = err?.message ? String(err.message).trim() : '';
        onError?.(
          reason
            ? `Upload failed for \u201c${entry.filename}\u201d: ${reason}`
            : `Upload failed for \u201c${entry.filename}\u201d — the message will send WITHOUT it; it stays attached so you can re-send or remove it.`,
        );
      })
      .finally(() => {
        entry.busy = false;
        uploading.value = Math.max(0, uploading.value - 1);
        // The user may have cancelled WHILE this upload was in flight: at that
        // moment storagePath was still null, so removePendingFile could not
        // delete anything. Now that the path is known, clean up the blob it
        // produced — deleteStoredBlob no-ops when the entry is still staged.
        void deleteStoredBlob(entry);
      });
  }

  /**
   * Stage native OS file/folder paths (from Tauri drag-and-drop or the native
   * file dialog).
   *
   *   • Images (.png/.jpg/.jpeg/.webp/.gif) read bounded bytes (≤ 12 MiB) via
   *     raw IPC and pass through `acceptFiles` so compression, thumbnailing,
   *     and the 16 MiB inline vision budget behave identically to web picks.
   *   • Everything else (videos, PDFs, archives, folders — up to 2 GiB/file)
   *     copies directly on disk in Rust into `chat-attachments/` with zero JS
   *     heap allocation.
   */
  async function acceptNativePaths(paths) {
    const list = Array.isArray(paths) ? paths.filter(p => typeof p === 'string' && p.trim()) : [];
    if (!list.length) return;
    const overCap = [];
    const imagePaths = [];
    const filePaths = [];

    for (const sourcePath of list) {
      if (NATIVE_IMAGE_RE.test(sourcePath)) {
        imagePaths.push(sourcePath);
      } else {
        filePaths.push(sourcePath);
      }
    }

    // 1. Native non-image files/folders: copy directly on disk into chat-attachments.
    const dir = 'chat-attachments';
    for (const sourcePath of filePaths) {
      const used = pendingFiles.value.filter(f => !(f.contentType || '').startsWith('image/')).length;
      if (used >= MAX_FILES) {
        overCap.push({ kind: 'file', cap: MAX_FILES });
        continue;
      }
      const filename = sourcePath.split(/[\\/]/).pop() || ('file-' + crypto.randomUUID().slice(0, 8));
      const uploadScope = resolvedScope();
      const entry = reactive({
        filename,
        contentType: 'application/octet-stream',
        size: 0,
        data: null,
        storagePath: null,
        uploadError: null,
        previewUrl: null,
        busy: true,
        uploadScope,
      });
      pendingFiles.value.push(entry);
      uploading.value++;
      importNativePaths([sourcePath], dir)
        .then(({ entries }) => {
          const imported = entries[0];
          if (!imported?.path) throw new Error('File import returned no destination path.');
          entry.storagePath = imported.path;
          entry.filename = imported.name || entry.filename;
          entry.size = imported.size || 0;
          try {
            window.dispatchEvent(new CustomEvent('aj:workspace-changed', {
              detail: { type: 'upload', dir, name: entry.filename },
            }));
          } catch { /* notify is best-effort */ }
        })
        .catch((err) => {
          entry.uploadError = true;
          const reason = err?.message ? String(err.message).trim() : '';
          onError?.(
            reason
              ? `Upload failed for \u201c${entry.filename}\u201d: ${reason}`
              : `Upload failed for \u201c${entry.filename}\u201d — the message will send WITHOUT it; it stays attached so you can re-send or remove it.`,
          );
        })
        .finally(() => {
          entry.busy = false;
          uploading.value = Math.max(0, uploading.value - 1);
          void deleteStoredBlob(entry);
        });
    }

    // 2. Native images: read raw bytes (≤ 12 MiB) and delegate to acceptFiles
    //    so compression and the inline vision budget stay in one place.
    const imageFiles = [];
    let projectedImages = pendingFiles.value.filter(f => (f.contentType || '').startsWith('image/')).length;
    for (const sourcePath of imagePaths) {
      if (projectedImages >= MAX_IMAGES) {
        overCap.push({ kind: 'image', cap: MAX_IMAGES });
        continue;
      }
      projectedImages++;
      try {
        imageFiles.push(await readExternalImageFile(sourcePath));
      } catch (err) {
        projectedImages--;
        const name = sourcePath.split(/[\\/]/).pop() || sourcePath;
        const reason = err?.message ? String(err.message).trim() : 'could not read image';
        onError?.(`Could not attach \u201c${name}\u201d: ${reason}`);
      }
    }
    if (imageFiles.length) acceptFiles(imageFiles);

    if (overCap.length) {
      const images = overCap.filter((o) => o.kind === 'image').length;
      const files = overCap.filter((o) => o.kind === 'file').length;
      const bits = [];
      if (images) bits.push(`${images} image${images === 1 ? '' : 's'} (max ${MAX_IMAGES} per message)`);
      if (files) bits.push(`${files} file${files === 1 ? '' : 's'} (max ${MAX_FILES} per message)`);
      onError?.(`Not added: ${bits.join(' and ')}.`);
    }
  }

  /**
   * Drop a staged file. If its upload already landed, DELETE the stored blob
   * too — otherwise cancelling leaves an orphan in chat-attachments that the
   * user never sent and cannot see, and it counts against their storage quota.
   *
   * Fire-and-forget on purpose: removal must feel instant, and a failed delete
   * leaves exactly the pre-fix state (an orphan), so there is nothing to roll
   * back or report.
   */
  function removePendingFile(f) {
    if (f.previewUrl) URL.revokeObjectURL(f.previewUrl);
    measuredImageBytes.delete(f);
    pendingFiles.value = pendingFiles.value.filter(x => x !== f);
    void deleteStoredBlob(f);
  }

  /**
   * DELETE the entry's uploaded blob when it is no longer staged. Covers both
   * cancel paths: an entry removed AFTER its upload landed (has storagePath),
   * and one removed WHILE uploading — the .finally() calls this after the
   * upload settles, by which point the entry is gone from pendingFiles.
   *
   * SCOPE ENCODING: uploadScope is ALREADY percent-encoded ("project%3A<id>"),
   * which is the form the upload URL uses. Building the query with
   * URLSearchParams encoded the '%' again to '%25', so the API received
   * "project%3A<id>" as the token, rejected the scope and answered 400 — the
   * file was never deleted (found live). Path is encoded; scope passes through.
   */
  async function deleteStoredBlob(f) {
    if (!f || !f.storagePath || !f.uploadScope) return;
    // Still staged → the user kept it. Never delete an attachment in the message.
    if (pendingFiles.value.includes(f)) return;
    try {
      const url = '/api/storage/file?path=' + encodeURIComponent(f.storagePath)
                + '&scope=' + f.uploadScope;
      const r = await fetch(url, { method: 'DELETE', credentials: 'include' });
      if (!r.ok) {
        // Surface a failure: a 4xx here means the blob outlives the cancel and
        // keeps counting against the tenant's quota, which is invisible otherwise.
        console.warn('[attachments] delete failed', f.storagePath, r.status);
        return;
      }
      // The Workspace panel caches its tree and only re-reads on this event.
      // Without it the blob was gone server-side but the panel kept listing the
      // cancelled file until a manual refresh (reported after the delete fix:
      // "shows old file still when I cancel, after refresh it's gone").
      // Upload already dispatches this; delete did not.
      try {
        window.dispatchEvent(new CustomEvent('aj:workspace-changed', {
          detail: { type: 'delete', name: f.filename },
        }));
      } catch { /* notify is best-effort */ }
    } catch (e) {
      console.warn('[attachments] delete failed', f.storagePath, e);
    }
  }

  async function takeForSend() {
    // Bounded wait: a hung upload fetch must not block every send forever.
    // 20s (well past any real upload of the size limits); after that we
    // proceed — the still-uploading file rides the NEXT send, not this one.
    let waitedMs = 0;
    while (uploading.value > 0 && waitedMs < 20000) {
      await new Promise(r => setTimeout(r, 120));
      waitedMs += 120;
    }
    // Images: await compress+decode (bounded the same way) so the snapshot
    // carries base64 data instead of null. Compression adds real CPU time per
    // image (canvas downscale + JPEG encode), so the bound scales with the
    // number of images still in flight rather than being a flat 5s.
    waitedMs = 0;
    const imageBudgetMs = Math.min(30000, 3000 + imageDecodes.size * 3000);
    while (imageDecodes.size > 0 && waitedMs < imageBudgetMs) {
      await new Promise(r => setTimeout(r, 100));
      waitedMs += 100;
    }
    // Filter AFTER decode waits: a failed read is uploadError now.
    const attachments = pendingFiles.value.filter(f => !f.uploadError);
    const failed = pendingFiles.value.filter(f => f.uploadError);
    for (const f of pendingFiles.value) if (f.previewUrl && !f.uploadError) URL.revokeObjectURL(f.previewUrl);
    // Sent entries leave the queue; their measured bytes go with them.
    for (const f of attachments) measuredImageBytes.delete(f);
    pendingFiles.value = failed;
    return attachments;
  }

  // Chat switch/new chat: staged drafts die with the chat. In-flight upload
  // counters are RELEASED (a hung fetch previously left uploading > 0
  // forever and burned the next chat's full 20s bounded wait on its first
  // send); the orphaned entry is filtered out on its finally.
  //
  // Any blob already in storage is DELETED: these files were staged for a
  // message that will never exist, so leaving them orphaned in
  // chat-attachments would burn the user's quota for nothing.
  function discardAll() {
    // Snapshot, then CLEAR first: deleteStoredBlob refuses to delete an entry
    // that is still staged (that guard is what protects a kept attachment), so
    // the list must no longer contain these before the deletes are issued.
    const dropped = [...pendingFiles.value];
    for (const f of dropped) if (f.previewUrl) URL.revokeObjectURL(f.previewUrl);
    pendingFiles.value = [];
    uploading.value = 0;
    imageDecodes.clear();
    measuredImageBytes.clear();
    for (const f of dropped) void deleteStoredBlob(f);
  }

  return { pendingFiles, uploading, acceptFiles, acceptNativePaths, removePendingFile, takeForSend, discardAll };
}
