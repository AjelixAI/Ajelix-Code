<!--
  StepStream — the chronological transcript of ONE agent turn.

  Why this exists: the previous layout rendered the whole turn as
  reasoning-block → ONE collapsed ToolGroup → one prose blob. That is a fine
  summary, but it is not a transcript. A developer reading it cannot see that
  the agent wrote a sentence, read two files, wrote another sentence, edited
  one, and then ran the tests — every step is hidden behind a single card and
  every sentence is concatenated into a wall.

  This renders the turn as an ordered sequence of the two things a turn
  actually contains: prose the model wrote, and steps it took. Ordering comes
  from `imageInsertAfter`, the prose length stamped on each tool at completion
  (stream.js live, history.js on reload), so the live view and a reloaded
  transcript agree.

  Fallback: a turn with no stamps (rows persisted before stamping existed)
  renders the old shape — prose, then one group — rather than an arbitrary
  order that would look like it knew something it does not.
-->
<script setup>
import { computed } from 'vue';
import ProseBody from './ProseBody.vue';
import ToolStep from './ToolStep.vue';

const props = defineProps({
  msg: { type: Object, required: true },
  streaming: { type: Boolean, default: false },
  contentText: { type: String, default: '' },
});

const SOURCE_RE = /<source url="[^"]+"\s+snippet="[^"]*"\s*\/>/g;
const strip = (t) => String(t || '').replace(SOURCE_RE, '');

/**
 * Ordered [{ kind: 'prose', text } | { kind: 'step', tool }].
 *
 * Steps without a stamp fall to the end rather than the start: a turn's prose
 * usually introduces the work, so appending unstamped steps preserves the
 * reading order instead of putting them before their own explanation.
 */
const timeline = computed(() => {
  const raw = props.contentText || '';
  const tools = props.msg?.tools || [];
  const stamped = tools.filter((t) => typeof t.imageInsertAfter === 'number');
  const unstamped = tools.filter((t) => typeof t.imageInsertAfter !== 'number');
  if (!stamped.length) return null;      // legacy shape; caller falls back

  const items = [];
  let cursor = 0;
  // Stable order: by stamp, preserving arrival order within a stamp. Several
  // tools completing at the same prose length are one batch and read best
  // together, in the order they were called.
  const ordered = stamped
    .map((t, i) => ({ t, i }))
    .sort((a, b) => (a.t.imageInsertAfter - b.t.imageInsertAfter) || (a.i - b.i));

  for (const { t } of ordered) {
    let at = Math.min(t.imageInsertAfter, raw.length);
    // Never split a word. The stamp is the prose length when the tool ran, and
    // it can land inside a token (a mid-stream tool call, or a persisted row
    // truncated at an arbitrary byte). Slicing there renders "disc" / "onnect."
    // — visibly broken. Advance to the next whitespace so the whole word stays
    // with the prose it belongs to.
    if (at > 0 && at < raw.length && !/\s/.test(raw[at - 1]) && !/\s/.test(raw[at])) {
      const next = raw.slice(at).search(/\s/);
      if (next >= 0) {
        at += next;
      } else {
        // No whitespace left: the stamp fell inside the FINAL word, so walk to
        // the end of that word rather than splitting it. "…client disco|nnect."
        // has no space to snap to; the whole tail belongs to this prose piece.
        let end = at;
        while (end < raw.length && !/\s/.test(raw[end])) end += 1;
        at = end;
      }
    }
    if (at > cursor) {
      const text = strip(raw.slice(cursor, at)).trim();
      if (text) items.push({ kind: 'prose', text, key: 'p' + cursor });
      cursor = at;
    }
    items.push({ kind: 'step', tool: t, key: 't' + (t.id || items.length) });
  }
  const tail = strip(raw.slice(cursor)).trim();
  if (tail) items.push({ kind: 'prose', text: tail, key: 'p' + cursor });
  for (const t of unstamped) items.push({ kind: 'step', tool: t, key: 't' + (t.id || items.length) });

  return items;
});

/** Collapse the flat timeline into alternating prose / step-RUN segments, so a
 *  burst of steps becomes one card instead of a card per row. */
const grouped = computed(() => {
  const items = timeline.value;
  if (!items) return [];
  const out = [];
  for (const item of items) {
    const last = out[out.length - 1];
    if (item.kind === 'step') {
      if (last && last.kind === 'steps') last.tools.push(item.tool);
      else out.push({ kind: 'steps', tools: [item.tool], key: item.key });
    } else {
      out.push({ kind: 'prose', text: item.text, key: item.key });
    }
  }
  return out;
});

defineExpose({ timeline });
</script>

<template>
  <div v-if="timeline" class="steps">
    <template v-for="(group, gi) in grouped" :key="group.key">
      <!-- Prose stays OPEN body text, unboxed: that is how every other turn
           renders it, and boxing it would make a turn with steps look like a
           different product. Memoized so settled prose segments skip re-diffing
           while tokens stream at the tail. -->
      <div v-if="group.kind === 'prose'"
           v-memo="[group.text, streaming && gi === grouped.length - 1]"
           class="steps-prose">
        <ProseBody :markdown="group.text" :live="streaming && gi === grouped.length - 1" />
      </div>
      <!-- A RUN of consecutive steps is ONE card, the same surface/border/radius
           as the grouped tool card it replaces — but with every row visible, so
           the order survives. -->
      <div v-else class="steps-card">
        <ToolStep v-for="t in group.tools" :key="t.id"
                  v-memo="[t.status, t.result, t.arguments, t.finishedAt]"
                  :tool="t" :streaming="streaming" />
      </div>
    </template>
  </div>
</template>

<style scoped>
.steps { display: flex; flex-direction: column; }
/* Prose inset is IDENTICAL to the ungrouped turn (.prose-wrap), so text sits at
   the same left edge whether or not the turn has steps. */
.steps-prose { padding: 14px 14px 4px 14px; min-width: 0; }
/* Card chrome inherited from ToolGroup.vue (.tcg): same surface, border,
   radius, shadow. Consistency here is not cosmetic — the transcript and the
   legacy grouped view must look like one product. */
.steps-card {
  margin: 8px 14px 0 14px;
  background: var(--ws-surface);
  border: 1px solid var(--ws-border);
  border-radius: var(--ws-radius-lg);
  overflow: hidden;
  box-shadow: var(--ws-shadow);
}
</style>
