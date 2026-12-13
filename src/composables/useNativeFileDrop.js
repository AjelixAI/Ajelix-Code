// Native Tauri v2 OS drag-and-drop bridge.
//
// Tauri v2 enables native drag-drop interception by default (`dragDropEnabled: true`),
// which hands full on-disk paths via `getCurrentWebview().onDragDropEvent(...)`
// instead of HTML5 DOM drop events. Using this event lets files and folders of
// any size (e.g. 260 MB+ videos) be imported directly on disk in Rust without
// reading them into JS memory, while leaving internal HTML5 drag-to-move inside
// FilePanel completely untouched.
import { reactive, onMounted, onBeforeUnmount } from 'vue';
import { isDesktopNative } from '../utils/api.js';

/**
 * Shared reactive hover state for native OS drags so FilePanel and ChatComposer
 * can highlight their active drop target without prop drilling.
 */
export const nativeDragState = reactive({
  active: false,
  /** @type {'workspace' | 'composer' | null} */
  zone: null,
  /** Target folder path inside workspace when hovering a folder row, '' for root, null otherwise. */
  folderPath: null,
});

export function resetNativeDragState() {
  nativeDragState.active = false;
  nativeDragState.zone = null;
  nativeDragState.folderPath = null;
}

/**
 * Hit-test a Tauri PhysicalPosition against DOM drop zones.
 * Exported pure-ish helper (accepts doc/win) so unit tests can verify DPI scaling
 * and target precedence without a Tauri runtime.
 */
export function hitTestDropTarget(position, doc = document, win = window) {
  if (!position || typeof position.x !== 'number' || typeof position.y !== 'number') {
    return { zone: null, folderPath: null };
  }
  if (!doc?.elementsFromPoint) return { zone: null, folderPath: null };

  const dpr = (win?.devicePixelRatio && win.devicePixelRatio > 0) ? win.devicePixelRatio : 1;
  const x = position.x / dpr;
  const y = position.y / dpr;

  const elements = doc.elementsFromPoint(x, y) || [];
  for (const el of elements) {
    const folderEl = el?.closest?.('[data-drop-folder]');
    if (folderEl) {
      return {
        zone: 'workspace',
        folderPath: folderEl.getAttribute('data-drop-folder') || '',
      };
    }
    if (el?.closest?.('[data-drop-zone="workspace"]')) {
      return { zone: 'workspace', folderPath: '' };
    }
  }
  for (const el of elements) {
    if (el?.closest?.('[data-drop-zone="composer"]') || el?.closest?.('.ws-main')) {
      return { zone: 'composer', folderPath: null };
    }
  }
  return { zone: null, folderPath: null };
}

/**
 * Route a single Tauri DragDropEvent payload to state updates and drop callbacks.
 * Exported for unit testing.
 */
export async function handleNativeDragDropEvent(payload, { onWorkspaceDrop, onComposerDrop, doc, win } = {}) {
  if (!payload || typeof payload !== 'object') return;
  const type = payload.type;

  if (type === 'enter' || type === 'over') {
    const hit = hitTestDropTarget(payload.position, doc, win);
    nativeDragState.active = true;
    nativeDragState.zone = hit.zone;
    nativeDragState.folderPath = hit.folderPath;
    return;
  }

  if (type === 'leave') {
    resetNativeDragState();
    return;
  }

  if (type === 'drop') {
    const hit = hitTestDropTarget(payload.position, doc, win);
    const paths = Array.isArray(payload.paths) ? payload.paths.filter(Boolean) : [];
    resetNativeDragState();
    if (!paths.length) return;
    if (hit.zone === 'workspace') {
      await onWorkspaceDrop?.(paths, hit.folderPath || '');
    } else if (hit.zone === 'composer') {
      await onComposerDrop?.(paths);
    }
  }
}

/**
 * Subscribe to native OS file drag-and-drop events for the lifetime of the host
 * component (Chat.vue). Safe no-op in browser/test environments without Tauri.
 */
export function useNativeFileDrop({ onWorkspaceDrop, onComposerDrop } = {}) {
  let unlisten = null;
  let disposed = false;

  onMounted(async () => {
    if (!isDesktopNative()) return;
    try {
      const { getCurrentWebview } = await import('@tauri-apps/api/webview');
      const stop = await getCurrentWebview().onDragDropEvent((event) => {
        void handleNativeDragDropEvent(event?.payload, { onWorkspaceDrop, onComposerDrop });
      });
      if (disposed) {
        stop();
      } else {
        unlisten = stop;
      }
    } catch (err) {
      console.warn('[native-drop] failed to attach webview drag-drop listener', err);
    }
  });

  onBeforeUnmount(() => {
    disposed = true;
    resetNativeDragState();
    if (unlisten) {
      unlisten();
      unlisten = null;
    }
  });

  return { nativeDragState };
}
