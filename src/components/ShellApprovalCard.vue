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
import { invoke } from '@tauri-apps/api/core';
import { useChatStore } from '../stores/chat.js';
import { WsIcon, WsButton } from '../ui';

const props = defineProps({
  entry: { type: Object, required: true },
  /** Total pending approval/question cards in this chat (shows "1 of N" when > 1). */
  queueCount: { type: Number, default: 1 },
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
const localSubmitting = ref(false);
const busy = computed(() => props.entry.submitting === true || localSubmitting.value);

/** The command, split for display so long lines wrap instead of scrolling. */
const commandLines = computed(() =>
  String(props.entry.command || '').split('\n').filter((line) => line.length > 0));

/**
 * The pattern "Allow always" would save, derived HERE for display only — the
 * server derives its own copy, and the two must agree on the rule (program plus
 * at most one bare subcommand; anything composed is never saveable).
 */
const savablePattern = computed(() => {
  const command = String(props.entry.command || '').trim();
  if (!command) return '';
  if (/[;&|<>`$]/.test(command)) return '';   // composed → one-shot only
  const words = command.split(/\s+/);
  const kept = [words[0]];
  for (const word of words.slice(1)) {
    if (/^[-"']|[\\/=.@]/.test(word)) break;
    kept.push(word);
    if (kept.length === 2) break;
  }
  return kept.join(' ');
});

async function submit(answer) {
  if (busy.value || expired.value) return;
  if (typeof chat.resolveShellApproval === 'function') {
    await chat.resolveShellApproval(props.entry, answer);
  } else {
    localSubmitting.value = true;
    await chat.submitProxyToolResult(
      props.entry.requestId,
      answer,
      answer ? undefined : 'User declined this command',
    );
  }
}

/**
 * Stop being asked altogether, from the place the asking happens.
 * Switches the project to `auto` AND approves all currently pending shell
 * approval cards in this chat so a parallel batch unblocks in one click.
 */
async function stopAsking() {
  if (busy.value || expired.value) return;
  const projectId = chat.activeProject?.id;
  if (projectId) {
    try {
      await invoke('shell_approval_mode_set', { projectId, mode: 'auto' });
    } catch {
      /* the answers below still unblock this run */
    }
  }
  const pendingShells = (chat.pendingQuestionsForActive || []).filter(
    (q) => q.kind === 'shell_approval' && !q.submitting,
  );
  if (pendingShells.length > 1 && typeof chat.resolveShellApproval === 'function') {
    await Promise.all(pendingShells.map((item) => chat.resolveShellApproval(item, 'approve')));
  } else {
    await submit('approve');
  }
}
</script>

<template>
  <div class="shell-card" role="alertdialog" aria-label="Shell command approval"
       :class="{ 'is-expired': expired, 'is-busy': busy }">
    <div class="shell-head">
      <WsIcon name="exclamation-triangle" :size="14" class="shell-ico" />
      <span class="shell-title">Run command?</span>
      <span v-if="queueCount > 1" class="shell-queue">1 of {{ queueCount }}</span>
      <span v-if="!expired" class="shell-timer">{{ secondsLeft }}s</span>
    </div>

    <pre class="shell-cmd" aria-label="Command to run"><code>{{ commandLines.join('\n') }}</code></pre>

    <div class="shell-actions">
      <WsButton variant="ghost" size="md" :disabled="busy || expired" @click="submit(null)">
        Decline
      </WsButton>
      <WsButton v-if="savablePattern" variant="secondary" size="md"
                :title="'Always allow ' + savablePattern"
                :disabled="busy || expired" @click="submit('approve_always')">
        Allow always
      </WsButton>
      <WsButton variant="primary" size="md" :disabled="busy || expired" @click="submit('approve')">
        Run
      </WsButton>
    </div>

    <button class="shell-stop-asking" type="button" :disabled="busy || expired" @click="stopAsking">
      Run automatically for this project
    </button>

    <div v-if="expired" class="shell-expired-row">
      <p class="shell-expired">Request expired.</p>
      <WsButton variant="ghost" size="sm" @click="chat.dismissQuestion(props.entry)">Dismiss</WsButton>
    </div>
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
.shell-queue {
  flex: none;
  font-size: var(--ws-fs-11);
  font-weight: 500;
  color: var(--ws-primary);
  background: var(--ws-primary-light);
  padding: 1px 7px;
  border-radius: var(--ws-radius-sm);
}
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
.shell-actions { display: flex; justify-content: flex-end; gap: 6px; flex-wrap: wrap; }
.shell-remember {
  margin: 0; font-size: var(--ws-fs-11); color: var(--ws-muted);
}
.shell-remember code {
  font-family: var(--ws-font-mono); font-size: var(--ws-fs-11);
  padding: 1px 4px; border-radius: var(--ws-radius-sm);
  background: var(--ws-surface-100); color: var(--ws-ink);
}
/* The escape hatch. Muted until hovered: the right choice for most users, but
   not the recommendation for a command they have not read. */
.shell-stop-asking {
  display: block; width: 100%; margin-top: 4px; padding: 4px 0;
  background: none; border: 0; cursor: pointer;
  font: inherit; font-size: var(--ws-fs-11); color: var(--ws-muted);
  text-align: left; text-decoration: underline; text-underline-offset: 2px;
}
.shell-stop-asking:hover:not(:disabled) { color: var(--ws-text); }
.shell-stop-asking:disabled { cursor: default; opacity: 0.5; text-decoration: none; }
.shell-expired-row { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
.shell-expired { margin: 0; font-size: var(--ws-fs-11); color: var(--ws-muted); font-style: italic; }
</style>
