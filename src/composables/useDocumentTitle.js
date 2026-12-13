import { watch } from 'vue';

/**
 * The document title.
 *
 * Was a static `<title>Ajelix Cloud Chat</title>`, which is the least useful
 * thing a tab can say: with several chats open every tab reads identically, and
 * a backgrounded chat that just finished cannot be told from an idle one.
 *
 * Shape: "AjelixCode | {chat}" — the brand first (it is what survives truncation
 * in a narrow tab strip), then the chat. Falls back to the bare brand when no
 * chat is open, so the landing view does not read "AjelixCode | New conversation".
 *
 * The stream already pushes topic changes into `chat.activeTopic` (SSE `topic`
 * event + renames + loadHistory), so watching that one ref keeps the title in
 * step with the breadcrumb without a second source of truth.
 */

const BRAND = 'AjelixCode';

/** Placeholder topics the server assigns before a chat earns a real name. */
const PLACEHOLDERS = new Set(['', 'new conversation', 'new chat', 'untitled']);

/**
 * Pure: chat topic → document title.
 *
 * Exported so the rule is testable without a DOM or a store.
 */
export function formatDocumentTitle(topic) {
  const t = (topic ?? '').trim();
  if (!t || PLACEHOLDERS.has(t.toLowerCase())) return BRAND;
  // Collapse newlines/tabs: a multi-line title is invisible in a tab anyway and
  // some browsers render it as a space-less run.
  return `${BRAND} | ${t.replace(/\s+/g, ' ')}`;
}

/**
 * Keep `document.title` in step with the active chat.
 *
 * @param {import('vue').Ref<string>} activeTopic  the chat store's active topic
 * @returns {() => void} stop handle (called automatically by an effect scope)
 */
export function useDocumentTitle(activeTopic) {
  const apply = (topic) => {
    const next = formatDocumentTitle(topic);
    if (document.title !== next) document.title = next;
  };

  // `activeTopic` must be a REF. Pinia's store proxy unwraps refs, so passing
  // `useChatStore().activeTopic` hands over the plain string and `watch()`
  // rejects it ("Invalid watch source"). That is the caller's bug to fix
  // (storeToRefs), but this should degrade to setting the title once rather
  // than emit a Vue warning on every boot.
  if (!activeTopic || typeof activeTopic !== 'object' || !('value' in activeTopic)) {
    apply(activeTopic);
    return () => {};
  }

  apply(activeTopic.value);
  return watch(activeTopic, apply, { immediate: false });
}
