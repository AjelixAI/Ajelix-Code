<!--
  MessageActions — the shared icon row under a message (port of the old
  ChatMessageRow action buttons). Variants:
    user      → retry · copy · save-as-prompt · edit (visible during run
                except retry/edit, which the streaming gate hides)
    assistant → copy · retry · TTS · save-as-playbook + model label

  Retry: FORKS a branch from the last visible user turn (retryForkTarget +
  sendMessage(editOf)), regardless of whether the action was clicked on a
  user or assistant row. Content and attachments always come from that user
  turn, never from the assistant response.

  Toasts ride the EXISTING globalToast funnel (utils/globalToast.js) —
  WsToast's host is already mounted by the app; useToast() is not wired
  to it in the new shell. Payload shape unchanged.

  Hover-reveal styling is owned by the parent (.msg-row) via :deep() on
  .row-actions; user rows stay always-visible.
-->
<script setup>
import { ref, computed, useTemplateRef } from 'vue';
import { useChatStore } from '../stores/chat.js';
import PromptDialog from '../components/PromptDialog.vue';
import { usePromptLibrary } from '../composables/usePromptLibrary.js';
import { useTts } from '../composables/useTts.js';
import { retryForkTarget } from '../utils/history.js';
import { formatModelName } from '../utils/tools.js';
import { parsePlaybookTag } from '../utils/playbookTags.js';
import { emitGlobalToast } from '../utils/globalToast.js';
import { WsIconButton, WsStatusIcon } from '../ui/index.js';
import { copyMessageAsRich } from '../utils/richCopy.js';

const props = defineProps({
  msg: { type: Object, required: true },
  streaming: { type: Boolean, default: false },
  /**
   * The agent run is working — ANY row, not just the live one. `streaming` is
   * per-ROW ("this row is the placeholder"), so a finished user row always had
   * streaming=false and kept its Retry/Edit buttons visible while a run was in
   * flight; pressing them forked a branch mid-run (reported 2026-11-09).
   */
  runActive: { type: Boolean, default: false },
  /** text used for copy + TTS + save-as-prompt (displayText or contentText) */
  text: { type: String, default: '' },
  variant: { type: String, default: 'assistant' }, // user | assistant
  modelLabel: { type: String, default: '' },
});
const emit = defineEmits(['edit']);

const chat = useChatStore();

/** A run is in flight: either this row is the live one, or the chat is busy. */
const busy = computed(() => props.streaming || props.runActive);
/** Why the branch actions are inert — shown in place of their normal tooltip. */
const BUSY_HINT = 'Wait for the current response to finish';

// Row actions. Retry FORKS a branch from the last user message
// (edit-resend machinery with unchanged text): the original turn stays
// intact and the retried run appears as a sibling the version arrows can
// swing to — NOT a bare re-send that appends to the tip and buries the
// failed attempt.
function retryLast() {
  // BOTH retry buttons rerun the LAST VISIBLE USER turn. Using props.msg here
  // resent assistant prose as a new user message when retry was clicked on an
  // assistant row. displayMessages respects the selected version, and
  // retryForkTarget maps that visible row back to its slot root for the fork.
  const m = [...chat.displayMessages].reverse().find(row => row.role === 'user');
  if (!m) return;
  const text = typeof m.content === 'string'
    ? m.content
    : (m.content || []).filter(p => p?.type === 'text').map(p => p.text).join('\n');
  const inlineImages = (Array.isArray(m?.content) ? m.content : [])
    .filter(p => p?.type === 'image_url')
    .map((p, i) => {
      const url = p.image_url?.url || '';
      if (url.startsWith('ajelix-attachment://')) {
        const path = url.slice('ajelix-attachment://'.length).split('?')[0];
        const contentType = new URLSearchParams(url.split('?')[1] || '').get('mt') || 'image/jpeg';
        return {
          filename: path.split('/').pop() || `image-${i + 1}.jpg`,
          contentType,
          size: null,
          data: null,
          storagePath: path,
          uploadError: null,
          previewUrl: null,
          busy: false,
        };
      }
      if (!url.startsWith('data:')) return null;
      const comma = url.indexOf(',');
      const contentType = url.slice(5, url.indexOf(';')) || 'image/png';
      return {
        filename: `image-${i + 1}.${contentType.split('/')[1] || 'png'}`,
        contentType,
        size: null,
        data: comma >= 0 ? url.slice(comma + 1) : url,
        storagePath: null,
        uploadError: null,
        previewUrl: url,
        busy: false,
      };
    })
    .filter(Boolean);
  const files = [...inlineImages, ...(Array.isArray(m?.files) ? m.files : [])];
  if ((!text && files.length === 0) || chat.isStreaming) return;
  const forkTarget = retryForkTarget(chat.messages, m);
  if (!forkTarget) return;
  const staged = files.map(f => ({
    filename: f.filename || f.name,
    contentType: f.contentType || 'application/octet-stream',
    size: f.size ?? null,
    data: f.data ?? null,
    storagePath: f.storagePath ?? f.path ?? null,
    uploadError: null,
    previewUrl: f.previewUrl ?? null,
    busy: false,
  }));
  chat.sendMessage(text, { editOf: forkTarget, staged });
}

const copied = ref(false);

/**
 * Copy as RICH TEXT + plain markdown.
 *
 * It used to write `text/plain` only, so pasting into Word/Docs/email produced
 * raw `##` and `**` while every other chat product pastes formatted text
 * (reported 2026-10-29).
 *
 * The HTML is built from the MESSAGE'S MARKDOWN through the same parser the row
 * renders with (see utils/richCopy.js) — not by scraping the DOM, which would
 * have to strip code-copy buttons, table dropdowns, favicons and list markers
 * back out of already-rendered markup.
 */
async function copyMessage() {
  try {
    const how = await copyMessageAsRich(props.text);
    copied.value = true;
    emitGlobalToast({
      severity: 'success',
      detail: how === 'rich' ? 'Copied with formatting' : 'Copied',
      life: 2000,
    });
    setTimeout(() => { copied.value = false; }, 1500);
  } catch { /* clipboard denied — non-fatal */ }
}

// "Save as prompt": the answer becomes a reusable library entry
// (PromptDialog collects the name; the library dedupes by title).
const promptDialog = useTemplateRef('promptDialog');
async function onSaveAsPrompt() {
  const title = await promptDialog.value?.open({ title: 'Save as prompt', label: 'Prompt name', okLabel: 'Save', placeholder: 'e.g. Weekly standup summary', initial: props.text.slice(0, 48) });
  if (!title) return;
  const lib = usePromptLibrary();
  const ok = await lib.add(title, props.text, 'Mine').catch(() => false);
  if (ok) emitGlobalToast({ severity: 'success', detail: `'${title}' saved to your library`, life: 4000 });
  else emitGlobalToast({ severity: 'error', detail: 'Check your connection and try again', life: 6000 });
}

// "Save as playbook": the whole agentic run that produced this reply becomes
// an AI-authored, replayable checklist. The tagged prompt is AI-facing
// (contract lives in ConfigurableAgentPrompt <playbook_user_actions>); the
// UI renders it as a compact chip so the user only sees the action, never
// the plumbing. Directive text VERBATIM from the old row.
function onSaveAsPlaybook() {
  const text = `[PLAYBOOK_CREATE] The user pressed "Save as playbook" on your previous reply above. Distill the ENTIRE workflow that produced it — the tools you ran, files you read or created, questions you asked and the user's answers, intermediate results — not just the final message text — into a reusable, replayable playbook using the playbook tool (mode=save). Rules: (1) Steps = one imperative action each, written so a fresh agent with the same tools could execute them from scratch; include the concrete tools/commands each step needs. (2) Generalize run-specific values (file names, dates, recipients, URLs) into inputs referenced by the steps — note them in the '## Notes' section as 'Inputs required when playing: ...'. (3) Choose a short, clear folder name yourself (lowercase, hyphens, descriptive of the workflow — e.g. "invoice-cleanup"; do NOT derive it from the literal first words of the reply). (4) Follow the exact PLAYBOOK.md format from the tool description: YAML frontmatter (name matching the folder name, description, version), '## Steps' with '- [ ]' checkboxes, '## Success criteria', '## Notes'. Extract supporting scripts into the playbook folder if needed. (5) CONFIRMATION FORMAT: after saving, reply with exactly one short user-facing sentence — "Saved <name> — <one-line description>. You can replay it from the Playbooks panel." — and NOTHING else: do not enumerate the steps, do not report file paths or technical internals, do not summarize the distillation. The user can inspect the playbook in the panel.`;
  // A live run finishes its current response/tool batch; this directive then
  // drains as the next ordinary run instead of waiting for the whole task.
  if (chat.isStreaming) chat.steer(text);
  else chat.sendMessage(text);
  emitGlobalToast({ severity: 'success', detail: 'Your workflow will be ready for one-click replay — check the playbooks panel', life: 4000 });
}

// Read-aloud: per-message speech composable; identity gate keeps the
// speaker icon on exactly one row (and lets re-click stop it).
const speech = useTts();
const speakingThis = computed(() => speech.speakingMessageId.value === props.msg.id);
const ttsLoading = computed(() => speech.ttsLoadingId.value === props.msg.id);
async function toggleAudio() {
  try { await speech.toggleSpeaking(props.msg.id, props.text); }
  catch (e) { emitGlobalToast({ severity: 'error', detail: 'Text-to-speech is unavailable right now — please try again.', life: 3500 }); }
}
</script>


<template>
  <!-- USER variant: retry (not while streaming) · copy · save-as-prompt · edit -->
  <div v-if="variant === 'user'" class="row-actions">
    <WsIconButton icon="replay" small :disabled="busy" :label="busy ? BUSY_HINT : 'Retry this message in a new version'" @click="retryLast" />
    <WsIconButton :icon="copied ? 'check' : 'copy'" small :label="copied ? 'Copied' : 'Copy message as formatted text'" @click="copyMessage" />
    <WsIconButton icon="bookmark" small label="Save this message as a reusable prompt" @click="onSaveAsPrompt" />
    <WsIconButton icon="pencil" small :disabled="busy" :label="busy ? BUSY_HINT : 'Edit this message'" @click="emit('edit')" />
  </div>
  <!-- ASSISTANT variant: copy · retry · TTS · save-as-playbook + label -->
  <div v-else class="row-actions">
    <WsIconButton :icon="copied ? 'check' : 'copy'" small :label="copied ? 'Copied' : 'Copy response as formatted text'" @click="copyMessage" />
    <WsIconButton icon="replay" small :disabled="busy" :label="busy ? BUSY_HINT : 'Retry this response in a new version'" @click="retryLast" />
    <!-- TTS tri-state: idle → read aloud (headphones); loading → spinner;
         speaking → stop (primary tint). The old v-if/v-else rendered 'stop'
         whenever NOT loading — i.e. always, even when nothing plays. -->
    <WsIconButton v-if="speakingThis" icon="stop" small label="Stop reading aloud" class="speaking" @click="toggleAudio" />
    <WsIconButton v-else-if="ttsLoading" icon="spinner" small label="Preparing audio…" :disabled="true" @click="toggleAudio">
      <template #icon><WsStatusIcon state="running" :size="14" /></template>
    </WsIconButton>
    <WsIconButton v-else icon="headphones" small label="Read this message aloud" @click="toggleAudio" />
    <WsIconButton icon="list" small label="Save the full workflow as a reusable playbook" @click="onSaveAsPlaybook" />
    <span class="model-label">AJELIXCODE · {{ props.modelLabel }}</span>
  </div>
  <PromptDialog ref="promptDialog" />
</template>

<style scoped>
.row-actions { display: flex; align-items: center; gap: 2px; }
.speaking { color: var(--ws-primary); }
.model-label {
  font-size: var(--ws-fs-12); color: var(--ws-muted); margin-left: 8px;
  transition: opacity var(--ws-dur-base) ease;
}
.row-actions:hover .model-label { opacity: .8; }
/* spinner while the first TTS bytes stream: muted circle-swap via status
   icon — the IconButton slot replaces the default glyph */
</style>
