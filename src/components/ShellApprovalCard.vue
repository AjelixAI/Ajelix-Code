<!--
  ShellApprovalCard — explicit consent for a shell command.

  Why a card and not a path rule: a shell runs with the user's full authority
  (`cd ~; rm -rf x`, `python -c ...`, `curl | sh`). No analyser can honestly
  contain that, and shipping one that claims to is worse than admitting the
  boundary. So the run SUSPENDS here and the user decides — the same mechanism
  the question tool uses, which is why both live in one card list.

  Fails closed: dismissing, timing out, or losing the stream means NOT
  approved. There is no path where an unanswered card becomes permission.
-->
<script setup>
import { computed, ref, onMounted, onBeforeUnmount } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { WsIcon, WsButton } from '../ui';

const props = defineProps({
  entry: { type: Object, required: true },
});

const chat = useChatStore();

// Mirrors the server's 120s approval window so the card is never the thing that
// silently expires a run.
const WINDOW_MS = 120 * 1000;
const windowStart = props.entry.windowStart || Date.now();
const nowTick = ref(Date.now());
let timer = null;
onMounted(() => {
  timer = setInterval(() => {
    nowTick.value = Date.now();
    if (windowStart + WINDOW_MS - nowTick.value <= 0 && timer) {
      clearInterval(timer);
      timer = null;
    }
  }, 1000);
});
onBeforeUnmount(() => { if (timer) { clearInterval(timer); timer = null; } });

const msLeft = computed(() => windowStart + WINDOW_MS - nowTick.value);
const expired = computed(() => msLeft.value <= 0);
const secondsLeft = computed(() => Math.max(0, Math.ceil(msLeft.value / 1000)));
const busy = computed(() => props.entry.submitting === true);

/** The command, split for display so long lines wrap instead of scrolling. */
const commandLines = computed(() =>
  String(props.entry.command || '').split('\n').filter((line) => line.length > 0));

function submit(approved) {
  if (busy.value || expired.value) return;
  props.entry.submitting = true;
  // The tool treats a non-error result as the answer and reads "approve".
  chat.submitProxyToolResult(
    props.entry.requestId,
    approved ? 'approve' : null,
    approved ? undefined : 'User declined this command',
  );
}
</script>

<template>
  <div class="shell-card" role="alertdialog" aria-label="Shell command approval"
       :class="{ 'is-expired': expired, 'is-busy': busy }">
    <div class="shell-head">
      <WsIcon name="exclamation-triangle" :size="14" class="shell-ico" />
      <span class="shell-title">Run this command?</span>
      <span v-if="!expired" class="shell-timer">{{ secondsLeft }}s</span>
    </div>

    <pre class="shell-cmd" aria-label="Command to run"><code>{{ commandLines.join('\n') }}</code></pre>

    <p class="shell-note">
      Shell commands run with your own permissions — they are not limited to
      the project folder.
    </p>

    <div class="shell-actions">
      <WsButton variant="ghost" size="md" :disabled="busy || expired" @click="submit(false)">
        Decline
      </WsButton>
      <WsButton variant="primary" size="md" :disabled="busy || expired" @click="submit(true)">
        Run command
      </WsButton>
    </div>

    <p v-if="expired" class="shell-expired">
      This request expired — the agent will continue without running it.
    </p>
  </div>
</template>

<style scoped>
/* A card, not a dialog: it sits in the conversation where the action will
   happen, like a tool row, so the decision stays attached to its context. */
.shell-card {
  border: 1px solid var(--ws-border);
  border-left: 3px solid var(--ws-error);
  border-radius: var(--ws-radius-lg);
  background: var(--ws-surface);
  padding: 10px 12px;
  display: flex; flex-direction: column; gap: 8px;
}
.shell-card.is-expired { opacity: .6; border-left-color: var(--ws-border); }

.shell-head { display: flex; align-items: center; gap: 6px; }
.shell-ico { flex: none; color: var(--ws-error); }
.shell-card.is-expired .shell-ico { color: var(--ws-muted); }
.shell-title { flex: 1; font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); }
.shell-timer {
  flex: none; font-size: var(--ws-fs-11); color: var(--ws-muted);
  font-variant-numeric: tabular-nums;
}

.shell-cmd {
  margin: 0; padding: 8px 10px;
  background: var(--ws-surface-50);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-md);
  overflow-x: auto;
  font-family: var(--ws-font-mono); font-size: var(--ws-fs-12); line-height: 1.5;
  color: var(--ws-ink); white-space: pre;
}
.shell-cmd code { display: block; }

.shell-note {
  margin: 0; font-size: var(--ws-fs-11); line-height: 1.5; color: var(--ws-muted);
}
.shell-actions { display: flex; justify-content: flex-end; gap: 6px; }
.shell-expired { margin: 0; font-size: var(--ws-fs-11); color: var(--ws-muted); font-style: italic; }
</style>
