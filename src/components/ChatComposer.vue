<script setup>
import { ref, nextTick, watch, onMounted, onBeforeUnmount, computed, inject, useTemplateRef, useId } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { useSessionStore } from '../stores/session.js';
import PromptLibraryPanel from './PromptLibraryPanel.vue';
import { useRealtimeSpeech } from '../composables/useRealtimeSpeech.js';
import MicEqualizer from './MicEqualizer.vue';
import { useToast } from '../ui/toast.js';
import { useConfirm } from '../ui/confirm.js';
import { WsIcon, WsIconButton, WsMenu, WsMenuItem } from '../ui';
import ModelPickerMenu from './ModelPickerMenu.vue';
import { groupModelsByProvider } from '../utils/modelGroups.js';
import FileAttachmentChip from './FileAttachmentChip.vue';
import { keyedPersisted } from '../utils/persist.js';
import { usePromptLibrary, filterPrompts } from '../composables/usePromptLibrary.js';
import { parseSlashInput, findSlashCommand, filterSlashCommands, resolveEffortArg, resolveModelArg } from '../utils/slashCommands.js';
import { isDesktopNative, pickNativeFiles } from '../utils/api.js';
import { invoke } from '@tauri-apps/api/core';
import { nativeDragState } from '../composables/useNativeFileDrop.js';

const props = defineProps({
  disabled: { type: Boolean, default: false },
});

const chat = useChatStore();
const session = useSessionStore();
const shell = inject('ws-shell', null);
const isCloudSignedIn = computed(() => Boolean(
  session.user?.subject
  && session.user.subject !== 'local-provider'
  && !session.user.subject.startsWith('byok:'),
));
const confirmSvc = useConfirm();
const promptLib = usePromptLibrary();
const composerId = useId();

// ── Mobile keyboard lift (visualViewport) ───────────────────────────────
// On touch devices the on-screen keyboard covers the composer. Track the
// visual viewport offset and translate the composer up so the input stays
// visible; no fixed positioning hacks.
const kbOffset = ref(0);
let vvHandler = null;
onMounted(() => {
  const vv = window.visualViewport;
  if (!vv) return;
  // TOUCH-ONLY gate: this compensation exists for the on-screen keyboard.
  // A desktop PINCH-ZOOM also shrinks visualViewport.height — without a
  // gate the code read the zoomed viewport as a keyboard and translateY-ed
  // the composer out of its flex slot, floating it over the conversation
  //. (hover: none) + (pointer: coarse) = the
  // standard no-mouse device profile; fine pointers have no software
  // keyboard to compensate for.
  if (!window.matchMedia('(hover: none) and (pointer: coarse)').matches) return;
  // The window.innerHeight captured at MOUNT goes stale: on device rotation
  // the OS keyboard closes for the orientation change, innerHeight snaps to
  // the NEW portrait/landscape height, and comparing against the old base
  // reads the rotation as "keyboard covering Npx" — the composer floats
  // above its footer until the next keyboard open/close. Re-reading
  // innerHeight on EVERY resize/scroll event keeps the baseline current:
  // a keyboard-open frame is (innerHeight - vv.height) > threshold no
  // matter what orientation produced the pair.
  vvHandler = () => {
    const covered = Math.max(0, window.innerHeight - vv.height - vv.offsetTop);
    kbOffset.value = covered > 120 ? covered : 0;   // ignore toolbars' minor resizes
  };
  vv.addEventListener('resize', vvHandler);
  vv.addEventListener('scroll', vvHandler);
});
onBeforeUnmount(() => {
  const vv = window.visualViewport;
  if (vv && vvHandler) { vv.removeEventListener('resize', vvHandler); vv.removeEventListener('scroll', vvHandler); }
  // Mid-dictation unmount: the liveText watcher survives otherwise and keeps
  // writing into the dead composer + toasting on every store change.
  if (stopWatchLive) { stopWatchLive(); stopWatchLive = null; }
  if (rts.listening.value) { rts.stopListening().catch(() => {}); }
  if (box.value?._raf) {
    cancelAnimationFrame(box.value._raf);
    box.value._raf = null;
  }
});
const composerStyle = computed(() => kbOffset.value ? { transform: `translateY(-${kbOffset.value}px)` } : {});

// ── Per-chat model override ─────────────────────────────────────────────────
const isAgenticModel = (m) => String(m?.category || '').trim().toLowerCase() === 'agentic';
const selectableModels = computed(() =>
  (chat.modelCatalog || []).filter((m) => isAgenticModel(m) || (!m.official && !m.category) || m.id === chat.model),
);
const activeModelRow = computed(() => selectableModels.value.find((m) => m.id === chat.model) || null);
const activeModelLabel = computed(() => {
  if (activeModelRow.value) return activeModelRow.value.displayName || activeModelRow.value.id;
  return chat.model || 'Model';
});
const modelIsOverridden = computed(() => Boolean(chat.modelOverride));
function selectModel(modelId) {
  chat.setModelOverride(modelId);
}

// ── Reasoning effort (per-run) ──────────────────────────────────────────────
// Shown only when the CURRENT model's catalog row is effortSwitchable (o-series
// / gpt-5 reasoning families etc.). Cycles off → low → high → max → default.
// 'off' sends reasoning_effort=disable upstream (explicit reasoning kill
// switch — each provider maps it to its own thinking-off); null = default.
const effortAvailable = computed(() => (chat.modelCatalog || []).some((m) => m.id === chat.model && m.effortSwitchable));
// A MENU, not a cycle button: cycling forced a click-through of every value to
// reach one, and the label never showed what else was available.
const EFFORT_OPTIONS = [
  { value: null, label: 'Default', hint: 'Model decides' },
  { value: 'off', label: 'Off', hint: 'No reasoning' },
  { value: 'low', label: 'Low', hint: 'Fastest' },
  { value: 'high', label: 'High', hint: 'More careful' },
  { value: 'max', label: 'Max', hint: 'Slowest, deepest' },
];
function setEffort(value) { chat.reasoningEffort = value; }
const effortLabel = computed(() => {
  const found = EFFORT_OPTIONS.find((o) => o.value === (chat.reasoningEffort ?? null));
  return found ? found.label : String(chat.reasoningEffort);
});
const effortIsDefault = computed(() => !chat.reasoningEffort);
const sending = ref(false);
// Dictation: MediaRecorder → /api/speech/transcribe → text lands in the
// composer. Toasts report failures; the mic button itself flips state.
const toast = useToast();
// Realtime STT ONLY (per product decision): WS streaming bridge, parakeet-
// realtime. No whisper fallback — dial failure surfaces as an error toast,
// never a downgrade to the batch pipeline.
const rts = useRealtimeSpeech();
async function toggleMic() {
  // ── STOP ──
  if (rts.listening.value) {
    if (stopWatchLive) { stopWatchLive(); stopWatchLive = null; }
    try {
      // `full` is the WHOLE dictation for this session. The box currently
      // reads `baseline + liveText`, so replace that span rather than appending
      // `full` again (appending duplicated everything the live paint already
      // showed).
      const full = await rts.stopListening();
      if (full) {
        const base = liveBaseline.value.replace(/\s+$/, '');
        text.value = base ? base + ' ' + full : full;
        onInput({ target: { value: text.value } });
      }
      liveTail.value = '';
    } catch { /* composable never rejects on stop */ }
    return;
  }
  // ── START (realtime only) ──
  liveBaseline.value = text.value;
  liveTail.value = '';
  rts.failing.value = null;
  try {
    await rts.startListening();
    // Live paint + failure surface: dial errors set rts.failing mid-session;
    // the watcher stops its own watch (no restart storm) and toasts once.
    stopWatchLive = watch([rts.liveText, rts.failing], ([t, f]) => {
      if (f) {
        toast.add({ severity: 'error', summary: 'Dictation stopped', detail: f, life: 6000 });
        if (stopWatchLive) { stopWatchLive(); stopWatchLive = null; }
        liveTail.value = '';
        return;
      }
      liveTail.value = t;
      const b = liveBaseline.value;
      const joined = (b ? b.replace(/\s+$/, '') + ' ' : '') + t;
      if (text.value !== joined) {
        text.value = joined.trimStart();
        onInput({ target: { value: text.value } });
      }
      nextTick(() => { if (box.value) box.value.scrollTop = box.value.scrollHeight; });
    });
  } catch (e) {
    // Dial-time failure — NO batch-STT fallback per product decision.
    //
    // Surface the ACTUAL reason. The composable already distinguishes
    // "not supported in this browser", "Realtime endpoint unreachable",
    // "Realtime dial timed out" and a mic-permission rejection; replacing all
    // of them with "please try again" told the user to retry a condition that
    // retrying cannot fix (a missing model, a denied microphone, an
    // unsupported browser).
    const raw = e?.message || '';
    let detail = raw || 'Realtime speech could not start.';
    if (/permission|denied|NotAllowed/i.test(raw)) {
      detail = 'Microphone access was blocked. Allow microphone access for AjelixCode in Windows Settings and try again.';
    } else if (/unreachable|timed out/i.test(raw)) {
      detail = 'Could not reach the speech service. Check your connection and try again.';
    } else if (!raw) {
      detail = 'Realtime speech could not start. Please try again.';
    }
    toast.add({ severity: 'error', summary: 'Dictation unavailable', detail, life: 6000 });
  }
}

const liveTail = ref('');
const liveBaseline = ref('');
let stopWatchLive = null;

const box = useTemplateRef('box');

// ── Draft persistence ──────────────────────────────────────────────────
// The composer's text lived only in a component ref, so ANY reload lost it —
// and reloads are not hypothetical: the BFF re-challenges to /api/auth/login
// when an access token expires mid-send (api.js navigates on 401), so a user
// who typed a long prompt could lose it by pressing Send.
//
// Per-chat shards (keyedPersisted) rather than one key: switching chats must
// not leak a half-written message into another conversation, and each chat
// keeps its own draft. Cleared on successful send.
const drafts = keyedPersisted('aj.drafts.');
const text = ref('');

watch(() => chat.chatId, (id) => {
  // Hydrate the shard for the chat now on screen. The previous chat's text is
  // already on disk (the write watch below is flush:'sync').
  drafts.use(id || 'new');
  text.value = drafts.state.value.text || '';
  nextTick(() => autosize());
}, { immediate: true });

// SYNCHRONOUS, deliberately. A default (pre) watcher defers to the next flush,
// and submit() changes TWO things in one tick: `text` → '' and (via the send)
// `chat.chatId` → the new server id. The chatId watcher re-points `drafts` at
// the new shard FIRST, so the deferred '' write landed on the NEW key while the
// OLD key kept the sent text — which a refresh then restored as a draft
//.
// Writing on the same tick keeps the shard in step with the key it belongs to.
watch(text, (v) => {
  if (!drafts.activeKey) return;
  drafts.state.value = { ...drafts.state.value, text: v };
}, { flush: 'sync' });

function autosize() {
  if (!box.value) return;
  box.value.style.height = 'auto';
  box.value.style.height = Math.min(box.value.scrollHeight, 240) + 'px';
}
function onInput(e) {
  text.value = e.target.value;
  // RAF-batched autosize — one layout per frame instead of per keystroke
  const element = box.value;
  if (element._raf) return;
  element._raf = requestAnimationFrame(() => {
    element._raf = null;
    if (box.value === element) autosize();
  });
}

function onPaste(e) {
  const items = e.clipboardData && e.clipboardData.files;
  if (!items || items.length === 0) return;
  // Any clipboard FILE attaches (image / CSV / PDF…); text pastes are left
  // to the native path (no preventDefault unless we consume the payload).
  e.preventDefault();
  chat.acceptFiles(items);
}

function onKeydown(e) {
  if (e.key === 'Tab' && e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey) {
    e.preventDefault();
    chat.toggleRunMode();
    return;
  }
  if (slashMenuOpen.value && slashItems.value.length > 0) {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      slashActiveIdx.value = (slashActiveIdx.value + 1) % slashItems.value.length;
      return;
    }
    if (e.key === 'ArrowUp') {
      e.preventDefault();
      slashActiveIdx.value = (slashActiveIdx.value - 1 + slashItems.value.length) % slashItems.value.length;
      return;
    }
    if (e.key === 'Tab' && !e.altKey && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      autocompleteSlashItem(slashItems.value[slashActiveIdx.value]);
      return;
    }
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      slashDismissed.value = true;
      return;
    }
    if (e.key === 'Enter' && !e.altKey && !e.ctrlKey && !e.shiftKey && !e.metaKey) {
      e.preventDefault();
      void runSlashItem(slashItems.value[slashActiveIdx.value]);
      return;
    }
  }
  if (e.key === 'Enter' && !e.altKey && !e.ctrlKey && !e.shiftKey && !e.metaKey) {
    e.preventDefault();
    submit();
  }
}
// Esc = stop generating (item #7). Composer-scoped so Esc inside OTHER
// overlays (lightbox, dialogs — which stop propagation on themselves) is
// never hijacked; armed only while a run streams.
function onComposerEsc(e) {
  if (e.key !== 'Escape') return;
  if (slashMenuOpen.value) {
    e.preventDefault();
    slashDismissed.value = true;
    return;
  }
  if (!chat.isStreaming) return;
  e.preventDefault();
  chat.cancelStream();
}
function onRootKeydown(e) { onComposerEsc(e); }

// ── Prompt library wiring ──
const composerRoot = useTemplateRef('composerRoot');
const promptPanel = useTemplateRef('promptPanel');
function openPrompts(e, opts) {
  promptPanel.value?.open(e ?? { target: composerRoot.value }, opts);
}

// ── Native slash command palette ────────────────────────────────────────
// Typing `/` at the start of the composer shows built-in harness commands
// (`/plan`, `/code`, `/rewind`, `/effort`, `/new`, `/changes`, `/workspace`,
// `/skills`, `/prompts`) plus matching saved prompts, filtered live as you
// type. Mid-word slashes (`https://`, `and/or`) never trigger it.
const slashDismissed = ref(false);
const slashActiveIdx = ref(0);
const slashParsed = computed(() => parseSlashInput(text.value));

const slashCommandItems = computed(() => {
  const parsed = slashParsed.value;
  if (!parsed) return [];
  // Live model picker when typing `/model <query>`
  if (parsed.command === 'model' && parsed.hasSpace) {
    const q = parsed.args.toLowerCase();
    const rows = [];
    if (modelIsOverridden.value && (!q || 'default'.includes(q) || 'reset'.includes(q))) {
      rows.push({
        kind: 'model',
        key: 'model:__default',
        modelId: null,
        name: 'Agent default',
        description: 'Reset per-chat model override',
        icon: 'undo',
        badge: '',
      });
    }
    for (const g of groupModelsByProvider(selectableModels.value, q)) {
      for (const m of g.models) {
        const label = m.displayName || m.id;
        rows.push({
          kind: 'model',
          key: `model:${m.id}`,
          modelId: m.id,
          name: label,
          description: g.provider,
          icon: 'sparkles',
          badge: m.id === chat.model ? 'Active' : '',
        });
      }
    }
    return rows.slice(0, 10);
  }
  if (parsed.hasSpace) return [];
  return filterSlashCommands(parsed.command, { effortAvailable: effortAvailable.value }).map((cmd) => {
    let badge = '';
    if (cmd.name === 'plan' && chat.runMode === 'plan') badge = 'Active';
    else if (cmd.name === 'code' && chat.runMode !== 'plan') badge = 'Active';
    else if (cmd.name === 'model' && activeModelLabel.value) badge = activeModelLabel.value;
    else if (cmd.name === 'rewind' && chat.checkpoints.length) badge = String(chat.checkpoints.length);
    else if (cmd.name === 'effort' && !effortIsDefault.value) badge = effortLabel.value;
    return { kind: 'command', key: `cmd:${cmd.name}`, ...cmd, badge };
  });
});

const slashPromptItems = computed(() => {
  const parsed = slashParsed.value;
  if (!parsed || parsed.hasSpace) return [];
  const pool = [...(promptLib.mine.value || []), ...(promptLib.shared.value || [])];
  return filterPrompts(pool, parsed.command)
    .slice(0, 6)
    .map((entry) => ({
      kind: 'prompt',
      key: `prompt:${entry.id}`,
      name: entry.title,
      description: (entry.body || '').split('\n')[0] || '',
      icon: 'comment',
      entry,
    }));
});

const slashItems = computed(() => [...slashCommandItems.value, ...slashPromptItems.value]);
const slashMenuOpen = computed(() => {
  const parsed = slashParsed.value;
  if (!parsed || slashDismissed.value || slashItems.value.length === 0) return false;
  return !parsed.hasSpace || parsed.command === 'model';
});

watch(text, (val, old) => {
  if (val !== old) slashDismissed.value = false;
  if (slashParsed.value && !slashParsed.value.hasSpace) {
    promptLib.ensureLoaded(chat.activeProject?.orgId ?? null);
  }
});
watch(slashItems, (list) => {
  if (slashActiveIdx.value >= list.length) slashActiveIdx.value = 0;
});

function openDockPanel(panelName) {
  if (!shell) return;
  if (shell.dockPanel.value !== panelName) shell.openDock(panelName);
}

function autocompleteSlashItem(item) {
  if (!item) return;
  if (item.kind === 'prompt') {
    onPromptPick(item.entry);
    return;
  }
  const suffix = item.args ? ' ' : '';
  text.value = `/${item.name}${suffix}`;
  nextTick(() => {
    autosize();
    if (box.value) {
      box.value.focus();
      const end = text.value.length;
      box.value.setSelectionRange(end, end);
    }
  });
}

async function runSlashItem(item) {
  if (!item) return;
  if (item.kind === 'prompt') {
    onPromptPick(item.entry);
    return;
  }
  if (item.kind === 'model') {
    selectModel(item.modelId);
    text.value = '';
    if (box.value) box.value.style.height = 'auto';
    toast.add({
      severity: 'info',
      summary: 'Model switched',
      detail: item.modelId ? `Using ${item.name} for this chat.` : `Reverted to ${activeModelLabel.value}.`,
      life: 2500,
    });
    if (box.value) box.value.focus();
    return;
  }
  // `/effort` and `/model` need an argument, so selecting them autocompletes with a trailing space.
  if (item.name === 'effort' || item.name === 'model') {
    autocompleteSlashItem(item);
    return;
  }
  text.value = '';
  if (box.value) box.value.style.height = 'auto';
  await executeSlashCommand(item.name, '');
  if (box.value) box.value.focus();
}

async function executeSlashCommand(name, args) {
  switch (name) {
    case 'plan': {
      chat.setRunMode('plan');
      toast.add({ severity: 'info', summary: 'Plan mode', detail: 'Read-only analysis enabled (Shift+Tab for Code).', life: 2500 });
      return args ? { sendText: args } : { handled: true };
    }
    case 'code': {
      chat.setRunMode('code');
      toast.add({ severity: 'info', summary: 'Code mode', detail: 'Agent can edit files and run commands.', life: 2500 });
      return args ? { sendText: args } : { handled: true };
    }
    case 'new': {
      chat.newChat();
      toast.add({ severity: 'info', summary: 'New conversation', detail: 'Started a fresh session.', life: 2000 });
      return { handled: true };
    }
    case 'changes': {
      openDockPanel('changes');
      return { handled: true };
    }
    case 'workspace': {
      openDockPanel('files');
      return { handled: true };
    }
    case 'skills': {
      openDockPanel('skills');
      return { handled: true };
    }
    case 'prompts': {
      nextTick(() => openPrompts({ target: composerRoot.value }));
      return { handled: true };
    }
    case 'model': {
      const resolved = resolveModelArg(args, selectableModels.value);
      if (resolved === undefined) {
        const names = selectableModels.value.slice(0, 5).map((m) => m.displayName || m.id).join(', ');
        toast.add({
          severity: 'info',
          summary: 'Usage: /model <name|default>',
          detail: names ? `Available: ${names}` : 'No models available.',
          life: 4000,
        });
        return { handled: true };
      }
      if (resolved === null) {
        selectModel(null);
        toast.add({ severity: 'info', summary: 'Model reset', detail: `Using agent default (${activeModelLabel.value}).`, life: 2500 });
      } else {
        selectModel(resolved.id);
        toast.add({ severity: 'info', summary: 'Model switched', detail: `Using ${resolved.displayName || resolved.id} for this chat.`, life: 2500 });
      }
      return { handled: true };
    }
    case 'effort': {
      if (!effortAvailable.value) {
        toast.add({ severity: 'warn', summary: 'Reasoning effort', detail: 'The active model does not support effort switching.', life: 3500 });
        return { handled: true };
      }
      const resolved = resolveEffortArg(args);
      if (resolved === undefined) {
        toast.add({ severity: 'info', summary: 'Usage: /effort <level>', detail: 'Valid levels: default, off, low, medium, high, max.', life: 4000 });
        return { handled: true };
      }
      setEffort(resolved);
      toast.add({ severity: 'info', summary: 'Reasoning effort', detail: `Set to ${effortLabel.value}.`, life: 2500 });
      return { handled: true };
    }
    case 'compact': {
      if (!chat.chatId) {
        toast.add({ severity: 'info', summary: 'Nothing to compact', detail: 'Start a conversation before compacting context.', life: 3000 });
        return { handled: true };
      }
      if (chat.isStreaming || chat.compacting) {
        toast.add({ severity: 'info', summary: chat.compacting ? 'Compacting…' : 'Run in progress', detail: 'Wait for the current action to finish before compacting.', life: 3500 });
        return { handled: true };
      }
      chat.compacting = true;
      try {
        const res = await invoke('chat_compact', { chatId: chat.chatId, model: chat.model || null });
        if (res?.compacted) {
          await chat.loadHistory(chat.chatId);
          if (res.afterTokens > 0) {
            chat.activeContextUsage = {
              ...(chat.activeContextUsage || {}),
              promptTokens: res.afterTokens,
              cachedTokens: 0,
            };
          }
          toast.add({
            severity: 'success',
            summary: 'Context compacted',
            detail: `${formatCompactTokens(res.beforeTokens)} → ${formatCompactTokens(res.afterTokens)} tokens (${res.messagesCompacted} turns summarized).`,
            life: 4500,
          });
        } else {
          toast.add({ severity: 'info', summary: 'Nothing to compact', detail: res?.reason || 'Conversation is already compact.', life: 3000 });
        }
      } catch (e) {
        toast.add({ severity: 'error', summary: 'Compaction failed', detail: typeof e === 'string' ? e : (e?.message || 'Could not compact context.'), life: 5000 });
      } finally {
        chat.compacting = false;
      }
      return { handled: true };
    }
    case 'rewind': {
      if (!chat.chatId) {
        toast.add({ severity: 'info', summary: 'No checkpoints', detail: 'Start a session with edits before rewinding.', life: 3000 });
        return { handled: true };
      }
      const list = await chat.loadCheckpoints(chat.chatId);
      if (!list.length) {
        toast.add({ severity: 'info', summary: 'No checkpoints', detail: 'No pre-turn file checkpoints recorded for this chat yet.', life: 3000 });
        return { handled: true };
      }
      openDockPanel('changes');
      const latest = list[0];
      confirmSvc.require({
        header: 'Rewind workspace files',
        message: 'Restore workspace files to the latest pre-turn checkpoint?',
        acceptLabel: 'Rewind',
        rejectLabel: 'Cancel',
        accept: async () => {
          try {
            await chat.rewindToCheckpoint(latest.turnId);
            toast.add({ severity: 'success', summary: 'Rewound', detail: 'Workspace files restored to checkpoint.', life: 3000 });
          } catch (e) {
            toast.add({ severity: 'error', summary: 'Rewind failed', detail: e?.message || 'Could not restore checkpoint.', life: 5000 });
          }
        },
      });
      return { handled: true };
    }
    default:
      return null;
  }
}

// pick = insert the prompt into the composer (never auto-send — AI chat
// apps that auto-send feel like a trap; insert-only is safer).
function onPromptPick(entry) {
  if (!entry) return;
  text.value = entry.body;
  slashDismissed.value = true;
  nextTick(() => {
    autosize();
    if (box.value) {
      box.value.focus();
      const end = text.value.length;
      box.value.setSelectionRange(end, end);
    }
  });
}

async function submit() {
  if (sending.value || props.disabled || chat.compacting) return;
  if (!text.value.trim() && chat.pendingFiles.length === 0) return;
  sending.value = true;
  let t = text.value;
  text.value = '';
  if (box.value) { box.value.style.height = 'auto'; }
  try {
    // Handle built-in slash commands (`/plan`, `/code`, `/rewind`, `/effort`,
    // `/new`, `/changes`, `/workspace`, `/skills`, `/prompts`). Commands like
    // `/plan refactor auth` switch mode AND fall through with `sendText`.
    const parsed = parseSlashInput(t);
    if (parsed && findSlashCommand(parsed.command)) {
      const outcome = await executeSlashCommand(parsed.command, parsed.args);
      if (outcome?.sendText) {
        t = outcome.sendText;
      } else {
        return;
      }
    }
    if (chat.isStreaming) {
      // ── GRACEFUL STEER + FIFO FOLLOW-UP ────────────────────────────────
      // The current response/tool batch completes, then this run closes at the
      // next loop boundary. Each queued message drains ONE AT A TIME through
      // the ordinary sendMessage path, so every user turn has an agent run
      // before the next queued turn starts.
      // Attachments can't ride a steer (they belong to an idle composer), so
      // that case still restores the text and says why.
      if (chat.pendingFiles.length === 0) {
        const queued = await chat.steer(t);
        if (queued) {
          toast.add({
            severity: 'info',
            summary: 'Steering',
            detail: queued.started
              ? 'The previous run had already finished — starting your message now.'
              : 'The current action will finish, then your message will start a new run.',
            life: 3500,
          });
        } else {
          // Queue full or transport failure: never silently discard the text.
          text.value = t;
          toast.add({ severity: 'warn', summary: 'Not queued', detail: chat.error || 'Please try again.', life: 5000 });
        }
      } else {
        toast.add({ severity: 'warn', summary: 'Still streaming', detail: 'Attachments need an idle composer — the text was kept in the input.', life: 5000 });
        text.value = t;
      }
    } else {
      chat.sendMessage(t);
    }
  } finally {
    sending.value = false;
    if (box.value) box.value.focus();
  }
}

async function onAttachClick(e) {
  if (!isDesktopNative()) return;
  e.preventDefault();
  try {
    const paths = await pickNativeFiles({ multiple: true, title: 'Attach files' });
    if (paths.length) await chat.acceptNativePaths(paths);
  } catch (err) {
    toast.add({ severity: 'error', summary: 'Could not attach files', detail: err?.message || 'File picker failed.', life: 5000 });
  }
}

// Programmatic focus entry-point (new-conversation flow calls this after the
// reset so the user can type immediately — desktop AND phone).
function focusComposer() {
  nextTick(() => { if (box.value && !props.disabled) box.value.focus(); });
}
defineExpose({ focusComposer });

// ── Live context-window ring meter ──
const CTX_RING_R = 6;
const CTX_RING_C = 2 * Math.PI * CTX_RING_R;
function formatCompactTokens(n) {
  if (!n || n <= 0) return '0';
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(n >= 10_000_000 ? 0 : 1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(n >= 100_000 ? 0 : 1)}K`;
  return String(Math.round(n));
}
const contextMeter = computed(() => {
  const usage = chat.activeContextUsage;
  if (!usage || !usage.promptTokens || usage.promptTokens <= 0) return null;
  const limit = chat.activeContextWindow || 200_000;
  const ratio = Math.min(1, usage.promptTokens / limit);
  const pct = Math.min(100, Math.round((usage.promptTokens / limit) * 100));
  const compactAt = shell?.autoCompactionPercent?.value ?? 90;
  const cached = usage.cachedTokens || 0;
  const cachePct = cached > 0
    ? (cached >= usage.promptTokens ? '100' : ((cached / usage.promptTokens) * 100).toFixed(1))
    : null;
  const level = pct >= compactAt ? 'high' : pct >= Math.max(40, compactAt - 20) ? 'warn' : 'ok';
  const dashOffset = CTX_RING_C * (1 - ratio);
  return {
    pct,
    compactAt,
    level,
    dashOffset,
    usedLabel: formatCompactTokens(usage.promptTokens),
    limitLabel: formatCompactTokens(limit),
    cachedLabel: cached > 0 ? formatCompactTokens(cached) : null,
    cachePct,
  };
});
const ctxMeterRef = useTemplateRef('ctxMeterRef');
const ctxPopOpen = ref(false);
const ctxPopStyle = ref({});
function openCtxPop() {
  const el = ctxMeterRef.value;
  if (!el) return;
  const r = el.getBoundingClientRect();
  ctxPopStyle.value = {
    position: 'fixed',
    right: `${Math.max(8, window.innerWidth - r.right)}px`,
    bottom: `${window.innerHeight - r.top + 8}px`,
  };
  ctxPopOpen.value = true;
}
function closeCtxPop() {
  ctxPopOpen.value = false;
}
</script>

<template>
  <div ref="composerRoot" class="composer-lift" :style="composerStyle"
       @keydown.esc="onRootKeydown">
    <!-- Native slash command palette: anchored cleanly above the composer,
         filtering built-in commands + saved prompts as you type. -->
    <div v-if="slashMenuOpen" class="ws-slash-menu" role="listbox" aria-label="Slash commands">
      <button v-for="(item, idx) in slashItems" :key="item.key"
              type="button"
              role="option"
              class="ws-slash-row"
              :class="{ 'ws-slash-row--active': idx === slashActiveIdx }"
              :aria-selected="idx === slashActiveIdx"
              @mouseenter="slashActiveIdx = idx"
              @mousedown.prevent="runSlashItem(item)">
        <WsIcon :name="item.icon" :size="13" class="ws-slash-ico" />
        <span class="ws-slash-name">
          <template v-if="item.kind === 'command'">/{{ item.name }}<span v-if="item.args" class="ws-slash-args"> {{ item.args }}</span></template>
          <template v-else>{{ item.name }}</template>
        </span>
        <span v-if="item.badge" class="ws-slash-badge">{{ item.badge }}</span>
        <span class="ws-slash-desc ws-truncate">{{ item.description }}</span>
      </button>
    </div>

    <!-- Mockup .input-container: flat surface, hairline border, whisper
         shadow, ONE accent focus (focus-within border primary). -->
    <div class="ws-composer"
         data-drop-zone="composer"
         :class="[rts.listening.value ? 'ws-composer--listening' : '', chat.runMode === 'plan' ? 'ws-composer--plan' : '', nativeDragState.active && nativeDragState.zone === 'composer' ? 'ws-composer--drop' : '']">

      <!-- Named slot: the live status line renders here while the agent
           works — visually fused with the composer card (inherits its
           border, radius, shadow, focus ring). -->
      <slot name="status" />

      <!-- Attachment chips: ONE horizontal row per file — 32px thumb (or the
           file-type art), then the name, then a status glyph. A chip is a
           NAME-shaped object, so it must be name-shaped; the previous 48px
           square stacked icon + name + status and could not fit them (56.2px
           of content in a 48px box with no overflow clip), so the label
           overlapped the icon and the status text.
           Geometry is now driven by the type scale, not by a fixed square. -->
      <div v-if="chat.pendingFiles.length" class="ws-attach-row">
        <FileAttachmentChip v-for="pf in chat.pendingFiles" :key="pf.previewUrl || pf.filename"
                            :file="pf" removable @remove="chat.removePendingFile(pf)" />
      </div>

      <!-- Input + actions on ONE surface (keep input and actions on the same plane, no internal divider) -->
      <div class="ws-composer-pad">
        <textarea
          ref="box"
          :id="composerId"
          :value="text"
          rows="1"
          :placeholder="chat.runMode === 'plan' ? 'Plan changes (read-only · Shift+Tab for Code)' : 'Let\'s start coding'"
          aria-label="Message the agent"
          class="ws-prompt-area"
          :disabled="disabled"
          @input="onInput"
          @paste="onPaste"
          @keydown="onKeydown"
        ></textarea>
      </div>

      <div class="ws-actions">
        <div class="ws-actions-group">
          <!-- [1] attachment: file chooser, all platforms (sr-only input;
               the label itself is the 28px WsIconButton-shaped target) -->
          <label class="ws-iconbtn-label" aria-label="Attach files" title="Attach files">
            <input type="file" class="sr-only" multiple
                   @click="onAttachClick"
                   @change="(e) => { chat.acceptFiles(e.target.files); e.target.value = ''; }" />
            <WsIcon name="paperclip" :size="14" />
          </label>
          <!-- [2] prompt library (also via "/" on the composer) -->
          <button type="button"
                  class="ws-iconbtn-label ws-tool-btn"
                  title="Prompt library" aria-label="Open prompt library"
                  @click="openPrompts($event)">
            <WsIcon name="comment" :size="14" aria-hidden="true" />
          </button>
          <!-- Mode toggle: Code (read/write) vs Plan (strict read-only
               analysis enforced in Rust). Same quiet word control as effort;
               Shift+Tab toggles without leaving the keyboard. -->
          <button type="button"
                  class="ws-effort"
                  :class="chat.runMode === 'plan' ? 'ws-effort--on' : ''"
                  :aria-pressed="chat.runMode === 'plan'"
                  :title="chat.runMode === 'plan' ? 'Plan mode (read-only) — Shift+Tab to switch to Code' : 'Code mode (read/write) — Shift+Tab to switch to Plan'"
                  @click="chat.toggleRunMode()">
            {{ chat.runMode === 'plan' ? 'Plan' : 'Code' }}
          </button>
          <!-- Per-chat model override: searchable, provider-grouped (Ajelix first). -->
          <ModelPickerMenu
            v-if="selectableModels.length > 0"
            :models="selectableModels"
            :model-value="chat.model"
            :allow-reset="modelIsOverridden"
            align="left"
            @select="selectModel"
          >
            <template #trigger="{ toggle: tgl, open: mo }">
              <button type="button" @click="tgl"
                      class="ws-effort ws-model-pill"
                      :class="modelIsOverridden ? 'ws-effort--on' : ''"
                      :aria-expanded="mo"
                      :title="modelIsOverridden ? `Model override: ${activeModelLabel} (this chat only)` : `Model: ${activeModelLabel}`"
                      aria-label="Switch AI model">
                <span class="ws-model-pill-label">{{ activeModelLabel }}</span>
                <WsIcon name="chevron-down" :size="11" class="ws-model-pill-chev" />
              </button>
            </template>
          </ModelPickerMenu>
          <button v-else
                  type="button"
                  class="ws-effort ws-model-pill ws-model-pill--empty"
                  title="No models available — open provider settings"
                  aria-label="No models configured. Open provider settings"
                  @click="shell?.openSettings?.('providers')">
            <span class="ws-model-pill-label">No models · Configure</span>
          </button>
          <!-- Reasoning effort: a WORD, not an icon button. The neighbouring
               controls are 28px glyph targets; a labelled pill with a glyph and
               a caret read as a third control type in a row that has one.
               Only effort-switchable models (o-series/gpt-5) show it. -->
          <WsMenu v-if="effortAvailable" align="left">
            <template #trigger="{ toggle: tgl, open: mo }">
              <button type="button" @click="tgl"
                      class="ws-effort"
                      :class="!effortIsDefault ? 'ws-effort--on' : ''"
                      :aria-expanded="mo"
                      :title="`Reasoning effort: ${effortLabel}`"
                      aria-label="Reasoning effort">
                {{ effortLabel }}
              </button>
            </template>
            <template #default="{ close }">
              <WsMenuItem v-for="opt in EFFORT_OPTIONS" :key="opt.label"
                          @click="close(); setEffort(opt.value)">
                <span class="ws-effort-opt">
                  <span class="ws-effort-opt-label">{{ opt.label }}</span>
                  <span class="ws-effort-opt-hint">{{ opt.hint }}</span>
                </span>
                <template #trailing>
                  <WsIcon v-if="(chat.reasoningEffort ?? null) === opt.value" name="check" :size="12" />
                </template>
              </WsMenuItem>
            </template>
          </WsMenu>
        </div>

        <div class="ws-actions-group">
          <!-- Live context-window fill ring (only shown once the chat has usage) -->
          <div v-if="contextMeter"
               ref="ctxMeterRef"
               class="ws-ctx-meter"
               :class="`ws-ctx-meter--${contextMeter.level}`"
               tabindex="0"
               role="status"
               :aria-label="`Context ${contextMeter.pct}% full: ${contextMeter.usedLabel} of ${contextMeter.limitLabel} tokens`"
               @mouseenter="openCtxPop"
               @mouseleave="closeCtxPop"
               @focus="openCtxPop"
               @blur="closeCtxPop">
            <svg class="ws-ctx-ring" width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
              <circle class="ws-ctx-ring-track" cx="8" cy="8" :r="CTX_RING_R" />
              <circle class="ws-ctx-ring-fill" cx="8" cy="8" :r="CTX_RING_R"
                      :stroke-dasharray="CTX_RING_C"
                      :stroke-dashoffset="contextMeter.dashOffset" />
            </svg>
            <span class="ws-ctx-pct">{{ contextMeter.pct }}%</span>
            <Teleport to="body">
              <div v-if="ctxPopOpen" class="ws-ctx-popover" :class="`ws-ctx-popover--${contextMeter.level}`" :style="ctxPopStyle" role="tooltip">
                <div class="ws-ctx-pop-row">
                  <span class="ws-ctx-pop-k">Context</span>
                  <span class="ws-ctx-pop-v">{{ contextMeter.usedLabel }} / {{ contextMeter.limitLabel }} <span class="ws-ctx-pop-pct">({{ contextMeter.pct }}%)</span></span>
                </div>
                <div class="ws-ctx-bar" aria-hidden="true">
                  <div class="ws-ctx-bar-fill" :style="{ width: `${contextMeter.pct}%` }" />
                  <div class="ws-ctx-bar-tick" :style="{ left: `${contextMeter.compactAt}%` }" />
                </div>
                <div v-if="contextMeter.cachedLabel" class="ws-ctx-pop-row">
                  <span class="ws-ctx-pop-k">Prompt cache</span>
                  <span class="ws-ctx-pop-v">{{ contextMeter.cachePct }}% <span class="ws-ctx-pop-pct">({{ contextMeter.cachedLabel }})</span></span>
                </div>
                <div class="ws-ctx-pop-hint">Auto-compacts at {{ contextMeter.compactAt }}%</div>
              </div>
            </Teleport>
          </div>
          <!-- Dictation: Ajelix Cloud realtime speech only. Hidden in BYOK mode. -->
          <Transition v-if="isCloudSignedIn" name="eq-fade">
            <div v-if="rts.listening.value || rts.connecting.value"
                 class="eq-strip"
                 role="button" tabindex="0" title="Stop dictation" aria-label="Stop dictation"
                 @click="rts.listening.value ? toggleMic() : null"
                 @keydown.enter="rts.listening.value ? toggleMic() : null"
                 @keydown.space.prevent="rts.listening.value ? toggleMic() : null">
              <MicEqualizer :media="rts.micStream.value" :connecting="rts.connecting.value" />
            </div>
          </Transition>
          <Transition v-if="isCloudSignedIn" name="eq-fade">
            <WsIconButton v-if="!(rts.listening.value || rts.connecting.value)"
                    icon="microphone" :size="14"
                    label="Dictate"
                    class="ws-mic"
                    @click="toggleMic" />
          </Transition>
          <!-- Send / Dictation-Stop / Generation-Stop: one slot, three states.
               While dictating the send button morphs into the stop control. -->
          <button v-if="!chat.isStreaming && !(rts.listening.value || rts.connecting.value)"
                  type="button"
                  class="ws-send"
                  :class="{ 'ws-send--ready': text.trim() || chat.pendingFiles.length > 0 }"
                  :disabled="chat.isStreaming || (!text.trim() && chat.pendingFiles.length === 0)"
                  title="Send"
                  aria-label="Send message"
                  @click="submit">
            <WsIcon name="arrow-up" :size="14" />
          </button>
          <button v-else-if="rts.listening.value || rts.connecting.value"
                  type="button"
                  class="ws-send ws-send--stop-dictation"
                  title="Stop dictation" aria-label="Stop dictation"
                  @click="toggleMic">
            <WsIcon name="stop" :size="14" />
          </button>
          <button v-else
                  type="button"
                  class="ws-send ws-send--stop-stream"
                  title="Stop generating (Esc)" aria-label="Stop generating (Esc)"
                  @click="chat.cancelStream">
            <WsIcon name="stop" :size="14" />
          </button>
        </div>
      </div>
    </div>
    <PromptLibraryPanel ref="promptPanel" @pick="onPromptPick" />
  </div>
</template>

<style scoped>
/* ── Mockup .input-container: flat surface card, hairline, whisper shadow,
      one accent focus. Radius 10px (the ONE large radius in the scale). ── */
.composer-lift { position: relative; }
.ws-slash-menu {
  position: absolute; left: 0; right: 0; bottom: calc(100% + 6px);
  z-index: var(--ws-z-dropdown, 40);
  max-height: 260px; overflow-y: auto;
  padding: 4px;
  background: var(--ws-surface);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg);
  box-shadow: var(--ws-shadow-md, 0 8px 24px rgba(0, 0, 0, .12));
}
.ws-slash-row {
  display: flex; align-items: center; gap: 8px; width: 100%;
  padding: 6px 8px; border: 0; border-radius: var(--ws-radius-md);
  background: none; color: var(--ws-ink); cursor: pointer; text-align: left;
  font: inherit; font-size: var(--ws-fs-12);
}
.ws-slash-row--active,
.ws-slash-row:hover { background: var(--ws-surface-50); }
.ws-slash-ico { color: var(--ws-muted); flex: none; }
.ws-slash-row--active .ws-slash-ico { color: var(--ws-primary); }
.ws-slash-name { font-family: var(--ws-font-mono); font-weight: 600; white-space: nowrap; flex: none; }
.ws-slash-args { font-weight: 400; color: var(--ws-muted); }
.ws-slash-badge {
  flex: none; padding: 1px 5px; border-radius: 999px;
  background: var(--ws-primary-light); color: var(--ws-primary);
  font-size: var(--ws-fs-10); font-weight: 600;
}
.ws-slash-desc { flex: 1; min-width: 0; color: var(--ws-muted); font-size: var(--ws-fs-11); text-align: right; }

.ws-composer {
  background: var(--ws-surface);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg);
  box-shadow: var(--ws-shadow);
  overflow: hidden;
  transition: border-color var(--ws-dur-base) ease, box-shadow var(--ws-dur-base) ease;
}
.ws-composer:focus-within { border-color: var(--ws-primary); }
.ws-composer--drop { border-color: var(--ws-primary); box-shadow: 0 0 0 2px color-mix(in srgb, var(--ws-primary) 22%, transparent); }
.ws-composer--plan { border-color: color-mix(in srgb, var(--ws-primary) 55%, var(--ws-border)); }
.ws-composer--listening { border-color: var(--ws-error); }

.ws-prompt-area {
  display: block;
  width: 100%;
  border: 0;
  background: none;
  outline: none;
  resize: none;
  font: inherit;
  /* Typing surface: 15px desktop (mobile 16px below) — matches assistant prose. */
  font-size: var(--ws-fs-15);
  line-height: 1.5;
  color: var(--ws-ink);
  max-height: 120px;
  min-height: 24px;
}
.ws-prompt-area::placeholder { color: var(--ws-muted); }
.ws-prompt-area:disabled { opacity: .5; }
/* ≤640px: 16px input (iOS zoom prevention) */
@media (max-width: 640px) {
  .ws-prompt-area { font-size: var(--ws-fs-16); }
}

/* ── Attachment chips: 48px thumbs, r6, hairline; ✕ circle top-right ── */
.ws-attach-row {
  display: flex; flex-wrap: wrap; gap: 6px;
  padding: 10px 12px 0;
  /* Chips sit above the textarea; a long name must not push the composer
     wider than its container. */
  min-width: 0;
}
/* ── Textarea band + actions row ── */
.ws-composer-pad { padding: 10px 14px 2px; }
.ws-actions {
  display: flex; align-items: center; justify-content: space-between;
  margin-top: 6px;
  padding: 0 6px 6px;
}
.ws-actions-group { display: flex; align-items: center; gap: 4px; }

/* 28px square icon buttons (the mockup's .tool-icon-btn — WsIconButton
   shares the exact metrics; the label twin keeps the attach <input>
   sr-only inside a semantic label). */
.ws-iconbtn-label,
.ws-tool-btn {
  width: 28px; height: 28px; flex: none;
  border: 0; border-radius: var(--ws-radius-md); background: none; padding: 0;
  display: inline-grid; place-items: center;
  color: var(--ws-muted); cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.ws-iconbtn-label:hover,
.ws-tool-btn:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
.ws-iconbtn-label:active,
.ws-tool-btn:active { transform: scale(.94); }

/* Reasoning effort: a quiet text control that sits in the same row as the
   28px glyph buttons without competing with them — no icon, no border, no
   fill until it carries a non-default value. */
.ws-effort {
  height: 28px; padding: 0 8px; flex: none;
  border: 0; border-radius: var(--ws-radius-md); background: none;
  display: inline-flex; align-items: center;
  font-family: inherit; font-size: var(--ws-fs-12); font-weight: 500;
  color: var(--ws-muted); cursor: pointer; white-space: nowrap;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.ws-effort:hover { background: var(--ws-surface-50); color: var(--ws-ink); }
/* Non-default is the only state that earns colour: it means "this run differs". */
.ws-effort--on { color: var(--ws-primary); background: var(--ws-primary-light); }
.ws-effort--on:hover { color: var(--ws-primary-hover); background: var(--ws-primary-light); }
/* Menu rows: value on the left, what it costs on the right. */
.ws-effort-opt { display: inline-flex; align-items: baseline; gap: 8px; }
.ws-effort-opt-label { font-weight: 500; }
.ws-effort-opt-hint { font-size: var(--ws-fs-11); color: var(--ws-muted); }
.ws-model-pill { display: inline-flex; align-items: center; gap: 4px; max-width: 160px; }
.ws-model-pill--empty { max-width: none; color: #b45309; background: rgba(217, 119, 6, 0.1); }
.ws-model-pill--empty:hover { color: #92400e; background: rgba(217, 119, 6, 0.16); }
:global(.app-dark) .ws-model-pill--empty { color: #fbbf24; background: rgba(251, 191, 36, 0.12); }
:global(.app-dark) .ws-model-pill--empty:hover { color: #fcd34d; background: rgba(251, 191, 36, 0.18); }
.ws-model-pill-label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ws-model-pill-chev { flex-shrink: 0; opacity: .65; }
@media (hover: none) {
  .ws-iconbtn-label, .ws-tool-btn { width: 36px; height: 36px; }
}

/* ── Dictation strip: quiet surface pill hosting the flowing wave ── */
.eq-strip {
  display: flex; align-items: center; justify-content: center;
  height: 40px;
  border-radius: 999px;
  background: var(--ws-surface-100);
  border: 1px solid var(--ws-border);
  cursor: pointer; user-select: none;
  transition: background var(--ws-dur-fast) ease, transform var(--ws-dur-fast) var(--ws-ease-press);
}
.eq-strip:hover { background: var(--ws-surface-150); }
.eq-strip:active { transform: scale(.985); }

.ws-mic { color: var(--ws-muted); }
.ws-mic:hover { color: var(--ws-primary); }

/* ── Live context-window ring meter ── */
.ws-ctx-meter {
  position: relative;
  display: inline-flex; align-items: center; gap: 4px;
  height: 26px; padding: 0 6px;
  border-radius: var(--ws-radius-md);
  color: var(--ws-muted);
  font-size: 11px; font-variant-numeric: tabular-nums;
  font-family: var(--ws-font-mono, ui-monospace, monospace);
  cursor: default; user-select: none;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.ws-ctx-meter:hover, .ws-ctx-meter:focus-visible {
  background: var(--ws-surface-100);
  color: var(--ws-ink);
  outline: none;
}
.ws-ctx-ring { transform: rotate(-90deg); flex-shrink: 0; }
.ws-ctx-ring-track {
  fill: none; stroke: var(--ws-border-strong, var(--ws-border)); stroke-width: 1.8;
}
.ws-ctx-ring-fill {
  fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round;
  transition: stroke-dashoffset 220ms ease;
}
.ws-ctx-meter--warn { color: #d97706; }
.ws-ctx-meter--high { color: var(--ws-error, #dc2626); }

/* Equalizer ↔ mic handoff: quick scale+opacity cross-fade */
.eq-fade-enter-active, .eq-fade-leave-active { transition: opacity 160ms ease, transform 160ms ease; }
.eq-fade-enter-from, .eq-fade-leave-to { opacity: 0; transform: scale(.92); }

/* ── Send: 28px square r6, ink fill + bg-colored ArrowUp when ready;
      disabled .4 surface-100/faint; dictating → red stop square. ── */
.ws-send {
  width: 28px; height: 28px; border-radius: var(--ws-radius-md); border: 0;
  display: grid; place-items: center; cursor: pointer; padding: 0;
  background: var(--ws-surface-100); color: var(--ws-muted);
  transition: transform .1s ease, opacity .15s ease, background .13s ease, color .13s ease;
}
/* Send = the composer's PRIMARY action → primary ramp (WsButton--primary
   convention); ink stays text-only in this system. */
.ws-send--ready { background: var(--ws-primary); color: var(--ws-on-primary); }
.ws-send--ready:hover { opacity: .9; transform: scale(1.05); }
.ws-send:disabled { opacity: .4; cursor: not-allowed; transform: none; }
.ws-send--stop-dictation { background: var(--ws-error); color: #fff; }
.ws-send--stop-dictation:hover { opacity: .9; transform: scale(1.05); }
/* stop-generating: ink fill too — one button grammar for the "go" slot */
.ws-send--stop-stream { background: var(--ws-primary-hover); color: var(--ws-on-primary); }
.ws-send--stop-stream:hover { opacity: .9; transform: scale(1.05); }

/* Touch: ≥44px tap targets on the send/stop slot */
@media (hover: none) {
  .ws-send { width: 36px; height: 36px; }
}
</style>

<style>
.ws-ctx-popover {
  z-index: 9999;
  min-width: 232px; padding: 10px 12px;
  background: var(--ws-surface);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-xl);
  box-shadow: var(--ws-shadow-menu);
  color: var(--ws-ink);
  font-family: var(--ws-font, 'Switzer', system-ui, sans-serif);
  font-size: var(--ws-fs-12);
  pointer-events: none;
}
.ws-ctx-pop-row {
  display: flex; justify-content: space-between; align-items: baseline; gap: 16px;
  line-height: 1.5; white-space: nowrap;
}
.ws-ctx-pop-k { color: var(--ws-muted); font-weight: 400; }
.ws-ctx-pop-v {
  color: var(--ws-ink); font-weight: 500;
  font-family: var(--ws-mono, 'Geist Mono', ui-monospace, monospace);
  font-size: var(--ws-fs-11); font-variant-numeric: tabular-nums;
}
.ws-ctx-pop-pct { color: var(--ws-muted); font-weight: 400; }
.ws-ctx-bar {
  position: relative; height: 3px; margin: 7px 0 8px 0;
  border-radius: 999px; background: var(--ws-surface-150); overflow: visible;
}
.ws-ctx-bar-fill {
  height: 100%; border-radius: 999px;
  background: var(--ws-primary);
  transition: width 220ms ease;
}
.ws-ctx-popover--warn .ws-ctx-bar-fill { background: #d97706; }
.ws-ctx-popover--high .ws-ctx-bar-fill { background: var(--ws-error); }
.ws-ctx-bar-tick {
  position: absolute; left: 75%; top: -2px; bottom: -2px; width: 1px;
  background: var(--ws-faint); opacity: .65;
}
.ws-ctx-pop-hint {
  margin-top: 7px; padding-top: 6px;
  border-top: 1px solid var(--ws-border);
  font-size: var(--ws-fs-11); color: var(--ws-muted);
}
</style>
