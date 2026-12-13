<!--
  TasksPanel — docked right of the chat, LEFT of the workspace. Rebuilt on
  the WsPanel shell (48px header, count chip done/total, hairline chrome);
  ALL logic preserved: the todos live in the chat store (todo_updated SSE
  overwrites wholesale), add-composer autosizes to a 5-line cap, Enter
  commits, title click toggles, ✕ removes. Zero PrimeVue in the render
  path (toast stays via useToast — payloads unchanged).
-->
<script setup>
import { ref, nextTick, computed, useTemplateRef, watch, onMounted } from 'vue';
import { useChatStore } from '../stores/chat.js';
import { api } from '../utils/api.js';
import { useToast } from '../ui/toast.js';
import { WsStatusIcon } from '../ui/index.js';
import WsPanel from '../panels/WsPanel.vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';

const open = defineModel('open', { type: Boolean, default: true });
// Panel contract: the shell forwards @preview/@editai to every dock panel
// (dynamic <component> drops unbound events). Only FilePanel emits them today;
// declaring here keeps the listeners out of fallthrough attrs (Vue warn).
defineEmits(['preview', 'editai']);

const chat = useChatStore();

const visible = computed(() => open.value);   // chrome shows even with 0 todos (empty state + Add-task CTA)

const doneCount = computed(() => chat.todos.filter(t => t.status === 'completed' || t.status === 'cancelled').length);

// Add-task input: Enter commits via the store (dedupe + saveTodos inside),
// then refocus so several tasks can be typed back-to-back.
const newTodo = ref('');
const inputEl = useTemplateRef('inputEl');
const toast = useToast();

// Auto-grow: rows=1 by default, grows with content up to a 5-line cap
// (then scrolls internally) so a long task never eats the panel.
const MAX_PX = 5 * 20 + 12;   // ~5 lines of the panel's 13px scale + padding
function autosize() {
  const el = inputEl.value;
  if (!el) return;
  el.style.height = 'auto';
  el.style.height = Math.min(el.scrollHeight, MAX_PX) + 'px';
  el.style.overflowY = el.scrollHeight > MAX_PX ? 'auto' : 'hidden';
}
watch(newTodo, () => nextTick(autosize));
onMounted(autosize);

/**
 * Re-read this chat's tasks whenever the panel is opened or the chat changes.
 *
 * The panel only ever read `chat.todos` from memory, which is populated by
 * `loadHistory` (opening the chat) or the live `todo_updated` stream. Opening
 * the Tasks panel without having (re)opened the chat therefore showed an empty
 * list — the tasks existed, the panel had simply never asked. Reloading the
 * page re-ran loadHistory, which is why that appeared to fix it.
 */
const refreshing = ref(false);
async function refreshTasks() {
  const id = chat.chatId;
  if (!id || refreshing.value) return;
  refreshing.value = true;
  try {
    const data = await api(`/api/chats/${encodeURIComponent(id)}/todos`);
    if (Array.isArray(data) && Array.isArray(chat.todos)) {
      // Only adopt when it differs: an in-flight edit must not be clobbered by
      // a shape-identical read.
      if (JSON.stringify(data) !== JSON.stringify(chat.todos)) chat.todos.splice(0, chat.todos.length, ...data);
    }
  } catch { /* a failed refresh must not blank what is already shown */ }
  finally { refreshing.value = false; }
}
watch(visible, (isOpen) => { if (isOpen) void refreshTasks(); });
watch(() => chat.chatId, () => { if (visible.value) void refreshTasks(); });
onMounted(() => { if (visible.value) void refreshTasks(); });
function commitTodo() {
  const text = newTodo.value.trim();
  if (!text) return;
  const added = chat.addTodo(text);
  if (!added) {
    // Deliberate dedupe: the todo list is agent-synced (todo_updated SSE
    // overwrites wholesale), so same-text duplicates would corrupt it. Say so.
    toast.add({ severity: 'info', summary: 'Already on the list', detail: 'This exact task is already there — edit it in the list instead.', life: 4000 });
  }
  newTodo.value = '';
  nextTick(() => inputEl.value?.focus());
}

// WsStatusIcon states: pending → muted circle, in_progress → primary
// spinner, completed → primary check, cancelled → muted (the dash).
const STATUS_STATE = {
  in_progress: 'running', completed: 'done', cancelled: 'pending', pending: 'pending',
};
</script>

<template>
  <WsPanel v-model:open="open" panel-id="tasks" title="Tasks"
           :count="chat.todos.length ? doneCount + '/' + chat.todos.length : ''"
           :no-search="true" tab-label="Tasks panel"
           class="tasks-col" :class="{ 'tasks-hidden': !visible }">
    <!-- Add-task composer, TOP of the panel (todo-app pattern): the field
         and its explicit Add button are the first thing the eye lands on;
         new items appear directly beneath it. Enter commits too; Esc clears.
         An explicit button covers users who never reach for Enter. -->
    <template #footer-portal>
      <div class="tasks-composer">
        <textarea v-model="newTodo" ref="inputEl" rows="1"
               class="tasks-input" placeholder="Add a task…"
               aria-label="Add a task"
               :disabled="chat.todosSaving"
               @keydown.enter.exact.prevent="commitTodo"
               @keydown.enter.shift.prevent="newTodo += '\n'"
               @keydown.esc="newTodo = ''"></textarea>
        <button @click="commitTodo" :disabled="chat.todosSaving || !newTodo.trim()"
                title="Add task" aria-label="Add task"
                class="tasks-add">
          <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>
        </button>
      </div>
    </template>

    <ol class="tasks-list" aria-live="polite">
      <li v-for="todo in chat.todos" :key="todo.id" class="todo-row"
          :data-status="todo.status">
        <WsStatusIcon :state="STATUS_STATE[todo.status] || 'pending'" :size="14" class="todo-status" />
        <span role="button" tabindex="0"
              class="todo-text"
              :title="['pending','completed'].includes(todo.status) ? 'Toggle done' : undefined"
              @click="chat.toggleTodo(todo.id)"
              @keydown.enter="chat.toggleTodo(todo.id)"
              @keydown.space.prevent="chat.toggleTodo(todo.id)">{{ todo.content }}</span>
        <button @click="chat.removeTodo(todo.id)" title="Remove task" aria-label="Remove task"
                class="todo-remove">
          <svg viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 6l12 12M18 6L6 18"/></svg>
        </button>
      </li>
      <li v-if="!chat.todos.length" class="tasks-empty">
        <WsPanelEmpty icon="check-circle" label="No tasks yet."
                      hint="Tasks are the agent's plan for this conversation — it adds them as it works and checks them off when done. Add your own above, or tick them off yourself." />
      </li>
    </ol>
  </WsPanel>
</template>

<style scoped>
/* Column placement lives on the host side (Chat.vue panelsCol) — WsPanel
   owns the slide/inert/sheet mechanics; we only add the entrance motion
   the legacy .tasks-col had (token motion). */
.tasks-col :deep(.ws-panel-card) { animation: tasksIn var(--ws-dur-base) var(--ws-ease-out) both; }
@keyframes tasksIn { from { opacity: 0; transform: translateX(20px); } to { opacity: 1; transform: none; } }

/* Display-none when hidden keeps the store-driven render at zero cost
   (WsPanel stays mounted underneath for the feed). */
.tasks-col.tasks-hidden { display: none; }

/* Composer: pinned above the list (footer-portal), hairline top. */
.tasks-composer {
  flex: none; display: flex; align-items: center; gap: 6px;
  padding: 10px 16px; border-top: 1px solid var(--ws-border);
  background: var(--ws-surface);
}
.tasks-input {
  flex: 1; min-width: 0; resize: none;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); line-height: 20px; min-height: 32px;
  padding: 6px 10px; overflow: hidden;
  transition: border-color var(--ws-dur-fast) ease;
}
.tasks-input::placeholder { color: var(--ws-muted); }
.tasks-input:focus { border-color: var(--ws-primary); outline: none; }
.tasks-input:disabled { background: var(--ws-surface-50); color: var(--ws-muted); }
@media (max-width: 640px) { .tasks-input { font-size: var(--ws-fs-16); } }

.tasks-add {
  flex: none; width: 32px; height: 32px; display: grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-md); background: none;
  color: var(--ws-muted); cursor: pointer;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.tasks-add:hover:not(:disabled) { background: var(--ws-primary-light); color: var(--ws-primary); }
.tasks-add:disabled { opacity: .4; cursor: not-allowed; }

.tasks-list { list-style: none; margin: 0; padding: 4px 8px; }

/* Row anatomy: status · text · spacer · ✕. Hover tint slide; the ✕ is
   hover/focus-within only on pointer devices, ALWAYS visible on touch. */
.todo-row {
  display: flex; align-items: flex-start; gap: 10px;
  min-height: var(--ws-row-h); padding: 6px 10px;
  border-radius: var(--ws-radius-md);
  font-size: var(--ws-fs-13);
  transition: background var(--ws-dur-fast) ease;
}
.todo-row:hover { background: var(--ws-surface-50); }
.todo-row[data-status='in_progress'] { color: var(--ws-ink); font-weight: 500; }
.todo-row[data-status='completed'], .todo-row[data-status='cancelled'] { color: var(--ws-muted); }
.todo-row[data-status='pending'] { color: var(--ws-muted); }
.todo-status { margin-top: 2px; }

.todo-text {
  flex: 1; min-width: 0; text-align: left; cursor: pointer;
  overflow-wrap: anywhere;
}
.todo-row[data-status='completed'] .todo-text,
.todo-row[data-status='cancelled'] .todo-text { text-decoration: line-through; }

.todo-remove {
  flex: none; width: 20px; height: 20px; margin-top: 1px;
  display: grid; place-items: center;
  border: 0; border-radius: var(--ws-radius-sm); background: none;
  color: var(--ws-muted); cursor: pointer;
  opacity: 0; transition: opacity var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.todo-row:hover .todo-remove, .todo-row:focus-within .todo-remove { opacity: 1; }
.todo-remove:hover { color: var(--ws-error); }
@media (hover: none) { .todo-remove { opacity: 1; } }



@media (prefers-reduced-motion: reduce) {
  .tasks-col :deep(.ws-panel-card) { animation: none; }
}
</style>
