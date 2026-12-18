<!--
  FilePanel — Workspace panel: project-scope file
  tree on the right. Rebuilt on the WsPanel shell (48px header, count chip,
  hairline search row, busy strip, ghosts, error+Retry); ALL data logic
  preserved from the previous version: lazy one-level tree via
  /api/storage/list, patchTree surgical mutations, drag&drop upload/move,
  keyboard tree, session-persisted expansion, dirty-mark + follow-preview
  refresh.

  The row kebab AND the right-click context menu both drive ONE context
  menu (ported from PrimeVue ContextMenu — same item model, same actions).
-->
<script setup>
import { ref, useTemplateRef, computed, watch, onBeforeUnmount } from 'vue';
import { formatBytes } from '../utils/format.js';
import { useToast } from '../ui/toast.js';
import { useConfirm } from '../ui/confirm.js';
import PromptDialog from './PromptDialog.vue';
import { api, friendlyError, isDesktopNative, pickNativeFiles, pickNativeFolder, importNativePaths } from '../utils/api.js';
import { nativeDragState } from '../composables/useNativeFileDrop.js';
import { useChatStore } from '../stores/chat.js';
import { WsIcon } from '../ui/index.js';
import { sessionPersisted } from '../utils/persist.js';
import { useFileOps } from '../composables/useFileOps.js';
import { iconSvgOf, iconColorOf } from '../utils/fileIcon.js';
import WsPanel from '../panels/WsPanel.vue';
import { WsDialog, WsButton } from '../ui/index.js';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';

// ── component contract ──
const open = defineModel('open', { type: Boolean, default: true });  // false = collapsed (Chat.vue owns the value)
const emit = defineEmits(['editai', 'preview']);
const chat = useChatStore();
const toast = useToast();
const confirmSvc = useConfirm();
function okToast(summary, detail = summary) { toast.add({ severity: 'success', summary, detail, life: 4000 }); }
function errToast(detail) { toast.add({ severity: 'error', summary: 'Operation failed', detail: detail || 'Operation failed', life: 6000 }); }

// ── File operations — one owner (useFileOps); all traffic /api/storage/* ──
const projectId = computed(() => chat.activeProject?.id || null);
const ops = useFileOps(projectId, (patch) => patchTree(patch));
const clipboard = ref(null);
// Edit-with-AI modal: ask what to change BEFORE the chat starts — the
// instruction is injected into the anchored first message.
const editAiOpen = ref(false);
const editAiTarget = ref(null);          // { path, name, kind }
const editAiInstruction = ref('');          // { path, kind, cut: bool }
const promptDialog = useTemplateRef('promptDialog');

const tree = ref({});                    // path to folders/files/fetched
const expanded = ref({});                // path to bool
const loading = ref(false);
// First-paint ghosts (shaped like real tree rows) gate on >300ms — see the
// CSS block bottom for the anatomy; a fast listing never pulses.
const ghostRows = ref(false);
let ghostTimer = null;
onBeforeUnmount(() => clearTimeout(ghostTimer));
const error = ref(null);                 // root LISTING failure only (full-region retry state)
const search = ref('');
function nodeId(parent, name) { return (parent ? parent + '/' : '') + name; }
function isAppFolder(row) {
  return row?.kind === 'folder' && /^apps\/[^/]+$/.test(row.path);
}
const appIconVersion = ref(0);
const appIconErrors = ref(new Set());
function appIconUrl(row) {
  const path = row.path.split('/').map(encodeURIComponent).join('/');
  const q = new URLSearchParams({ scope: 'project:' + projectId.value, v: String(appIconVersion.value) });
  return '/api/storage/app/' + path + '/favicon.svg?' + q;
}
function hideAppIcon(path) {
  appIconErrors.value = new Set([...appIconErrors.value, path]);
}
function showAppIcon(path) {
  const next = new Set(appIconErrors.value);
  next.delete(path);
  appIconErrors.value = next;
}
function startApp(row) {
  emit('preview', { path: row.path + '/index.html', name: 'index.html' });
}
function onRowClick(row) {
  if (row.kind === 'folder') toggleFolder(row.path);
  else emit('preview', { path: row.path, name: row.name, size: row.size });
}

// ── context menu model (file vs folder) ──
const ICON = {
  open:    'M4 12h16M12 4l8 8-8 8',
  editai:  'M12 3l1.9 5.8a2 2 0 0 0 1.3 1.3L21 12l-5.8 1.9a2 2 0 0 0-1.3 1.3L12 21l-1.9-5.8a2 2 0 0 0-1.3-1.3L3 12l5.8-1.9a2 2 0 0 0 1.3-1.3L12 3zM19 3v4M17 5h4',
  download:'M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5M12 15V3',
  rename:  'M12 20h9M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4z',
  duplicate:'M20 9H11a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V11a2 2 0 0 0-2-2zM5 15H4a2 2 0 0 1-2-2V3a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v1',
  copy:    'M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71',
  move:    'M22 2 11 13M22 2l-7-1-1-7 8 8v0zM11 13H2v10h9V13z',
  upload:  'M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M17 8l-5-5-5 5M12 3v12',
  newfolder:'M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2zM12 11v6M9 14h6',
  trash:   'M3 6h18M19 6l-.87 13.14A2 2 0 0 1 16.14 21H7.86A2 2 0 0 1 5.87 19.14L5 6m5 0V4a2 2 0 0 1 2-2 2 2 0 0 1 2 2v2',
  link:    'M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71',
  // "open the containing folder" — a folder with an outward arrow.
  reveal:  'M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6M15 3h6v6M10 14 21 3',
};

// Context-menu item model (ported from the PrimeVue ContextMenu model —
// same labels, same icons, same danger tint; runAction is the SAME switch).
function menuAct(a, label, icon, danger = false, row = null) {
  return { a, label, icon, danger, row };
}
// "Edit with AI" rewrites a file's CONTENT, so it only makes sense for files
// the agent can meaningfully read and rewrite. Not for folders (there is no
// content to edit), and not for binaries (images, archives, media, fonts) where
// a text rewrite would corrupt the file.
const AI_EDITABLE_EXT = new Set([
  'txt', 'md', 'markdown', 'json', 'jsonl', 'csv', 'tsv', 'log', 'env',
  'js', 'jsx', 'ts', 'tsx', 'py', 'rb', 'go', 'rs', 'java', 'c', 'h', 'cpp', 'cs',
  'html', 'htm', 'css', 'scss', 'xml', 'yaml', 'yml', 'toml', 'ini', 'cfg', 'conf',
  'sh', 'bash', 'sql', 'vue',
  // Office documents are edited through the sandbox, so they stay editable.
  'xlsx', 'xls', 'docx',
]);
function canEditWithAi(row) {
  if (!row || row.kind === 'folder') return false;
  const name = row.name || row.path || '';
  const dot = name.lastIndexOf('.');
  if (dot < 0) return false;
  return AI_EDITABLE_EXT.has(name.slice(dot + 1).toLowerCase());
}
function isAppsRoot(row) {
  return row?.kind === 'folder' && row.path === 'apps';
}
import { revealFileLabel } from '../utils/platform.js';
const REVEAL_LABEL = revealFileLabel();

function rowMenuItems(row) {
  const pasteHere = clipboard.value ? [
    menuAct('pasteHere', 'Paste here', ICON.duplicate, false, row),
    { separator: true },
  ] : [];
  if (isAppsRoot(row)) return [
    ...pasteHere,
    menuAct('newfolder', 'New folder here', ICON.newfolder, false, row),
    menuAct('uploadFiles', 'Upload files here…', ICON.upload, false, row),
    menuAct('uploadFolder', 'Upload folder here…', ICON.newfolder, false, row),
    { separator: true },
    menuAct('reveal', REVEAL_LABEL, ICON.reveal, false, row),
  ];
  return row.kind === 'folder' ? [
    ...(isAppFolder(row) ? [menuAct('editai', 'Edit with AI…', ICON.editai, false, row), { separator: true }] : []),
    ...pasteHere,
    menuAct('newfolder', 'New folder here', ICON.newfolder, false, row),
    menuAct('uploadFiles', 'Upload files here…', ICON.upload, false, row),
    menuAct('uploadFolder', 'Upload folder here…', ICON.newfolder, false, row),
    ...(isAppFolder(row) ? [menuAct('appicon', 'Change app icon…', ICON.upload, false, row)] : []),
    { separator: true },
    menuAct('rename', 'Rename…', ICON.rename, false, row),
    menuAct('duplicate', 'Duplicate', ICON.duplicate, false, row),
    menuAct('reveal', REVEAL_LABEL, ICON.reveal, false, row),
    { separator: true },
    menuAct('deletefolder', 'Delete folder', ICON.trash, true, row),
  ] : [
    menuAct('open', 'Preview', ICON.open, false, row),
    menuAct('reveal', REVEAL_LABEL, ICON.reveal, false, row),
    ...(canEditWithAi(row) ? [menuAct('editai', 'Edit with AI…', ICON.editai, false, row), { separator: true }] : []),
    ...pasteHere,
    menuAct('rename', 'Rename', ICON.rename, false, row),
    menuAct('duplicate', 'Duplicate', ICON.duplicate, false, row),
    menuAct('copy', 'Copy', ICON.copy, false, row),
    menuAct('cut', 'Cut', ICON.move, false, row),
    { separator: true },
    menuAct('delete', 'Delete', ICON.trash, true, row),
  ];
}
function rootMenuItems() {
  const pasteHere = clipboard.value ? [
    menuAct('pasteRoot', 'Paste here', ICON.duplicate),
    { separator: true },
  ] : [];
  return [
    ...pasteHere,
    menuAct('newfolderRoot', 'New folder here', ICON.newfolder),
    { separator: true },
    menuAct('uploadFilesRoot', 'Upload files…', ICON.upload),
    menuAct('uploadFolderRoot', 'Upload folder…', ICON.newfolder),
    { separator: true },
    menuAct('revealRoot', REVEAL_LABEL, ICON.reveal),
  ];
}

// ONE paste implementation — the row-menu, root-menu and Ctrl+V paths all
// resolve a target directory and delegate to pasteTo (the old three copies
// had diverged subtly in target resolution / clipboard clearing).
async function pasteTo(clip, dir) {
  if (clip.cut && clip.kind === 'folder' && clip.path === 'apps') return;
  const nm = clip.path.slice(clip.path.lastIndexOf('/') + 1);
  const to = dir ? dir + '/' + nm : nm;
  try {
    if (clip.cut) {
      if (clip.path !== to && !to.startsWith(clip.path + '/')) {
        await ops.move(clip.path, to, clip.kind); okToast('Moved', `Moved to ${to}`);
      }
      clipboard.value = null;
    } else {
      await ops.duplicate(clip.path, dir); okToast('Copied', `Copied to ${to}`);
    }
  } catch (err) { errToast(friendlyError(err, 'Operation failed — please try again.')); }
}

// Paste the clipboard row INTO this row's directory (folder rows paste into
// themselves; file rows paste into their parent dir). Same contract as the
// Ctrl+V path — one pasteInto used by both.
async function pasteInto(row) {
  const clip = clipboard.value;
  if (!clip) return;
  const dir = row.kind === 'folder' ? row.path : row.path.split('/').slice(0, -1).join('/');
  await pasteTo(clip, dir);
}

// Dispatch a menu action. `rowSnapshot` is captured when the menu OPENS —
// the menu close handler clears menuRow before the item command runs, so
// reading menuRow.value inside act() raced to null (the 'reading kind of
// null' toast the old ContextMenu model also worked around).
// Actions that need no target row. Kept as one list: the guard below used to
// name them inline, so adding a root-level action silently no-op'd because the
// row was null and nothing matched — exactly how "Upload folder…" died.
const ROWLESS_ACTIONS = new Set([
  'newfolderRoot', 'pasteRoot', 'uploadFilesRoot', 'uploadFolderRoot', 'revealRoot',
]);

async function runAction(a, rowSnapshot = null) {
  const row = rowSnapshot || menuRow.value;
  if (!row && !ROWLESS_ACTIONS.has(a)) return;
  if (isAppsRoot(row) && ['rename', 'deletefolder', 'duplicate', 'transfer', 'cut'].includes(a)) return;
  try {
    switch (a) {
      case 'open': emit('preview', { path: row.path, name: row.name, size: row.size }); break;
      case 'editai':
        editAiTarget.value = { path: row.path, name: row.name, kind: row.kind };
        editAiInstruction.value = '';
        editAiOpen.value = true;
        break;
      case 'download': ops.download(row.path); break;
      case 'rename': {
        const newName = await promptDialog.value?.open({
          title: 'Rename',
          label: 'New name',
          initial: row.name,
          okLabel: 'Rename',
        });
        if (!newName || newName.trim() === row.name) break;
        try {
          await ops.rename(row.path, newName.trim());
          okToast('Renamed', `Renamed to ${newName.trim()}`);
        } catch (e) {
          errToast(e?.message || 'Rename failed');
        }
        break;
      }
      case 'duplicate': await ops.duplicate(row.path); okToast('Duplicated'); break;
      case 'copy': clipboard.value = { path: row.path, kind: row.kind, cut: false }; okToast('Copied', 'Paste with the context menu or Ctrl+V'); break;
      case 'cut': clipboard.value = { path: row.path, kind: row.kind, cut: true }; okToast('Cut', 'Move it via Paste here or Ctrl+V'); break;
      case 'newfolder': {
        const base = row.kind === 'folder' ? row.path : row.path.split('/').slice(0, -1).join('/');
        const name = await promptDialog.value?.open({ title: 'New folder', label: 'Folder name', okLabel: 'Create', placeholder: 'e.g. notes' });
        if (name) { await ops.createFolder(name, base); okToast('Created', 'Folder created'); }
        break;
      }
      case 'newfolderRoot': {
        const name = await promptDialog.value?.open({ title: 'New folder', label: 'Folder name', okLabel: 'Create', placeholder: 'e.g. notes' });
        if (name) { await ops.createFolder(name, currentDir.value); okToast('Created', 'Folder created'); }
        break;
      }
      // Upload targets: the row's own folder, or the current dir for the root
      // menu. Opening the PICKER here (rather than a shared handler) keeps the
      // destination unambiguous — the header button always means "here".
      case 'uploadFiles':
        await openFilePicker(row.kind === 'folder' ? row.path : row.path.split('/').slice(0, -1).join('/'));
        break;
      case 'uploadFolder':
        await openFolderPicker(row.kind === 'folder' ? row.path : row.path.split('/').slice(0, -1).join('/'));
        break;
      case 'appicon':
        appIconTarget.value = row;
        appIconInput.value?.click();
        break;
      case 'uploadFilesRoot':
        await openFilePicker(currentDir.value);
        break;
      case 'uploadFolderRoot':
        await openFolderPicker(currentDir.value);
        break;
      case 'zip': ops.downloadFolderZip(row.path); break;
      // Reveal the row (or project root) in the OS file manager. The command is
      // scoped to the project root, so a crafted path cannot open anything outside it.
      case 'reveal': {
        const pid = chat.activeProject?.id;
        if (pid) {
          await api(`/api/projects/${pid}/reveal`, { method: 'POST', body: { path: row.path || null } });
        }
        break;
      }
      case 'revealRoot': {
        const pid = chat.activeProject?.id;
        if (pid) {
          await api(`/api/projects/${pid}/reveal`, { method: 'POST', body: { path: currentDir.value || null } });
        }
        break;
      }
      case 'pasteHere': await pasteInto(row); break;
      case 'pasteRoot': await pasteRoot(); break;
      case 'delete':
        confirmSvc.require({
          header: 'Delete file',
          message: `Delete "${row.name}"? This cannot be undone.`,
          acceptLabel: 'Delete', rejectLabel: 'Cancel',
          accept: async () => {
            await ops.deleteFile(row.path);
            if (chat.previewFile?.path === row.path) chat.previewFile = null;
            okToast('Deleted');
          },
        });
        break;
      case 'deletefolder':
        confirmSvc.require({
          header: 'Delete folder',
          message: `Delete "${row.name}" and everything inside it? This cannot be undone.`,
          acceptLabel: 'Delete', rejectLabel: 'Cancel',
          accept: async () => {
            await ops.deleteFolder(row.path);
            const openPath = chat.previewFile?.path || '';
            if (openPath === row.path || openPath.startsWith(`${row.path}/`)) chat.previewFile = null;
            okToast('Deleted', 'Deleted folder');
          },
        });
        break;
    }
  } catch (e) { errToast(friendlyError(e, 'Operation failed — please try again.')); }
}

// ── ONE WsMenu instance, re-pointed per invocation ──
// The row kebab and the row right-click share it; the panel background
// right-click swaps the item model to the root menu. `menuRow` still
// exists for act()'s no-snapshot fallback (root actions don't need one).
const menuOpen = ref(false);
const menuItems = ref([]);            // rebuilt per invocation
const menuRow = ref(null);
const menuPos = ref({ top: '0px', left: '0px' });
const menuUp = ref(false);
const menuEl = useTemplateRef('menuEl');

/**
 * The header Upload button opens a CHOICE, not a file picker.
 *
 * It used to call `fileInput.click()` directly, which made the visible Upload
 * affordance mean "files only" — folder upload existed but was reachable only
 * through a right-click, so it read as missing entirely (Regression guard: 
 * "when I click upload, I cant select folder").
 *
 * The menu reuses the row/context menu instance and anchors under the button.
 * `uploadTargetDir` stays null here so both entries target the OPEN folder.
 */
function openUploadMenu(e) {
  // Anchor to the BUTTON, resolved from the DOM rather than from the event.
  //
  // `event.currentTarget` is null here: the click is emitted through
  // WsIconButton → WsPanel → this handler, and by the time it arrives the
  // browser has finished dispatching, so currentTarget is already cleared.
  // Reading it produced `undefined` → the (0,0) fallback → the menu rendered in
  // the top-left corner of the window.
  //
  // `event.target` is the button itself (or its svg), which is stable.
  const el = e?.target?.closest?.('button') ?? e?.target ?? null;
  const r = el?.getBoundingClientRect?.();
  uploadTargetDir = null;
  openMenuAt([
    menuAct('uploadFilesRoot', 'Upload files…', ICON.upload),
    menuAct('uploadFolderRoot', 'Upload folder…', ICON.newfolder),
  ], r ? r.left : undefined, r ? r.bottom + 4 : undefined);
}

function placeMenu(x, y) {
  // Compute BEFORE the menu mounts: measure the expected height via the
  // item count (approx 37px per item + padding) so a menu near the bottom
  // edge flips upward instead of clipping. Position is fixed; WsMenu's
  // mobile bottom-sheet behavior is NOT used here (context menus stay put
  // on touch too — they carry destructive actions, a sheet scroll could
  // misfire one).
  //
  // An anchor that could not be resolved must NOT become `NaNpx` (which the
  // browser drops, leaving the menu at 0,0). Fall back to a visible on-screen
  // position and say so in the console: a mis-anchored menu is a bug worth
  // seeing, but not one worth rendering off-screen.
  if (!Number.isFinite(x) || !Number.isFinite(y)) {
    console.warn('[FilePanel] menu opened without a resolvable anchor; using a fallback position');
    x = 12;
    y = 48;
  }
  // A rect of exactly (0,0) means the element is not laid out (detached, or a
  // test environment without layout). Anchoring there reproduces the original
  // top-left bug, so treat it as unresolved.
  if (x === 0 && y === 0) { x = 12; y = 48; }
  const estH = menuItems.value.filter(i => !i.separator).length * 37 + 12;
  const flip = estH && (window.innerHeight - y < estH + 12) && y > estH + 12;
  // Flip UP by anchoring to the bottom, NOT by translateY(-100%): the
  // filesMenuIn animation ends with `transform: none`, which overrode the
  // inline translate and forced every menu to open downward (so it was cut off
  // at the viewport bottom).
  menuUp.value = flip;
  menuPos.value = flip
    ? { bottom: Math.max(8, window.innerHeight - y + 6) + 'px', left: x + 'px', transform: 'none' }
    : { top: y + 6 + 'px', left: x + 'px', transform: 'none' };
}

function openMenuAt(items, x, y, row = null) {
  menuRow.value = row;
  menuItems.value = items;
  placeMenu(x, y);
  menuOpen.value = true;
}

function onRowContextMenu(row, e) {
  e.preventDefault(); e.stopPropagation();
  openMenuAt(rowMenuItems(row), e.clientX, e.clientY, row);
}

// Panel-root context menu (empty area): new folder + paste at the browsed
// directory. Row context menus stopPropagation, so this only fires for the
// panel background — right-clicking whitespace is now a first-class action.
function onPanelContextMenu(e) {
  e.preventDefault();
  openMenuAt(rootMenuItems(), e.clientX, e.clientY, null);
}
async function pasteRoot() {
  const clip = clipboard.value;
  if (!clip) return;
  await pasteTo(clip, currentDir.value);
}

function onMenuItem(item) {
  menuOpen.value = false;
  if (item.separator) return;
  // Snapshot at click time — menuRow may already be null after close.
  runAction(item.a, item.row);
}

// ── drag & drop + keyboard paste ──
const DRAG_MIME = 'application/x-ajelix-path';
/**
 * The folder currently under the pointer during a drag.
 *
 * Windows Explorer highlights the TARGET ROW and labels it ("Move to Success"),
 * so the user always knows where the drop lands. The old code had one boolean
 * for the whole tree, which painted the entire list violet and said nothing
 * about the destination — and with a long list the wash only reached the rows
 * in view, so it read as a rendering bug.
 *
 * null = no row target (dropping on empty space lands in `currentDir`).
 */
const dropTargetPath = ref(null);
/**
 * Pointer is over the panel's EMPTY space (not a folder row). Drives ONLY the
 * drop label — there is no visual frame any more (see the CSS note).
 */
const overPanelSpace = ref(false);
const dragKind = ref('');        // 'move' when dragging an existing row
const nativeDropFolder = computed(() =>
  nativeDragState.active && nativeDragState.zone === 'workspace' && nativeDragState.folderPath
    ? nativeDragState.folderPath
    : null,
);
const nativeWorkspaceRootOver = computed(() =>
  nativeDragState.active && nativeDragState.zone === 'workspace' && !nativeDragState.folderPath,
);
const activeDropTargetPath = computed(() => dropTargetPath.value || nativeDropFolder.value);
/** Label shown beside the highlighted row, mirroring Explorer's tooltip. */
const dropLabel = computed(() => {
  const target = activeDropTargetPath.value;
  if (!target) {
    // Empty space = the panel's current directory (the project root).
    return overPanelSpace.value ? 'Move to project root' : '';
  }
  const nm = target.split('/').pop() || target;
  return dragKind.value === 'move' ? `Move to ${nm}` : `Copy to ${nm}`;
});
// `ops.progress` is a ref nested in a plain object, so the template cannot read
// it directly — bind it to a top-level const.
const progress = ops.progress;
const currentDir = ref('');            // panel browses from the project root; drops/pastes land here
// Highlighted row = the file currently open in the preview dock (same
// 'active' grammar as the chat list: surface-100 on the open item).
const previewFile = computed(() => chat.previewFile);
function isRowSelected(row) {
  if (row.kind !== 'file') return false;
  return previewFile.value?.path === row.path;
}
function onDragStart(row, e) {
  if (isAppsRoot(row)) { e.preventDefault(); return; }
  e.dataTransfer.setData(DRAG_MIME, JSON.stringify({ path: row.path, kind: row.kind }));
  e.dataTransfer.effectAllowed = 'move';
  dragKind.value = 'move';
}
/**
 * A FOLDER row is a drop target; a file row is not. Highlighting a file would
 * promise a move it cannot accept.
 */
function onDragOver(row, e) {
  if (row.kind !== 'folder') return;      // no preventDefault = not a target
  e.preventDefault();
  e.stopPropagation();                    // the panel-level handler must not clear it
  e.dataTransfer.dropEffect = dragKind.value === 'move' ? 'move' : 'copy';
  if (dropTargetPath.value !== row.path) dropTargetPath.value = row.path;
  overPanelSpace.value = false;   // over a row, not over blank space
}
function onRowDragLeave(row, e) {
  // Only clear when the pointer truly left this row — moving between a row's
  // own children fires dragleave on the row itself.
  if (e.currentTarget.contains(e.relatedTarget)) return;
  if (dropTargetPath.value === row.path) dropTargetPath.value = null;
}
async function onDrop(row, e) {
  // A FILE row is not a drop target. Let the event bubble to the panel, which
  // owns the "drop on empty space" case — stopPropagation here (it used to run
  // unconditionally, before the kind check) killed that path entirely, so
  // dragging a file onto the list body did nothing whenever a file row was
  // under the pointer, which is most of the panel.
  if (row.kind !== 'folder') return;
  e.preventDefault();
  e.stopPropagation();
  dropTargetPath.value = null;
  const targetDir = row.path;
  const raw = e.dataTransfer.getData(DRAG_MIME);
  if (raw) {
    let parsed = null;
    try { parsed = JSON.parse(raw); } catch { /* malformed drag payload — ignore */ }
    if (!parsed?.path || (parsed.path === 'apps' && parsed.kind === 'folder')) return;
    const { path, kind } = parsed;
    const nm = path.slice(path.lastIndexOf('/') + 1);
    const to = targetDir + '/' + nm;
    if (path !== to && !to.startsWith(path + '/')) {
      try { await ops.move(path, to, kind); okToast('Moved', `Moved to ${to}`); } catch (err) { errToast(friendlyError(err, 'Operation failed — please try again.')); }
    }
    return;
  }
  if (e.dataTransfer.items?.length) {
    uploading.value = true;
    try { await ops.uploadDropped(e.dataTransfer.items, targetDir); }
    catch (err) { errToast(friendlyError(err, 'Operation failed — please try again.')); }
    finally { uploading.value = false; }
    // The row's drop event ALSO reaches the tree container's onPanelDrop
    // (bubbling, same items array) → a second uploadDropped against the
    // project root: every external file landed TWICE (folder + root).
    e.stopPropagation();
  }
}
/**
 * Empty space is a drop target too: dropping there moves/upload to the panel's
 * current directory (the project root — the tree expands inline and never
 * browses into a folder). Without this the panel accepted the drop but showed
 * nothing, so dragging a file OUT of a folder onto blank space looked like it
 * would do nothing.
 */
function onPanelDragOver(e) {
  e.preventDefault();
  // A row's own dragover stops propagation, so reaching here means the pointer
  // is over empty space — not over a folder.
  if (!dropTargetPath.value) overPanelSpace.value = true;
}
function onPanelDragLeave(e) {
  if (e.currentTarget.contains(e.relatedTarget)) return;
  clearDragState();
}
/**
 * Reset every drag affordance.
 *
 * `dragleave` alone is not enough: cancelling a drag with Esc, or dropping
 * outside the window, fires `dragend` WITHOUT a matching `dragleave` on the
 * panel — so the highlight stayed on forever. That is the "first rows look
 * selected" bug.
 */
function clearDragState() {
  overPanelSpace.value = false;
  dropTargetPath.value = null;
  dragKind.value = '';
}
async function onPanelDrop(e) {
  e.preventDefault();
  clearDragState();
  // INTERNAL MOVE FIRST. An in-app row drag also fills dataTransfer.items (with
  // a text/plain entry), so testing `items.length` before our own MIME routed
  // every internal drop into uploadDropped — which has nothing to upload, so
  // dragging a file out of a folder silently did nothing.
  const internalRaw = e.dataTransfer.getData(DRAG_MIME);
  if (internalRaw) {
    let parsed = null;
    try { parsed = JSON.parse(internalRaw); } catch { /* malformed payload — ignore */ }
    if (!parsed?.path || (parsed.path === 'apps' && parsed.kind === 'folder')) return;
    const { path, kind } = parsed;
    const name = path.slice(path.lastIndexOf('/') + 1);
    const to = currentDir.value ? currentDir.value + '/' + name : name;
    // Already here: a no-op move would report "Moved" and rewrite the file.
    // Same guard the row drop uses (and the same containment check, so a folder
    // cannot be dropped into its own descendant).
    if (path === to || to.startsWith(path + '/')) return;
    try { await ops.move(path, to, kind); okToast('Moved', `Moved to ${to}`); }
    catch (err) { errToast(friendlyError(err, 'Operation failed — please try again.')); }
    return;
  }
  if (e.dataTransfer.items?.length) {
    // The panel's ONE loading hairline is driven by `uploading`; the picker
    // paths set it, the drop path did not — so a dropped folder uploaded with no
    // visible progress at all while a picked one showed two stacked sweeps.
    uploading.value = true;
    try { await ops.uploadDropped(e.dataTransfer.items, currentDir.value); }
    catch (err) { errToast(friendlyError(err, 'Operation failed — please try again.')); }
    finally { uploading.value = false; }
    return;
  }
}
async function onPanelKeydown(e) {
  // Arrow traversal on the tree container (roving focus across treeitems in
  // DOM order = visual order; flat list, no virtualization): Up/Down move,
  // Right expands a folder row, Left collapses. Meta-paste below unchanged.
  if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'ArrowRight' || e.key === 'ArrowLeft') {
    const rows = [...e.currentTarget.querySelectorAll('[role="treeitem"]')];
    const cur = document.activeElement?.closest?.('[role="treeitem"]');
    let i = rows.indexOf(cur);
    if (i === -1) { rows[0]?.focus(); e.preventDefault(); return; }
    if (e.key === 'ArrowDown') { rows[Math.min(i + 1, rows.length - 1)]?.focus(); e.preventDefault(); return; }
    if (e.key === 'ArrowUp') { rows[Math.max(i - 1, 0)]?.focus(); e.preventDefault(); return; }
    const row = visibleRows[i];
    if (e.key === 'ArrowRight' && row?.kind === 'folder' && !row.open) { toggleFolder(row.path); e.preventDefault(); return; }
    if (e.key === 'ArrowLeft' && row?.kind === 'folder' && row.open) { toggleFolder(row.path); e.preventDefault(); return; }
    return; // already-open Right / already-closed Left: no-op, don't hijack
  }
  const meta = e.ctrlKey || e.metaKey;
  if (!meta) return;
  if (e.key === 'v' && clipboard.value) {
    await pasteTo(clipboard.value, currentDir.value);
  }
}

// ── tree data (lazy one-level fetch) ──
function normalizeDirListing(data) {
  return {
    folders: (data.folders || data.Folders || []).map(f => ({ name: f.name ?? f.Name, path: f.path ?? f.Path })),
    files: (data.files || data.Files || []).map(f => ({
      name: f.name ?? f.Name,
      path: f.path ?? f.Path,
      size: f.size ?? f.Size ?? 0,
      lastModified: f.lastModified ?? f.LastModified ?? null,
    })),
    fetched: true,
  };
}

function dirEntriesEqual(a, b) {
  if (!a?.fetched || !b?.fetched) return false;
  if (a.folders.length !== b.folders.length || a.files.length !== b.files.length) return false;
  for (let i = 0; i < a.folders.length; i++) {
    if (a.folders[i].name !== b.folders[i].name || a.folders[i].path !== b.folders[i].path) return false;
  }
  for (let i = 0; i < a.files.length; i++) {
    const x = a.files[i];
    const y = b.files[i];
    if (x.name !== y.name || x.path !== y.path || x.size !== y.size || x.lastModified !== y.lastModified) return false;
  }
  return true;
}

async function fetchDir(rel) {
  const reqPid = projectId.value;
  if (!reqPid) return;
  const key = rel || '';
  if (tree.value[key]?.fetched) return;
  // Ghost rows gate on the ROOT listing only — deep-folder expands keep the
  // chevron flip as their local feedback and never redraw the tree.
  const ghostArmed = !tree.value['']?.fetched;
  if (ghostArmed) {
    ghostRows.value = false;
    clearTimeout(ghostTimer);
    ghostTimer = setTimeout(() => { ghostRows.value = true; }, 300);
    loading.value = true;
  }
  try {
    const q = new URLSearchParams();
    q.set('scope', 'project:' + reqPid);
    if (key) q.set('path', key);
    const data = await api('/api/storage/list?' + q.toString());
    if (projectId.value !== reqPid) return;   // superseded by a project switch
    error.value = '';   // success clears any stale failure banner
    tree.value[key] = normalizeDirListing(data);
  } catch {
    if (projectId.value !== reqPid) return;
    error.value = 'Listing failed';
    // fetched stays false so the next expand retries (the old code marked
    // the dir fetched on failure — one transient error permanently wedged
    // the folder AND left the error banner stuck above a successful tree).
    tree.value[key] = { folders: [], files: [], fetched: false };
  } finally {
    if (ghostArmed) {
      clearTimeout(ghostTimer);
      ghostRows.value = false;
      loading.value = false;
    }
  }
}

async function toggleFolder(path) {
  expanded.value[path] = !expanded.value[path];
  if (projectId.value) {
    savedTreeState.value = { ...savedTreeState.value, [projectId.value]: { ...expanded.value } };
  }
  if (expanded.value[path]) await fetchDir(path);
}

// Flatten visible nodes for rendering (folders first, then files, each level).
//
// SEARCH IS SERVER-SIDE. The tree loads one directory at a time, so walking
// only what is expanded made files inside collapsed folders unfindable — the
// user had to expand a folder before the search could see into it (reported
// 2026-11-08). When a query is active the rows come from /storage/search,
// which walks the whole project tree.
const searchHits = ref([]);          // server results for the ACTIVE query
const searchPending = ref(false);

const visibleRows = computed(() => {
  const q = search.value.trim().toLowerCase();
  // While searching, render the flat server hits (depth 0, full path shown).
  if (q) {
    return searchHits.value.map(f => ({
      kind: 'file',
      id: f.path,
      name: f.name,
      path: f.path,
      size: f.size,
      depth: 0,
      fromSearch: true,
    }));
  }
  const rows = [];
  // Harness internals are not the user's tree: `.ajelix` holds run state and
  // history, `.git` is the repository's plumbing. Both are noise in a file
  // browser, and both were being shown.
  const HIDDEN = new Set(['.ajelix', '.git']);
  const walk = (dirKey, depth) => {
    const d0 = tree.value[dirKey];
    const dir = (d0 && Array.isArray(d0.folders) && Array.isArray(d0.files)) ? d0 : { folders: [], files: [] };
    const folders = dirKey === ''
      ? [...dir.folders].sort((a, b) => a.path === 'apps' ? -1 : b.path === 'apps' ? 1 : a.name.localeCompare(b.name, undefined, { numeric: true }))
      : dir.folders;
    for (const f of folders) {
      if (HIDDEN.has(f.name)) continue;
      const id = nodeId(dirKey, f.name);
      rows.push({ kind: 'folder', id, name: f.name, path: id, depth, open: !!expanded.value[id] });
      if (expanded.value[id]) walk(id, depth + 1);
    }
    for (const f of dir.files) {
      if (HIDDEN.has(f.name)) continue;
      rows.push({ kind: 'file', id: f.path || nodeId(dirKey, f.name), name: f.name, path: f.path || nodeId(dirKey, f.name), size: f.size, depth });
    }
  };
  walk('', 0);
  return rows;
});

const fileCount = computed(() => visibleRows.value.filter(r => r.kind === 'file').length);

// Debounced server search. Keystrokes are cheap; the recursive walk is not,
// and a stale response must never overwrite a newer query (seq guard).
let searchTimer = null;
let searchSeq = 0;
onBeforeUnmount(() => clearTimeout(searchTimer));
watch(search, (raw) => {
  const q = String(raw ?? '').trim();
  clearTimeout(searchTimer);
  if (!q) {
    searchHits.value = [];
    searchPending.value = false;
    searchSeq++;                    // cancel any in-flight result
    return;
  }
  searchPending.value = true;
  const seq = ++searchSeq;
  const reqPid = projectId.value;
  searchTimer = setTimeout(async () => {
    try {
      const params = new URLSearchParams();
      params.set('scope', 'project:' + reqPid);
      params.set('q', q);
      const data = await api('/api/storage/search?' + params.toString());
      if (seq !== searchSeq || projectId.value !== reqPid) return;   // superseded
      searchHits.value = (data.files || data.Files || []).map(f => ({
        name: f.name ?? f.Name,
        path: f.path ?? f.Path,
        size: f.size ?? f.Size ?? 0,
      }));
    } catch {
      if (seq === searchSeq) searchHits.value = [];
    } finally {
      if (seq === searchSeq) searchPending.value = false;
    }
  }, 180);
}, { immediate: true });


// Refresh = refetch every visible dir WITHOUT dropping the cache first —
// the swap happens per-dir when each fetch lands, so rows persist and Vue
// patches only what changed (no blank flash, no scroll jump).
async function refresh() {
  const dirs = ['', ...Object.keys(expanded.value).filter(p => expanded.value[p])];
  await Promise.all(dirs.map(fetchDirForce));
}

// fetchDir but always re-downloads (refresh must not trust the cache).
function fetchDirForce(rel) {
  const key = rel || '';
  const cur = tree.value[key];
  tree.value[key] = {
    folders: Array.isArray(cur?.folders) ? cur.folders : [],
    files: Array.isArray(cur?.files) ? cur.files : [],
    fetched: false,
  };
  return fetchDir(key);
}

// ── Local tree patching (Vue 3 native way: mutate reactive state in place;
// the list renderer diffs, nothing unmounts, no flicker) ──
// Ops report what they did via the onChanged patch callback; the affected
// dir's row lists are spliced surgically and a background fetchDirForce
// reconciles with server truth (name collisions, suffixes, mtimes).
function dirOf(path) { return path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : ''; }
function baseOf(path) { return path.slice(path.lastIndexOf('/') + 1); }

function patchTree({ type, from, to, dir, entry }) {
  const t = tree.value;
  // ensure() must ALWAYS produce well-formed shape — the visibleRows walk
  // iterates d.folders/d.files directly and crashes on anything else (this
  // was the 'dir.folders is not iterable' crash: a dir entry existed with a
  // mangled shape after the force-fetch spread).
  const ensure = (k) => {
    const cur = t[k];
    if (!cur || typeof cur !== 'object' || !Array.isArray(cur.folders) || !Array.isArray(cur.files)) {
      t[k] = { folders: Array.isArray(cur?.folders) ? cur.folders : [], files: Array.isArray(cur?.files) ? cur.files : [], fetched: cur?.fetched === true };
    }
    return t[k];
  };
  const removeRow = (dirKey, path) => {
    const d = ensure(dirKey);
    d.folders = d.folders.filter(f => f.path !== path);
    d.files = d.files.filter(f => f.path !== path);
  };
  const addRow = (dirKey, row) => {
    const d = ensure(dirKey);
    if (row.kind === 'folder') {
      if (!d.folders.some(f => f.path === row.path)) d.folders.push({ name: row.name, path: row.path });
      d.folders.sort((a, b) => dirKey === '' && a.path === 'apps' ? -1 : dirKey === '' && b.path === 'apps' ? 1 : a.name.localeCompare(b.name, undefined, { numeric: true }));
    } else {
      if (!d.files.some(f => f.path === row.path)) d.files.push({ name: row.name, path: row.path, size: row.size ?? 0, lastModified: row.lastModified ?? null });
      d.files.sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }));
    }
  };
  switch (type) {
    case 'rename': {
      // Determine kind BEFORE removeRow deletes the source row.
      const src = t[dirOf(from)];
      const kind = src?.folders.some(f => f.path === from) ? 'folder' : 'file';
      removeRow(dirOf(from), from);
      addRow(dirOf(to), { kind, name: baseOf(to), path: to });
      if (kind === 'folder') {
        for (const k of Object.keys(t)) {
          if (k.startsWith(from + '/')) { t[to + k.slice(from.length)] = t[k]; delete t[k]; }
        }
      }
      break;
    }
    case 'move': {
      removeRow(dirOf(from), from);
      addRow(dirOf(to), { kind: entry?.kind || 'file', name: baseOf(to), path: to });
      // folder moves drag their cached subtree: remap descendant dir keys
      if (entry?.kind === 'folder') {
        for (const k of Object.keys(t)) {
          if (k.startsWith(from + '/')) { t[to + k.slice(from.length)] = t[k]; delete t[k]; }
        }
      }
      break;
    }
    case 'copy': addRow(dirOf(to), { kind: entry?.kind || 'file', name: baseOf(to), path: to }); break;
    case 'delete': {
      removeRow(dirOf(from), from);
      if (entry?.kind === 'folder') {
        // Drop the folder's OWN cache entry too, not just its descendants. The
        // loop below removes keys UNDER it ("mic-latvia/…") but left the entry
        // AT "mic-latvia" holding the folder's file list — so deleting a folder
        // and recreating one of the same name resurrected every old row, each
        // pointing at a file the delete had removed.
        delete t[from];
        for (const k of Object.keys(t)) if (k.startsWith(from + '/')) delete t[k];
      }
      break;
    }
    case 'create': {
      const createdPath = to || `${dir ? dir + '/' : ''}${entry?.name || ''}`;
      // A recreated folder is EMPTY by definition. Any cached entry under that
      // path belongs to the previous folder and would render ghost rows that
      // 404 when opened.
      delete t[createdPath];
      for (const k of Object.keys(t)) if (k.startsWith(createdPath + '/')) delete t[k];
      addRow(dir, { kind: 'folder', name: baseOf(createdPath), path: createdPath });
      break;
    }
    case 'upload': addRow(dir, entry); break;
  }
  // Consistency backstop: reconcile the touched dirs with server truth in
  // the background (auto-suffix names, ordering, sizes). No loading strip —
  // the local patch already rendered the right shape.
  //
  // EXCEPT for `create` and `upload`. Both are emitted by the uploader BEFORE
  // the server has the rows: uploadFiles patches the folder chain first, then
  // sends the batch. Reconciling there refetched a parent that did not yet
  // contain the new folder, so the row appeared and was WIPED a moment later —
  // which is why an uploaded folder only showed up after a manual refresh
  //.
  // Their rows are authoritative; the upload's own success path keeps them.
  if (type === 'create' || type === 'upload') return;
  const touched = new Set();
  if (from) touched.add(dirOf(from));
  if (to) touched.add(dirOf(to));
  if (dir !== undefined) touched.add(dir || '');
  for (const d of touched) if (d === '' || expanded.value[d]) fetchDirForce(d);
}

// ── Loading strip: driven by ONE busy state ──
// panelBusy covers every panel-wide fetch that leaves stale rows visible:
// first page load, manual refresh, upload refetch. Deep-folder expands
// deliberately do NOT set it (chevron flip = feedback); the ghost gate
// handles the slow-first-paint case. Fast ops <100ms still render one
// hairline tick at worst — never a layout shift.
const syncing = ref(false);
const panelBusy = computed(() => syncing.value || uploading.value);
async function refreshAnimated() {
  syncing.value = true;
  try { await refresh(); } finally { syncing.value = false; }
}

// Upload. TWO hidden inputs: the browser will not let one element serve both
// a multi-file pick and a directory pick (`webkitdirectory` overrides
// `multiple`). Both handlers share `uploadTargetDir`, which the context-menu
// entries set so "Upload here" lands in the RIGHT-CLICKED folder rather than
// whichever folder happens to be open.
const fileInput = useTemplateRef('fileInput');
const dirInput = useTemplateRef('dirInput');
const appIconInput = useTemplateRef('appIconInput');
const appIconTarget = ref(null);
let uploadTargetDir = null;   // null → the currently-open folder
// Edit-with-AI confirm: close the dialog and hand the brief to the chat.
function startEditAi() {
  // `editAiTarget` is a ref: in SCRIPT it needs `.value` (the template
  // auto-unwraps, which is why the dialog rendered the path while the emit
  // carried `undefined` and newChatForPath threw on targetPath.replace).
  const t = editAiTarget.value;
  if (!t?.path) return;
  editAiOpen.value = false;
  emit('editai', { path: t.path, name: t.name, kind: t.kind, instruction: editAiInstruction.value });
}
// Closing via Escape/backdrop must also clear the instruction (the old
// PrimeVue @hide handler did this).
function onEditAiClosed() {
  editAiOpen.value = false;
  editAiInstruction.value = '';
}
const uploading = ref(false);
async function importPathsToWorkspace(paths, targetDir) {
  uploading.value = true;
  const dest = targetDir ?? currentDir.value;
  try {
    const { entries } = await importNativePaths(paths, dest, projectId.value);
    await refresh();
    if (entries.length === 1) {
      okToast('Uploaded', entries[0].name);
    } else if (entries.length > 1) {
      okToast('Uploaded', `${entries.length} items added${dest ? ` to ${dest}` : ''}`);
    }
  } catch (err) {
    errToast(friendlyError(err, 'Upload failed — please try again.'));
  } finally {
    uploading.value = false;
  }
}
async function openFilePicker(targetDir) {
  if (!isDesktopNative()) {
    uploadTargetDir = targetDir;
    fileInput.value?.click();
    return;
  }
  const paths = await pickNativeFiles({ multiple: true, title: 'Upload files to workspace' });
  if (!paths.length) return;
  await importPathsToWorkspace(paths, targetDir);
}
async function openFolderPicker(targetDir) {
  if (!isDesktopNative()) {
    uploadTargetDir = targetDir;
    dirInput.value?.click();
    return;
  }
  const paths = await pickNativeFolder({ multiple: true, title: 'Upload folder to workspace' });
  if (!paths.length) return;
  await importPathsToWorkspace(paths, targetDir);
}
async function onFilesPicked(ev) {
  const files = [...(ev.target.files || [])];
  ev.target.value = '';
  if (!files.length) { uploadTargetDir = null; return; }
  uploading.value = true;
  const dest = uploadTargetDir ?? currentDir.value;
  uploadTargetDir = null;
  try {
    // ONE upload path (ops.uploadFiles): sends the `path` field so picked
    // files land in the target folder — same contract as drops.
    // (The old inline loop omitted `path`, forcing everything to root.)
    await ops.uploadFiles(files, dest);
    okToast('Uploaded', `Uploaded ${files.length} file${files.length === 1 ? '' : 's'}`);
  } catch (err) {
    if (err?.partial) {
      okToast('Uploaded', `${err.partial.uploaded} file${err.partial.uploaded === 1 ? '' : 's'} uploaded`);
      errToast(friendlyError(err, 'Some files could not be uploaded.'));
    } else {
      errToast(friendlyError(err, 'Upload failed — please try again.'));
    }
  } finally {
    uploading.value = false;
  }
}

/** Folder pick: every File carries webkitRelativePath; uploadFiles recreates
 *  the tree. Sequential by design (see uploadFiles). */
async function onFolderPicked(ev) {
  const files = [...(ev.target.files || [])];
  ev.target.value = '';
  if (!files.length) { uploadTargetDir = null; return; }
  uploading.value = true;
  const dest = uploadTargetDir ?? currentDir.value;
  uploadTargetDir = null;
  // NO auto-expand, NO auto-fetch.
  //
  // The uploaded folder should simply APPEAR in the tree at its parent — the
  // user opens it when they want to. Forcing it open (and fetching its listing)
  // hijacked the view: after an upload into a subfolder the tree jumped to a
  // different level than the one being browsed.
  //
  // The folder ROW comes from the create patches uploadFiles emits, so it shows
  // up as soon as the first chunk lands. Its contents load the ordinary way,
  // when the chevron is clicked (toggleFolder → fetchDir).
  try {
    await ops.uploadFiles(files, dest);
    // The root of the picked folder is the first path segment — report that,
    // not the file count, because "Uploaded 42 files" hides whether the
    // structure survived.
    const root = (files[0].webkitRelativePath || '').split('/')[0] || 'folder';
    okToast('Uploaded', `${root} — ${files.length} file${files.length === 1 ? '' : 's'}`);
  } catch (err) {
    // Partial success: the batch reported some files failed AFTER others had
    // already landed. Avoid toasting a flat "failed" while the tree visibly
    // gained files.
    if (err?.partial) {
      okToast('Uploaded', `${err.partial.uploaded} file${err.partial.uploaded === 1 ? '' : 's'} uploaded`);
      errToast(friendlyError(err, 'Some files could not be uploaded.'));
    } else {
      errToast(friendlyError(err, 'Folder upload failed — please try again.'));
    }
  } finally {
    uploading.value = false;
  }
}

async function onAppIconPicked(ev) {
  const file = ev.target.files?.[0];
  ev.target.value = '';
  const target = appIconTarget.value;
  appIconTarget.value = null;
  if (!file || !target) return;
  if (!file.name.toLowerCase().endsWith('.svg') || file.size > 256 * 1024) {
    errToast('Choose an SVG image no larger than 256 KB.');
    return;
  }
  uploading.value = true;
  try {
    const icon = new File([file], 'favicon.svg', { type: 'image/svg+xml' });
    await ops.uploadFiles([icon], target.path);
    appIconErrors.value = new Set();
    appIconVersion.value += 1;
    okToast('App icon updated', `${target.name} now uses the new favicon.`);
  } catch (err) {
    errToast(friendlyError(err, 'Could not update the app icon.'));
  } finally {
    uploading.value = false;
  }
}

// Persistence: keep expanded folders per project across switches/remounts
// WITHIN the session (dies with the tab — deliberate; tree state is session
// furniture). Keyed by projectId so Project A's expanded folders never try to
// fetch against Project B.
const savedTreeState = sessionPersisted('aj.fileTree.expandedByProject', {});

// Silent background sync with disk: picks up files added, renamed, or deleted
// externally (e.g. in Windows Explorer) without flashing the busy hairline or
// locking the project folder with an OS directory-watcher handle.
let silentRefreshInFlight = false;
async function fetchDirSilent(rel, reqPid) {
  const key = rel || '';
  try {
    const q = new URLSearchParams();
    q.set('scope', 'project:' + reqPid);
    if (key) q.set('path', key);
    const data = await api('/api/storage/list?' + q.toString());
    if (projectId.value !== reqPid) return;
    const next = normalizeDirListing(data);
    if (!dirEntriesEqual(tree.value[key], next)) {
      tree.value[key] = next;
    }
    if (key === '' && error.value) error.value = '';
  } catch {
    if (projectId.value !== reqPid) return;
    // An expanded subfolder that was deleted externally on disk should vanish
    // from the expansion map instead of repeating failed reads.
    if (key && tree.value[key]) {
      delete tree.value[key];
      delete expanded.value[key];
      savedTreeState.value = { ...savedTreeState.value, [reqPid]: { ...expanded.value } };
    }
  }
}

async function refreshSilent() {
  const reqPid = projectId.value;
  if (!reqPid || !open.value || uploading.value || silentRefreshInFlight) return;
  if (typeof document !== 'undefined' && document.hidden) return;
  silentRefreshInFlight = true;
  try {
    const dirs = ['', ...Object.keys(expanded.value).filter(p => expanded.value[p])];
    await Promise.all(dirs.map((d) => fetchDirSilent(d, reqPid)));
  } finally {
    silentRefreshInFlight = false;
  }
}

// Project selection arrives ASYNC (the sidebar loads projects after the
// panel mounts) — the watcher is the single trigger for (re)fetching. The
// fetch rides refreshAnimated so the FIRST page load drives the same
// hairline signal as a manual refresh.
let lastFollowedPath = null;
watch(projectId, async (v, old) => {
  if (!v) return;
  if (old == null || v !== old) {
    // The tree cache is per-PROJECT: fetched flags + rows name the OLD
    // project's files. Wipe it and restore THIS project's expanded folders
    // so switching chats across projects immediately reflects the new root.
    tree.value = {};
    expanded.value = { ...(savedTreeState.value?.[v] || {}) };
    error.value = '';
    if (old != null && search.value) {
      search.value = '';
      searchHits.value = [];
      searchPending.value = false;
    }
    appIconErrors.value = new Set();
    appIconVersion.value += 1;
    clipboard.value = null;        // cut/copy paths belong to the old scope
    lastFollowedPath = null;       // same-path highlight must re-run
    await refreshAnimated();
  }
}, { immediate: true });


// Preview opened from a tool chip / prose pill (outside this panel): the
// file may be NEW (created by the run after the tree was fetched) or deep
// in a folder chain this panel never expanded. Force-refresh the chain and
// expand it so the highlighted row is actually VISIBLE, not just matched.
let pendingFollowPath = null;        // preview set while the panel was closed
async function followPreview(p) {
  // Launching an app opens its preview, not its folder contents. Expanding the
  // app folder here made a single click do two visually unrelated things.
  if (/^apps\/[^/]+\/index\.html?$/i.test(p)) { lastFollowedPath = p; return; }
  const parts = p.split('/');
  // Fast path: the file ALREADY exists in a fully-fetched chain — a click on
  // a panel row (or a repeat preview) needs no refresh. The old path always
  // ran fetchDirForce('') → the tree visibly re-fetched (spin + re-render)
  // on EVERY file click, even for files the panel itself was showing.
  // Only previews from OUTSIDE the tree (tool chips / prose pills) can
  // reference files the tree has never seen, and only those need the pull.
  const dirOf = parts.slice(0, -1).join('/');
  const chain = parts.slice(0, -1).map((_, i) => parts.slice(0, i + 1).join('/'));
  const dirFetched = (dir) => !!tree.value[dir]?.fetched;
  const known = !!tree.value[dirOf]?.fetched
    && tree.value[dirOf].files.some(f => f.path === p);
  if (known && chain.every(dirFetched)) { lastFollowedPath = p; return; }
  if (p === lastFollowedPath) return;
  lastFollowedPath = p;
  // Ensure each ancestor folder chain is fetched + expanded, root first.
  for (const dir of chain) {
    if (!expanded.value[dir]) expanded.value[dir] = true;
  }
  await fetchDirForce('');
  await Promise.all(chain.map((d) => fetchDirForce(d)));
}
watch(previewFile, async (pf) => {
  if (!pf?.path || !projectId.value) return;
  if (!open.value) { pendingFollowPath = pf.path; return; }
  await followPreview(pf.path);
});
// Panel reopened: run any follow that was deferred while collapsed, drain a
// dirty-mark (in-app workspace changes), or do a silent disk sync so external
// Explorer edits show up immediately.
watch(open, async (v) => {
  if (!v || !projectId.value) return;
  const p = pendingFollowPath;
  pendingFollowPath = null;
  if (p) await followPreview(p);
  else if (workspaceDirty) { workspaceDirty = false; await refreshAnimated(); }
  else void refreshSilent();
});
// NOTE: this panel does NOT use usePanelFeed (unlike Agents/Mcp/Skills) —
// deliberately. Its lifecycle differs structurally: dirty-mark drain on
// reopen (a streaming run generates many workspace events; refetching on
// each while COLLAPSED was the jank the drain eliminated), deferred
// follow-preview paths, and a per-dir tree cache with patch semantics the
// composable's flat-list shape can't express. Forcing it into the shared
// shape would add indirection, not remove it.
let workspaceDirty = false;
const onWorkspaceChanged = () => {
  if (!open.value) { workspaceDirty = true; return; }
  void refreshAnimated();
};
const onWindowFocus = () => { void refreshSilent(); };
const onWindowKeydown = (e) => {
  if (e.key === 'Escape' && menuOpen.value) menuOpen.value = false;
};
const onVisibilityChange = () => {
  if (typeof document !== 'undefined' && !document.hidden) void refreshSilent();
};
const LIVE_SYNC_MS = 3000;
const liveSyncTimer = setInterval(() => { void refreshSilent(); }, LIVE_SYNC_MS);
window.addEventListener('aj:workspace-changed', onWorkspaceChanged);
window.addEventListener('focus', onWindowFocus);
window.addEventListener('keydown', onWindowKeydown);
if (typeof document !== 'undefined') {
  document.addEventListener('visibilitychange', onVisibilityChange);
}
onBeforeUnmount(() => {
  clearInterval(liveSyncTimer);
  window.removeEventListener('aj:workspace-changed', onWorkspaceChanged);
  window.removeEventListener('focus', onWindowFocus);
  window.removeEventListener('keydown', onWindowKeydown);
  if (typeof document !== 'undefined') {
    document.removeEventListener('visibilitychange', onVisibilityChange);
  }
});

// Upload progress, Drive-style: a small floating card with a determinate bar.
/**
 * TWO PHASES: bytes leaving the browser, then files written by the server.
 * Both are reported; `uploadSaving` controls the label when transport is done.
 */
const uploadSaving = computed(() => {
  const p = progress.value;
  return !!p && p.bytesTotal > 0 && p.bytesSent >= p.bytesTotal;
});
/**
 * One monotonic percentage across transport and server writes.
 *
 * Transport is byte-based; saving is file-based. Switching from one to the
 * other made the bar jump from 100% back to the saved-file percentage when the
 * last byte left the browser. Each phase owns half the scale instead: sending
 * advances 0–50%, server writes advance 50–100%, and both can move concurrently.
 */
const uploadPct = computed(() => {
  const p = progress.value;
  if (!p) return 0;
  if (p.bytesTotal > 0) {
    const sent = Math.min(1, p.bytesSent / p.bytesTotal);
    const saved = p.total ? Math.min(1, (p.serverDone ?? p.done ?? 0) / p.total) : 1;
    return Math.min(100, Math.round((sent + saved) * 50));
  }
  return p.total ? Math.min(100, Math.round((p.done / p.total) * 100)) : 0;
});
/** True only when the server gave us no per-file signal (no progress channel). */
const uploadIndeterminate = computed(() => uploadSaving.value && progress.value?.serverDone == null);
const uploadLabel = computed(() => {
  const p = progress.value;
  if (!p) return '';
  const n = p.total;
  if (uploadSaving.value) {
    // The written count is the honest number here; without a signal, say Saving.
    if (p.serverDone != null) return `${p.serverDone} of ${n} files saved`;
    return 'Saving…';
  }
  return n === 1 ? p.label : `${p.done} of ${n} files`;
});
/** Announced to screen readers; the bar alone says nothing. */
const uploadAria = computed(() => {
  const p = progress.value;
  if (!p) return '';
  return uploadSaving.value
    ? `Uploaded. Saving ${p.total} file${p.total === 1 ? '' : 's'} on the server.`
    : `Uploading ${uploadPct.value}% — ${uploadLabel.value}`;
});

// Test seam: the upload/progress surface, so component tests can drive the real
// handlers instead of re-implementing them.
defineExpose({ openUploadMenu, ops, progress, uploadPct, uploadLabel, uploadSaving, uploadIndeterminate, uploadAria, search, visibleRows, searchPending });
</script>

<template>
  <WsPanel v-model:open="open" panel-id="files" title="Workspace" :count="fileCount ? String(fileCount) : ''"
           tab-label="Project files" :busy="panelBusy" :ghosts="false" :error="error" @retry="refreshAnimated"
           :no-plus="true" @refresh="refreshAnimated" @upload="openUploadMenu"
           class="files-panel"
           :class="{ 'files-panel--native-drop': nativeWorkspaceRootOver }"
           data-drop-zone="workspace"
           @contextmenu="onPanelContextMenu"
           @dragover.prevent="onPanelDragOver" @dragleave="onPanelDragLeave"
           @dragend="clearDragState" @drop.prevent="onPanelDrop">

    <!-- Search ALWAYS visible: hiding it when the tree has ≤5 files strands
         the user mid-filter — typing shrinks the list below the threshold,
         the field vanishes, and the filter text becomes uneditable. -->
    <template #search>
      <WsIcon name="search" :size="14" class="files-search-icon" />
      <input v-model="search" type="text" placeholder="Search files" class="files-search" aria-label="Search files" />
    </template>

    <!-- Upload progress is announced, not drawn.
         The panel already renders the app's ONE loading hairline from `:busy`
         (WsPanel's ws-panel-busy-slot), and an upload sets `uploading`, which
         feeds it. An extra aj-hairline here produced TWO stacked sweeps for the
         same operation.
         The hairline is indeterminate on purpose: the batch is ONE request, so
         the browser cannot report per-file progress and a determinate bar would
         be a lie. The count is exposed to screen readers instead. -->
    <span v-if="progress" class="sr-only" role="status">
      Uploading {{ progress.done }} of {{ progress.total }} — {{ progress.label }}
    </span>

    <!-- Tree -->
    <div class="files-tree"
         role="tree" tabindex="0" :aria-busy="loading || ops.busy > 0"
         @keydown="onPanelKeydown">
      <!-- First paint with nothing cached AND the listing takes >300ms:
           ghost rows shaped like real tree rows (chevron + icon + name bar),
           depth-indented, staggered pulse. Never shown on a fast local
           fetch; deep-folder expands never enter this state. -->
      <div v-if="ghostRows" class="files-ghosts" aria-hidden="true">
        <div v-for="n in 6" :key="'fghost' + n" class="file-ghost"
             :style="{ '--i': n, paddingLeft: (8 + (n % 3) * 16) + 'px' }">
          <span class="file-ghost-chevron"></span>
          <span class="file-ghost-icon"></span>
          <span class="file-ghost-name"></span>
        </div>
      </div>

      <WsPanelEmpty v-else-if="visibleRows.length === 0 && !search"
                    icon="folder" label="No files yet" hint="Upload with the ↑ button above" />
      <!-- A search that matches nothing must SAY so: the rows branch below is
           suppressed while searching, so silence would read as "still loading". -->
      <WsPanelEmpty v-else-if="visibleRows.length === 0 && search && !searchPending"
                    icon="search" label="No matching files"
                    :hint="'Nothing matches \u201C' + search.trim() + '\u201D'" />

      <div v-else class="files-rows">
        <div v-for="row in visibleRows" :key="row.id" role="treeitem"
             :aria-expanded="row.kind === 'folder' ? row.open : undefined"
             :aria-selected="isRowSelected(row)"
             :aria-level="row.depth + 1"
             :data-drop-folder="row.kind === 'folder' ? row.path : undefined"
             tabindex="0"
             class="file-tree-item"
             :class="{ 'tree-row-in': row.kind === 'file', 'row-active': isRowSelected(row),
                       'drop-target': activeDropTargetPath === row.path }"
             :style="{ paddingLeft: (8 + row.depth * 16) + 'px' }"
             @click="onRowClick(row)"
             @keydown.enter.prevent="onRowClick(row)"
             @keydown.space.prevent="onRowClick(row)"
             @contextmenu="onRowContextMenu(row, $event)"
             :draggable="!isAppsRoot(row)"
             @dragstart="onDragStart(row, $event)"
             @dragend="clearDragState"
             @dragover="onDragOver(row, $event)"
             @dragleave="onRowDragLeave(row, $event)"
             @drop="onDrop(row, $event)">
          <!-- chevron (folders) -->
          <svg v-if="row.kind === 'folder'" class="ws-chev" :data-open="String(row.open)" viewBox="0 0 16 16" width="10" height="10"
               @click.stop="toggleFolder(row.path)"
               fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3.5l4.5 4.5L6 12.5" /></svg>
          <span v-else class="chev-slot"></span>
          <!-- icon -->
          <img v-if="isAppFolder(row) && !appIconErrors.has(row.path)" class="app-favicon"
               :src="appIconUrl(row)" alt="" @error="hideAppIcon(row.path)" @load="showAppIcon(row.path)" />
          <WsIcon v-else-if="row.kind === 'folder'" :name="isAppsRoot(row) ? 'objects-column' : 'folder'" :size="14" class="folder-icon" />
          <!-- dynamic file-type glyph: fileIcon art stays (registry has no per-type set) -->
          <svg v-else viewBox="0 0 24 24" width="18" height="18" fill="none" :class="iconColorOf(row.name)" v-html="iconSvgOf(row.name)"></svg>
          <span class="row-name">{{ isAppsRoot(row) ? 'Apps' : row.name }}</span>
          <!-- Search results are a FLAT list across the whole tree, so the bare
               name is ambiguous when two folders hold the same filename. -->
          <span v-if="row.fromSearch && row.path.includes('/')" class="row-dir">{{ row.path.slice(0, row.path.lastIndexOf('/')) }}</span>
          <button v-if="isAppFolder(row)" type="button" class="app-start" title="Start app"
                  @click.stop="startApp(row)">Start app</button>
          <span v-if="row.kind === 'file' && row.size" class="row-size">{{ formatBytes(row.size) }}</span>
          <!-- Explorer's "Move to <folder>" affordance: the highlighted row
               alone says WHERE, this says WHAT will happen. -->
          <span v-if="activeDropTargetPath === row.path && dropLabel" class="drop-label" aria-hidden="true">
            <svg viewBox="0 0 16 16" width="11" height="11" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M2 8h9M8 4.5L11.5 8 8 11.5" /></svg>
            {{ dropLabel }}
          </span>
          <!-- kebab opens the same menu on tap -->
          <button class="row-kebab" title="File options" @click.stop="onRowContextMenu(row, $event)" aria-label="File options">
            <svg viewBox="0 0 24 24" width="14" height="14" fill="currentColor"><circle cx="12" cy="5" r="1.6"/><circle cx="12" cy="12" r="1.6"/><circle cx="12" cy="19" r="1.6"/></svg>
          </button>
        </div>
      </div>
    </div>

    <!-- footer-portal: dialog hosts + the hidden file input, outside the
         scroll flow (dialogs Teleport to body themselves) -->
    <template #footer-portal>
      <input type="file" ref="fileInput" class="files-file-input" multiple @change="onFilesPicked" />
      <!-- Folder picker: `webkitdirectory` makes the input select a whole
           directory and gives every File a webkitRelativePath, which
           uploadFiles turns into real subfolders. It CANNOT share an element
           with the multi-file picker above — setting it makes the browser
           ignore `multiple` and pick a directory instead. -->
      <input type="file" ref="dirInput" class="files-file-input" webkitdirectory directory multiple
             @change="onFolderPicked" />
      <input type="file" ref="appIconInput" class="files-file-input" accept=".svg,image/svg+xml"
             @change="onAppIconPicked" />

      <!-- ONE WsMenu instance: row kebab, row right-click AND the panel
           background right-click all point at it.
           Teleported to body: the panel card uses transform, which makes
           position:fixed resolve against the PANEL instead of the viewport —
           so a menu near the bottom was clipped/mis-anchored. -->
      <Teleport to="body">
      <div v-if="menuOpen" class="files-menu-scrim" @click="menuOpen = false" @contextmenu.prevent="menuOpen = false"></div>
      <div v-if="menuOpen" ref="menuEl" class="files-menu" :style="menuPos" role="menu" aria-label="File actions">
        <template v-for="(item, idx) in menuItems" :key="idx">
          <div v-if="item.separator" class="files-menu-divider"></div>
          <button v-else class="files-menu-item" :class="{ danger: item.danger }" role="menuitem"
                  @click="onMenuItem(item)">
            <svg v-if="item.icon" viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path :d="item.icon"/></svg>
            {{ item.label }}
          </button>
        </template>
      </div>
      </Teleport>

      <!-- Edit-with-AI: ask what to change BEFORE the chat starts; the answer
           becomes the agent's brief in the anchored conversation. -->
      <WsDialog :open="editAiOpen" width="480px" @close="onEditAiClosed">
        <template #title>Edit with AI — {{ editAiTarget?.name || '' }}</template>
        <div class="editai-body">
          <div class="editai-target">
            <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path :d="ICON.editai"/></svg>
            <span>{{ isAppFolder(editAiTarget) ? 'App' : (editAiTarget?.kind === 'folder' ? 'Folder' : 'File') }} · <span class="editai-path">{{ editAiTarget?.path }}</span></span>
          </div>
          <label class="editai-label" for="editai-what">What would you like to change?</label>
          <textarea id="editai-what" v-model="editAiInstruction" rows="3" placeholder="e.g. Make the hero section dark and animate the cards on scroll…"
                    aria-label="What to change" class="editai-textarea"></textarea>
        </div>
        <template #footer>
          <WsButton variant="secondary" size="md" @click="editAiOpen = false">Cancel</WsButton>
          <WsButton variant="primary" size="md" @click="startEditAi">Start editing</WsButton>
        </template>
      </WsDialog>

      <PromptDialog ref="promptDialog" />
    </template>

    <!-- Upload progress: a small card pinned to the corner, like Drive's.
         Teleported because the panel card uses a transform, which would resolve
         position:fixed against the panel instead of the viewport. It lives INSIDE
         WsPanel so the component keeps ONE root element — a sibling teleport made
         it multi-root, which broke every `wrapper.trigger` on the panel. -->
    <Teleport to="body">
      <div v-if="progress" class="up-card" role="status" aria-live="polite">
        <div class="up-head">
          <span class="up-title ws-truncate">{{ uploadLabel }}</span>
          <!-- The percentage exists only while it is TRUE. During the server
               write there is no number to show, so none is shown. -->
          <span v-if="!uploadIndeterminate" class="up-pct">{{ uploadPct }}%</span>
        </div>
        <!-- Determinate whenever there is a real number: bytes during the
             upload, files written during the save. Only falls back to a sweep
             when the server gave no per-file signal. -->
        <div v-if="!uploadIndeterminate" class="up-track" :aria-valuenow="uploadPct" role="progressbar"
             aria-valuemin="0" aria-valuemax="100" :aria-label="uploadAria">
          <div class="up-fill" :style="{ width: uploadPct + '%' }"></div>
        </div>
        <div v-else class="up-track up-track-indeterminate" role="progressbar"
             aria-valuetext="Saving" :aria-label="uploadAria">
          <div class="up-sweep"></div>
        </div>
        <div class="up-sub ws-truncate">
          {{ uploadSaving ? 'Saving to your workspace' : progress.label }}
        </div>
      </div>
    </Teleport>
  </WsPanel>
</template>

<style scoped>
/* Upload progress card — bottom-right, above everything, non-interactive. */
.up-card {
  position: fixed; right: 16px; bottom: 16px; z-index: var(--ws-z-dropdown);
  width: 260px; padding: 10px 12px;
  background: var(--ws-surface); border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg); box-shadow: var(--ws-shadow-menu);
  pointer-events: none;
  animation: upIn var(--ws-dur-base) var(--ws-ease-out) both;
}
@keyframes upIn { from { opacity: 0; transform: translateY(6px); } to { opacity: 1; transform: none; } }
.up-head { display: flex; align-items: baseline; gap: 8px; margin-bottom: 6px; }
.up-title { flex: 1; min-width: 0; font-size: var(--ws-fs-12); font-weight: 600; color: var(--ws-ink); }
.up-pct { flex: none; font-size: var(--ws-fs-11); font-variant-numeric: tabular-nums; color: var(--ws-muted); }
.up-track { height: 4px; border-radius: 999px; background: var(--ws-surface-100); overflow: hidden; }
.up-fill { height: 100%; border-radius: 999px; background: var(--ws-primary); transition: width var(--ws-dur-base) var(--ws-ease-out); }
/* Phase 2: a sweeping segment, not a fake percentage. */
.up-track-indeterminate { position: relative; overflow: hidden; }
.up-sweep {
  position: absolute; inset-block: 0; width: 40%;
  border-radius: 999px; background: var(--ws-primary);
  animation: upSweep 1.1s var(--ws-ease-out) infinite;
}
@keyframes upSweep { from { inset-inline-start: -40%; } to { inset-inline-start: 100%; } }
@media (prefers-reduced-motion: reduce) { .up-sweep { animation: none; inset-inline-start: 30%; } }
.up-sub { margin-top: 5px; font-size: var(--ws-fs-11); color: var(--ws-muted); }
@media (max-width: 640px) { .up-card { left: 12px; right: 12px; width: auto; bottom: calc(12px + env(safe-area-inset-bottom, 0px)); } }

/* Search row: the input is bare (WsPanel provides the hairline frame). */
.files-search { flex: 1; min-width: 0; border: 0; background: none; padding: 0; font-size: var(--ws-fs-13); color: var(--ws-ink); outline: none; }
.files-search::placeholder { color: var(--ws-muted); }
.files-search-icon { color: var(--ws-muted); flex: none; }
@media (max-width: 640px) { .files-search { font-size: var(--ws-fs-16); } } /* iOS zoom-on-focus invariant */

/* Tree rows: hover tint slide, active = surface-100 on the open item. */
.files-tree { outline: none; }
/* The tree must FILL the panel body, not hug its rows.
   Without this the drop target was only as tall as the file list — one file
   meant a 34px dashed sliver, so dropping "anywhere in the panel" did not work
. `flex: 1` makes the target the whole
   body; `min-height: 100%` covers the case where the body is a plain block. */
.files-tree { flex: 1; min-height: 100%; }
.files-panel :deep(.ws-panel-body) { display: flex; flex-direction: column; }
.files-panel--native-drop {
  outline: 1.5px solid color-mix(in srgb, var(--ws-primary) 55%, transparent);
  outline-offset: -2px;
}
/* Drag highlight covers the whole panel, not just the list. */
/* Drop target = the FOLDER ROW under the pointer, Explorer-style. The old
   rule washed the whole tree violet, which said nothing about the destination
   and only reached the rows in view on a long list. */
.file-tree-item.drop-target {
  background: color-mix(in srgb, var(--ws-primary) 12%, transparent);
  outline: 1px solid color-mix(in srgb, var(--ws-primary) 55%, transparent);
  outline-offset: -1px;
  border-radius: var(--ws-radius-sm);
  color: var(--ws-ink);
}
/* NO decoration for empty space.
   Three attempts at a drop affordance all caused trouble: the tree-wide violet
   wash (reported as "first rows look selected"), a sticky hint that reflowed the
   list, and an inset frame that PERSISTED over the top of the list when a drag
   was cancelled — because dragleave does not fire for Esc or an outside drop.
   The frame is gone; `clearDragState` on dragend keeps the remaining state
   (row target, drop label) from sticking. */
.drop-label {
  display: inline-flex; align-items: center; gap: 4px; flex: none;
  margin-left: 6px; padding: 2px 7px;
  font-size: var(--ws-fs-11); font-weight: 500; white-space: nowrap;
  color: var(--ws-ink); background: var(--ws-surface);
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-sm);
  box-shadow: var(--ws-shadow-menu);
  pointer-events: none;
}

.files-rows { display: flex; flex-direction: column; gap: 2px; }
.file-tree-item {
  display: flex; align-items: center; gap: 8px;
  /* Rows are DRAGGABLE. Without this, starting a drag selects the text under
     the pointer instead — and because the rows are a contiguous block, a drag
     left a violet selection band over the top of the list that looked like
     "the first files are selected". Selecting a
     filename has no use here: the row is an affordance, not prose. */
  user-select: none;
  min-height: 34px; padding: 4px 8px 4px 8px;
  border-radius: var(--ws-radius-md); cursor: pointer;
  font-size: var(--ws-fs-13); color: var(--ws-muted);
  transition: background var(--ws-dur-fast) ease;
}
.file-tree-item:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.file-tree-item:active { background: var(--ws-primary-light); }
.file-tree-item.row-active { background: var(--ws-surface-100); color: var(--ws-ink); font-weight: 500; }
.file-tree-item:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; }
.chev-slot { width: 10px; flex: none; }
.folder-icon { color: var(--ws-muted); flex: none; }
.app-favicon { width: 16px; height: 16px; flex: none; object-fit: contain; }
.row-name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.row-dir {
  flex: none; max-width: 55%; overflow: hidden; text-overflow: ellipsis;
  white-space: nowrap; color: var(--ws-faint); font-size: var(--ws-fs-12);
}
.app-start {
  flex: none; padding: 2px 6px; border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-sm); background: var(--ws-surface);
  color: var(--ws-primary); font-size: var(--ws-fs-12); line-height: 1.25;
  white-space: nowrap; cursor: pointer;
}
.app-start:hover { background: var(--ws-primary-light); border-color: var(--ws-primary); }
.row-size { flex: none; font: 400 var(--ws-fs-12) var(--ws-font-mono); color: var(--ws-muted); }
.row-kebab {
  flex: none; width: 24px; height: 24px; display: grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-sm); background: none;
  color: var(--ws-muted); cursor: pointer;
  opacity: 0; transition: opacity var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.file-tree-item:hover .row-kebab, .file-tree-item:focus-within .row-kebab { opacity: 1; }
.row-kebab:hover { background: var(--ws-surface-150); color: var(--ws-ink); }
@media (hover: none) { .row-kebab { opacity: 1; } }

/* Row entrance when a folder expands (css-only stagger-free) */
.tree-row-in { animation: treeDrop .16s cubic-bezier(0.25, 0.8, 0.25, 1) both; }
@keyframes treeDrop { from { opacity: 0; transform: translateY(-3px); } to { opacity: 1; transform: none; } }

/* ── First-paint tree ghosts (same grammar as the sidebar) ──
   Shaped like a real tree row: chevron slot + type-icon + name bar; a slow
   staggered opacity pulse instead of a shimmer sweep. Reduced motion = a
   static 55% opacity row. */
.files-ghosts { padding: 12px 14px; }
.file-ghost {
  display: flex; align-items: center; gap: 8px;
  height: 32px; margin-bottom: 4px; border-radius: var(--ws-radius-md);
  animation: ghostPulse 2.4s ease-in-out calc(var(--i) * .18s) infinite;
}
.file-ghost-chevron { width: 12px; height: 12px; border-radius: var(--ws-radius-sm); background: var(--ws-surface-100); flex-shrink: 0; }
.file-ghost-icon { width: 16px; height: 16px; border-radius: var(--ws-radius-sm); background: var(--ws-surface-150); flex-shrink: 0; }
.file-ghost-name { flex: 0 1 auto; width: calc(70% - 2rem); }
.file-ghost-name::before { content: ''; display: block; height: 8px; border-radius: 999px; background: var(--ws-surface-100); }
@media (prefers-reduced-motion: reduce) {
  .file-ghost { animation: none; opacity: .55; }
  .tree-row-in { animation: none; }
}

/* ── context menu (WsMenu port; fixed-position card, menu shadow) ── */
.files-menu-scrim { position: fixed; inset: 0; z-index: calc(var(--ws-z-dropdown) - 1); }
.files-menu {
  position: fixed; z-index: var(--ws-z-dropdown);
  min-width: 220px; max-height: min(60vh, 420px); overflow-y: auto; overflow-x: hidden;
  background: var(--ws-surface);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg);
  box-shadow: var(--ws-shadow-menu);
  padding: 6px;
  animation: filesMenuIn var(--ws-dur-base) var(--ws-ease-out) both;
}
@keyframes filesMenuIn { from { opacity: 0; transform: translateY(-6px); } to { opacity: 1; transform: none; } }
.files-menu-divider { height: 1px; background: var(--ws-border); margin: 4px 0; }
.files-menu-item {
  width: 100%; display: flex; align-items: center; gap: 8px;
  padding: 8px 10px; background: none; border: 0; border-radius: var(--ws-radius-sm);
  text-align: left; font-size: var(--ws-fs-13); color: var(--ws-ink); cursor: pointer;
  transition: background var(--ws-dur-fast) ease;
}
.files-menu-item:hover { background: var(--ws-surface-50); }
.files-menu-item svg { color: var(--ws-muted); flex: none; }
.files-menu-item.danger { color: var(--ws-error); }
.files-menu-item.danger svg { color: var(--ws-error); }

.files-file-input { display: none; }

/* Edit-with-AI dialog body */
.editai-body { display: flex; flex-direction: column; gap: 10px; }
.editai-target { display: flex; align-items: center; gap: 8px; font-size: var(--ws-fs-12); color: var(--ws-muted); }
.editai-target svg { color: var(--ws-muted); flex: none; }
.editai-path { font-weight: 500; color: var(--ws-ink); overflow-wrap: anywhere; }
.editai-label { font-size: var(--ws-fs-11); font-weight: 600; text-transform: uppercase; letter-spacing: .05em; color: var(--ws-muted); }
.editai-textarea {
  width: 100%; resize: none; padding: 8px 12px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); line-height: 1.5;
  transition: border-color var(--ws-dur-fast) ease;
}
.editai-textarea::placeholder { color: var(--ws-muted); }
.editai-textarea:focus { border-color: var(--ws-primary); outline: none; }
</style>
