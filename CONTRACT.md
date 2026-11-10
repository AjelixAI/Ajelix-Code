# AjelixCode engineering contract

## Product

A compact, chat-first, local-first agentic software engineering application.
Conversations occupy the center, chats are on the left, and workspace apps are on
the right. It is not an editor-first IDE. The visual source is Ajelix Cloud Chat;
the behavioral engine source is `Ajelix_AI_Agent.Sdk` (C#). Qoder/Cline desktop
are interaction references only.

Tauri 2 + Rust backend + Vue 3 compiled to static assets. No Electron, Bun,
Node runtime, Monaco, PDF viewer, speech stack, or other heavy UI runtime in the
shipped app. Node is build tooling only. Windows, macOS, and Linux must use the
same Rust modules; platform-specific code stays behind `cfg`.

Account is cloud, data is local: users sign in through the existing
`auth.ajelix.com` flow and use their Ajelix account/API. Projects, conversations,
files, skills, agent definitions, MCP configurations, playbooks, knowledge,
tasks, and settings are local. Secrets live in the OS keyring, never JSON.

## Workspace

- `crates/ajelix-agent`: host-agnostic Rust port of the C# SDK. No Tauri types.
- `src-tauri`: desktop host, local storage, local tools, account/auth, IPC.
- `src`: Vue/Pinia frontend and copied Ajelix design system.

## Engine fidelity

Port the C# SDK's public behavior: agent loop and updates, streaming assembly,
provider, tools and output bounds, branch/history, context preparation and
sanitizing, compaction and input budget, middleware, resilience, orchestration
(sequential/parallel/iterative/debate/router), and LLM call observation. Do not
silently drop orchestration or observer support. Keep 48-hour/default constants
for parity; hosts can choose lower budgets explicitly. Tokenizer is a separate
utility rather than a method on persistence. Dependency injection is replaced by
explicit structs/traits, not a second DI framework.

Important invariants: MessageStart per iteration, LoopComplete always; streamed
retry emits reset before replay; cancellation abandons buffered work; tool
results retain call order; history persists assistant/tool pairs; system dedupe
keeps first; orphaned tool results are dropped; unset sampling parameters are
omitted; provider SSE reads race cancellation; exact token accounting uses the
serialized messages; o200k_base with chars/4 fallback.

## Local data

Use Tauri's app-data directory for account-level state:

- `settings.json` — non-secret preferences and last active project/chat.
- `projects.json` — local workspace registry, instructions, colors, and optional icons.
- `skills/<id>/SKILL.md` — local skills and metadata.
- `agents/<id>.json` — local agent builder definitions.
- `mcp.json` — stdio/streamable-HTTP connection manifests, `secretRef` only.
- `playbooks/<id>.md`, `knowledge/<id>/…` — local product content.
- `chats/<project-id>/<chat-id>.jsonl` — durable message/update history.
- Web storage `aj.steerQueues` — per-chat pending steering FIFOs. Queue item
  UUIDs are reused as `clientRequestId` during ordinary-send delivery.

Each project may also have `.ajelix/` for project-local tasks, checkpoints, and
logs. Never read or write outside the selected workspace for workspace tools
without explicit user action. Credentials use service `com.ajelix.desktop`.

Use atomic writes, bounded reads, and no console windows for child processes.
Blocking filesystem/process work runs on Tauri's blocking pool. Stream updates
are coalesced without losing event ordering.

## IPC commands

All arguments and results use camelCase JSON. Errors are explicit strings; never
return fabricated success.

Account/model:
- `auth_status() -> {signedIn, account?}`
- `auth_sign_in() -> {account}` (system browser + loopback/PKCE as supported by
  the existing Ajelix identity service)
- `auth_sign_out()`
- `models_list() -> ModelSummary[]`

Projects/chats:
- `app_bootstrap() -> BootstrapState`
- `project_open(path) -> Project`
- `project_create(path, name?) -> Project`
- `project_update(project)`, `project_delete(id)`
- `chat_list(projectId, query?) -> ChatSummary[]`
- `chat_create(projectId, agentId?) -> ChatSummary`
- `chat_get(chatId) -> ChatHistory`
- `chat_rename(chatId, topic)`, `chat_star(chatId, starred)`, `chat_delete(chatId)`
- `send_message({chatId, content, agentId?, model?, parentMessageId?,
  clientRequestId, reasoningEffort?, version?, steerAfter?, files}) -> {runId, chatId}`
- `cancel_run(chatId)`, `steer_run(chatId, content)`,
  `steer_sync(chatId, pending)`
- `run_events(chatId, runId, after?) -> RunEvent[]` (strictly after the cursor,
  including the terminal `done` record)
- `submit_tool_result({requestId, result?, error?})`
- `todos_set(chatId, todos)`

Workspace:
- `fs_list(projectId, path?)`, `fs_read(projectId, path)`
- `fs_write(projectId, path, content)`, `fs_mkdir(projectId, path)`
- `fs_move(projectId, source, target)`, `fs_copy(projectId, source, target)`
- `fs_delete(projectId, path)`, `fs_search(projectId, query, limit?)`
- `git_status(projectId)`, `git_diff(projectId, path?)`,
  `git_restore(projectId, path)`

Product apps:
- `skills_list/skill_save/skill_delete`
- `agents_list/agent_save/agent_delete`
- `mcp_list/mcp_save/mcp_delete/mcp_test`
- `playbooks_list/playbook_save/playbook_delete`
- `knowledge_list/knowledge_save/knowledge_delete`
- `tasks_list(chatId)`

Settings:
- `settings_get()`, `settings_save(settings)`

## Events

`run-event` payload:
`{runId, chatId, sequence: string, event: string, data: string}` where `data` is
the JSON string expected by Cloud Chat's `utils/stream.js` reducer. Sequence is
monotonic within a run and has the comparable `<n>-0` form. Persist the event
before emitting it. Keep event names exactly:
`message_start`, `content`, `reasoning`, `tool_call_delta`, `tool_executing`,
`tool_complete`, `turn_complete`, `message_complete`, `loop_complete`,
`retrying`, `stream_reset`, `error`, `run_timeout`, `cancelled`, `topic`,
`todo_updated`, `tool_request`, `heartbeat`, `playbooks_changed`,
`knowledgebases_changed`, `agent_handoff`.

`run-done` payload: `{runId, chatId, sequence, state}` where `state` is
`Completed`, `Failed`, or `Cancelled`. Chat list/history snapshots expose the
current `{runId, state}` (`Running` or terminal). Terminal state is absorbing
for the same run; stale runs and old event cursors cannot finalize a newer run.
`auth-changed`: `{signedIn, account?}`.
`product-changed`: `{kind, id?}` for skills/agents/mcp/playbooks/knowledge/files.

## Frontend

Reuse Cloud Chat's design tokens, Switzer fonts, brand assets, chat rows,
composer behavior, `utils/stream.js`, `utils/history.js`, and their tests.
Preserve one streaming placeholder per run, per-chat sessions, branch semantics,
and terminal buffer flushing. Replace transport only. Cloud organization,
sharing, WOPI, speech, and server preview infrastructure are out of scope;
skills, MCP, playbooks, knowledge, and agent builder are in scope as LOCAL apps.
No mock success or demo-only data in the product path.

## Verification

Rust unit/integration tests mirror the C# behavioral fixtures. Frontend tests
reuse the stream/history reducers. The final app must be launched and exercised:
sign-in boundary, project selection, real model chat if credentials are
available, local file edit, command execution, skill/agent/MCP CRUD and real MCP
stdio discovery, cancellation, persistence across restart, and visual review.
