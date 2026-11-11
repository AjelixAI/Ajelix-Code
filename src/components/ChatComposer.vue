<script setup>
import { ref, nextTick, watch, onMounted, onBeforeUnmount, computed, useTemplateRef, useId } from 'vue';
import { useChatStore } from '../stores/chat.js';
import PromptLibraryPanel from './PromptLibraryPanel.vue';
import { useRealtimeSpeech } from '../composables/useRealtimeSpeech.js';
import MicEqualizer from './MicEqualizer.vue';
import { useToast } from 'primevue/usetoast';
import { WsIcon, WsIconButton, WsMenu, WsMenuItem } from '../ui';
import FileAttachmentChip from './FileAttachmentChip.vue';
import { keyedPersisted } from '../utils/persist.js';

const props = defineProps({
  disabled: { type: Boolean, default: false },
});

const chat = useChatStore();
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
  // (user-reported at zoom). (hover: none) + (pointer: coarse) = the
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
  { value: 'medium', label: 'Medium', hint: 'Balanced' },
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
// never a downgrade to the batch pipeline. (TTS read-aloud lives in
// useTts.js, consumed by ChatMessageRow.)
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
      detail = 'Microphone access was blocked. Allow it for this site and try again.';
    } else if (/unreachable|timed out/i.test(raw)) {
      detail = 'Could not reach the speech service. Check your connection and try again.';
    } else if (!raw) {
      detail = 'Realtime speech could not start. Try again, or contact your administrator.';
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
// (reported 2026-11-07: "send a message in a new chat, refresh, it's back").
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
  // The "/" key TYPES normally — never hijacked. The library opens
  // reactively from the watcher below: only while a lone trailing slash is
  // the freshest keystroke (slashInvoked). Typing anything else closes it.
  if (e.key === 'Enter' && !e.altKey && !e.ctrlKey && !e.shiftKey && !e.metaKey) {
    e.preventDefault();
    submit();
  }
}
// Esc = stop generating (item #7). Composer-scoped so Esc inside OTHER
// overlays (lightbox, dialogs — which stop propagation on themselves) is
// never hijacked; armed only while a run streams.
function onComposerEsc(e) {
  if (e.key !== 'Escape' || !chat.isStreaming) return;
  e.preventDefault();
  chat.cancelStream();
}
function onRootKeydown(e) { onComposerEsc(e); }

// ── Prompt library wiring ──
const composerRoot = useTemplateRef('composerRoot');
const promptPanel = useTemplateRef('promptPanel');
function openPrompts(e, opts) {
  // Keyboard path: the native event's currentTarget is the textarea at
  // dispatch time; button path: $event carries the button. BOTH give the
  // Popover a real anchor element — mandatory for correct positioning.
  // Fallback: the composer root (never null while the panel is reachable).
  // opts threads through to open() (e.g. { stealFocus: false } on the
  // slash path so the caret stays in the textarea while typing).
  promptPanel.value?.open(e ?? { target: composerRoot.value }, opts);
}

// ── Slash-reactive library (stateless) ─────────────────────────────────
// Contract: the "/" key TYPes NORMALLY. The library opens reactively while
// "/" is the character the user just typed as its own step (the text ends
// with the slash that CAUsED the open), and closes the moment the text no
// longer ends with it — typed past, backspaced, or replaced by a pick.
// Word-adjacent guard: a slash landing mid-word ("https://", "and/or")
// never opens; only empty-before or space-before slashes count as intent.
const slashInvoked = ref(false);
watch(text, (v, old) => {
  const wasSlash = old && old.endsWith('/');
  const endsSlash = v.endsWith('/');
  // intent: the new trailing slash appeared either on empty text or after a
  // space/space-like boundary — i.e. the user MEANT a command, not a URL.
  const intentional = endsSlash && (v.length === 1 || /\s$/.test(v.slice(0, -1)));
  if (intentional && !slashInvoked.value) {
    slashInvoked.value = true;
    openPrompts({ target: composerRoot.value }, { stealFocus: false });
  } else if (!endsSlash && (slashInvoked.value || wasSlash)) {
    slashInvoked.value = false;
    promptPanel.value?.close();
  }
});

// pick = insert the prompt into the composer (never auto-send — AI chat
// apps that auto-send feel like a trap; ChatGPT/Claude follow insert-only).
function onPromptPick(entry) {
  if (!entry) return;
  text.value = entry.body;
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
  if (sending.value) return;
  if (!text.value.trim() && chat.pendingFiles.length === 0) return;
  sending.value = true;
  const t = text.value;
  text.value = '';
  if (box.value) { box.value.style.height = 'auto'; }
  try {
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

// Programmatic focus entry-point (new-conversation flow calls this after the
// reset so the user can type immediately — desktop AND phone).
function focusComposer() {
  nextTick(() => { if (box.value && !props.disabled) box.value.focus(); });
}
defineExpose({ focusComposer });
</script>

<template>
  <div ref="composerRoot" class="composer-lift" :style="composerStyle"
       @keydown.esc="onRootKeydown">
    <!-- Mockup .input-container: flat surface, hairline border, whisper
         shadow, ONE accent focus (focus-within border primary). -->
    <div class="ws-composer"
         :class="rts.listening.value ? 'ws-composer--listening' : ''">

      <!-- Named slot: the live status line renders here while the agent
           works — visually fused with the composer card (inherits its
           border, radius, shadow, focus ring). -->
      <slot name="status" />

      <!-- Attachment chips: ONE horizontal row per file — 32px thumb (or the
           file-type art), then the name, then a status glyph. A chip is a
           NAME-shaped object, so it must be name-shaped; the previous 48px
           square stacked icon + name + status and could not fit them (56.2px
           of content in a 48px box with no overflow clip), so the label
           overlapped the icon and the status text (reported 2026-10-29).
           Geometry is now driven by the type scale, not by a fixed square. -->
      <div v-if="chat.pendingFiles.length" class="ws-attach-row">
        <FileAttachmentChip v-for="pf in chat.pendingFiles" :key="pf.previewUrl || pf.filename"
                            :file="pf" removable @remove="chat.removePendingFile(pf)" />
      </div>

      <!-- Input + actions on ONE surface (native pattern: ChatGPT/iMessage
           keep input and actions on the same plane, no internal divider) -->
      <div class="ws-composer-pad">
        <textarea
          ref="box"
          :id="composerId"
          :value="text"
          rows="1"
          placeholder="Let's start coding"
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
          <!-- Dictation: while recording the mic glyph gives way to the live
               waveform strip (middle-out frequency bands) and the send slot
               morphs into the stop control. -->
          <Transition name="eq-fade">
            <div v-if="rts.listening.value || rts.connecting.value"
                 class="eq-strip"
                 role="button" tabindex="0" title="Stop dictation" aria-label="Stop dictation"
                 @click="rts.listening.value ? toggleMic() : null"
                 @keydown.enter="rts.listening.value ? toggleMic() : null"
                 @keydown.space.prevent="rts.listening.value ? toggleMic() : null">
              <MicEqualizer :media="rts.micStream.value" :connecting="rts.connecting.value" />
            </div>
          </Transition>
          <Transition name="eq-fade">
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
    <PromptLibraryPanel ref="promptPanel" @pick="onPromptPick" @closed="slashInvoked = false" />
  </div>
</template>

<style scoped>
/* ── Mockup .input-container: flat surface card, hairline, whisper shadow,
      one accent focus. Radius 10px (the ONE large radius in the scale). ── */
.ws-composer {
  background: var(--ws-surface);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg);
  box-shadow: var(--ws-shadow);
  overflow: hidden;
  transition: border-color var(--ws-dur-base) ease, box-shadow var(--ws-dur-base) ease;
}
.ws-composer:focus-within { border-color: var(--ws-primary); }
.ws-composer--listening { border-color: var(--ws-error); }

.ws-prompt-area {
  display: block;
  width: 100%;
  border: 0;
  background: none;
  outline: none;
  resize: none;
  font: inherit;
  /* Typing surface: 15px desktop (mobile 16px below) — ChatGPT/Claude
     parity; 13px read as a label, not an input (user-reported). */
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
