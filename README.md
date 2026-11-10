# AjelixCode

AjelixCode is a local-first agent desktop app. Vue 3 provides the interface, Tauri 2 provides the thin native shell, and `crates/ajelix-agent` contains the host-agnostic async Rust agent engine.

The existing Tauri identifier (`com.ajelix.desktop`), OIDC client (`ajelix-desktop`), keyring service, and app-data location intentionally remain unchanged so existing sign-in state and local data stay compatible after the rebrand.

## Run

Prerequisites: Node.js, Rust (1.85+), and the Tauri platform prerequisites.

```bash
npm install
npm run tauri dev
```

Create or open a project folder, then sign in with an Ajelix account to use hosted models. Project files remain in the selected folder; the app does not copy the workspace into its data directory.

## Build and verify

```bash
cargo test --workspace
npm test
npm run build
npm run tauri build
```

The C# SDK parity fixtures live in `AJelix_Platform_Core/Ajelix_Unit_Tests/AgentFrameworkUnitTests.cs`.

## Architecture

- `crates/ajelix-agent`: provider streaming, agent loop, tool execution, memory and compaction, middleware, resilience, orchestration, and durable-run collection. It has no Tauri dependency.
- `src-tauri`: authentication, local persistence, workspace-constrained tools, MCP transports, and Tauri commands/events.
- `src`: the existing Ajelix chat and workspace interface, adapted to local Tauri commands rather than a local HTTP server.

File reads and searches are workspace-scoped. Writes, edits, and shell commands execute automatically within the same workspace and process limits; no manual approval is required. MCP servers are discovered before a run and their tools are exposed alongside local tools. Hosted model calls use the OpenAI-compatible endpoint at `https://console.api.ajelix.com/api/v1`.

Context compaction uses deterministic addressable compaction (ARC). At 90% of the usable input budget, the active prompt is replaced with a deterministic checkpoint, archived observation IDs, and a protected recent tail. No auxiliary summarization model is called. Original messages remain unchanged in the local JSONL history; the `recall` tool retrieves exact content by ID or searches the current chat.

Composer drafts are persisted per chat and restored after reloads or chat switches. Steering FIFOs are also persisted per chat: pending text survives reloads and chat switches, and each queue item's UUID becomes its eventual `clientRequestId`, so recovery after an acceptance/dequeue race cannot duplicate the run. While an agent run is active, sending text adds it to that chat's FIFO and raises only a graceful-stop flag. The current model response and tool batch finish, then the run completes at the next loop boundary without another provider call; steering content is not injected into that run's model history or persisted by `steer_run`. On `done`, exactly one queued item starts through the ordinary `sendMessage` path as a normal durable user turn. Further queued items wait for their own `done` and re-arm the flag through `steerAfter`, preserving user → assistant alternation. Removing the last queued item clears the flag; switching chats/projects preserves each chat's queue and discards only unsent attachments. Stop-signal failures remove the queued item, and an already-ended run falls back to an ordinary run without double-sending. No Redis or external coordination service is used.

Chat snapshots carry `{runId, state}` (`Running`, `Completed`, `Failed`, or `Cancelled`). Every persisted and live event has a run-scoped monotonic sequence; reconnects replay strictly after the last cursor, live events buffer during replay, stale sources/runs are isolated, and terminal delivery finalizes exactly once. A process restart marks interrupted runs failed instead of leaving permanent spinners. Repeating a `clientRequestId` returns the original accepted run without another provider call or durable user row. Ordinary sends validate fork parents against the same chat, and attachment-only messages are supported. Cancellation drains to exactly one terminal `LoopComplete` while retaining partial assistant/tool history.

Folder uploads use one logical batch with per-file `filePath` directories and real monotonic byte/save progress in the native adapter. Preview supports editing eligible files directly, fork-on-save for read-only content, and the existing isolated native HTML webview. Production builds run an undefined-binding scope check before Vite compilation.

Markdown display rendering uses one sanitization boundary for chat prose, streaming output, and file previews. Absolute `/mnt/` file paths become relative file pills and absolute directories become readable relative text; non-file code spans remain unchanged.

## Local data

On Windows, application data is stored under `%APPDATA%\com.ajelix.desktop`:

| Path | Contents |
|---|---|
| `settings.json` | UI and model settings |
| `projects.json` | Project IDs, names, workspace paths, instructions, colors, and optional icon data |
| `chats/<project-id>/<chat-id>.jsonl` | Chat metadata, durable messages, and run updates |
| `skills/<skill-id>/` | Skill metadata and `SKILL.md` |
| `agents/<agent-id>.json` | Reusable agent definitions |
| `playbooks/` | Reusable playbooks |
| `knowledge/` | Knowledge-base definitions and content |
| `mcp.json` | MCP server manifests; secret values use keyring references |
| `account.json` | Non-secret account metadata only |

Chat files are capped at 32 MiB. Writes use atomic replacement where applicable. Deleting a project removes its local chat history but does not delete the workspace folder.

Inline chat images are stored as content-addressed files under the project's `chat-attachments/` directory. Chat history stores project-scoped `ajelix-attachment://` references rather than base64 payloads; model requests hydrate the referenced bytes, and the composer and retry actions resolve the same references. A message accepts at most 10 images, 12 MiB per image, and 24 MiB in aggregate.

Workspace HTML applications open in a native child webview embedded in the existing preview pane, served by the read-only `workspace-preview://` protocol. Relative scripts, styles, modules, images, and other assets resolve directly from the project workspace without HTML rewriting. Protocol paths use the same traversal and symlink confinement checks as other workspace operations. The child webview follows the pane bounds, hides outside the Preview tab, and receives no Tauri command capabilities; IPC permissions are restricted to the main webview and the central invoke handler rejects all application commands originating from `preview-*` webviews. Virtual chat snippets retain a sandboxed in-memory preview.

## Account and credentials

Sign-in uses the system browser and OIDC Authorization Code with PKCE against `https://auth.ajelix.com/`. The loopback callback is `http://127.0.0.1:45871/callback`.

- The refresh token is stored only in the OS keyring under service `com.ajelix.desktop`, entry `oidc-refresh-token`.
- Access and ID tokens are kept in memory and are never persisted.
- `account.json` contains only subject, email, display name, organization, and tenant metadata.
- Signing out removes the refresh-token keyring entry and `account.json`.
- Only one desktop instance is allowed, preventing concurrent refresh-token rotation between app processes.

Local projects and product definitions can be inspected while signed out. Hosted model discovery and agent runs require sign-in and an account with available model access and allowance.

## Migration and backup

This build does not import Ajelix Cloud Chat conversations or synchronize cloud projects. Open an existing local folder as a project to work on its files in place.

To move local data to another machine, close Ajelix and copy `%APPDATA%\com.ajelix.desktop`. Workspace folders must be copied separately, and project paths may need to be updated after the move. Keyring entries do not travel with the data directory; sign in again on the new machine. No cloud-history migration or keyring export is performed.
