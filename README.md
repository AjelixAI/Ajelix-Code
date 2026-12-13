<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./src/assets/ajelixcode-logo-dark-bg@2x.png">
    <source media="(prefers-color-scheme: light)" srcset="./src/assets/ajelixcode-logo-light-bg@2x.png">
    <img alt="AjelixCode" src="./src/assets/ajelixcode-logo-light-bg@2x.png" width="240">
  </picture>
</p>

<h3 align="center">Sovereign, local-first AI coding agent — built in Rust.</h3>

<p align="center">
  <a href="https://github.com/AjelixAI/Ajelix-Code/releases/latest"><img src="https://img.shields.io/github/v/release/AjelixAI/Ajelix-Code?label=release&color=6d28d9" alt="Latest release"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-blue.svg" alt="Apache 2.0 License"></a>
  <img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri%202-orange.svg" alt="Built with Rust and Tauri 2">
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux-lightgrey.svg" alt="Windows and Linux">
</p>

<p align="center">
  <a href="https://github.com/AjelixAI/Ajelix-Code/releases/latest"><strong>Download Latest Release</strong></a>
  &nbsp;&middot;&nbsp;
  <a href="https://console.ajelix.com">Ajelix Cloud</a>
  &nbsp;&middot;&nbsp;
  <a href="#build-from-source">Build from Source</a>
  &nbsp;&middot;&nbsp;
  <a href="./SECURITY.md">Security</a>
</p>

---

> [!NOTE]
> **Public Beta:** AjelixCode is in active development — expect rapid improvements, UI refinements, new capabilities, and occasional breaking changes as we work toward `v1.0`. Bug reports, ideas, and PRs are very welcome via [GitHub Issues](https://github.com/AjelixAI/Ajelix-Code/issues).

## Mission

AI coding tools shouldn't force you to choose between speed, privacy, and model freedom. **AjelixCode** is a native (~17 MB) desktop coding agent that runs directly on your local folders — **no telemetry, no vendor lock-in**.

- **100% Local or Self-Hosted:** Connect **Ollama**, **LM Studio**, **vLLM**, **llama.cpp**, LAN/Tailscale servers, or any OpenAI-compatible API — no account required.
- **Sovereign Ajelix Cloud:** When you choose **Ajelix Cloud**, models run exclusively on **GPUs owned and operated by Ajelix** — **zero third-party AI providers** and **never trained on your data**, backed by **full tamper-evident audit logs and enterprise RBAC**.

Use local servers and Ajelix Cloud individually or side by side, with per-chat and per-agent model switching.

## Download

| Platform | Package | Notes |
|---|---|---|
| **Windows (x64)** | [`.exe` Installer](https://github.com/AjelixAI/Ajelix-Code/releases/latest) | Code-signed · auto-updates |
| **Linux (Ubuntu / Debian)** | [`.deb` Package](https://github.com/AjelixAI/Ajelix-Code/releases/latest) | `sudo apt install ./AjelixCode_*_amd64.deb` |
| **Linux (Universal)** | [`.AppImage`](https://github.com/AjelixAI/Ajelix-Code/releases/latest) | `chmod +x` and run · auto-updates |

> **macOS:** Supported by the Rust + Tauri 2 stack via [Build from Source](#build-from-source); signed macOS builds are on the roadmap.

## Why AjelixCode

- **Rust agent engine (`crates/ajelix-agent`):** Async streaming loop, deterministic addressable context compaction (ARC), automatic `/v1/models` context-window detection, tool batching, and durable JSONL run recovery.
- **Native workspace tools:** `.gitignore`-aware SIMD `grep` & `glob`, multi-file atomic `apply_patch`, native file drag-and-drop (up to 2 GiB), and per-turn checkpoints with one-click `/rewind`.
- **Built-in multi-language LSP:** Automatic diagnostics for Rust, TypeScript/JavaScript, Vue, Python, Go, C#, C/C++, PHP, and Java, plus custom `.ajelix/lsp.json` overrides.
- **Subagents, Plan Mode & Extensibility:** Parallel subagents in isolated git worktrees, read-only `/plan` mode, `/` slash commands, project hooks (`.ajelix/hooks.json`), custom agents (including full system-prompt override), skills, plugins, and MCP servers.
- **Multi-provider freedom:** Switch models per chat or per agent across Ajelix Cloud and any number of local/BYOK providers. Auto-detects context lengths up to 1M+ tokens with an optional manual override in **Settings → Models**.
- **Security by default:** Workspace path & symlink confinement, sandboxed HTML previews (`workspace-preview://`), and OS-keyring credential storage (`com.ajelix.desktop` — never written to JSON).

## Build from Source

**Prerequisites:** Node.js 20+, Rust 1.85+, and [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/) for your OS.

```bash
git clone https://github.com/AjelixAI/Ajelix-Code.git
cd Ajelix-Code
npm install
npm run ajelix dev
```

On first launch, choose **Use local server** (Ollama, LM Studio, vLLM, llama.cpp, or any OpenAI-compatible endpoint — no account required) or **Sign in with Ajelix Cloud**.

```bash
# Verify workspace
cargo test --workspace
npm test
npm run build
```

<details>
<summary>Build a local installer without release signing keys</summary>

```bash
# Linux / macOS / Git Bash
npm run ajelix build -- --config '{"bundle":{"createUpdaterArtifacts":false}}'
```
```powershell
# Windows PowerShell
npm run ajelix build -- --config '{\"bundle\":{\"createUpdaterArtifacts\":false}}'
```
</details>

## Architecture

| Path | Responsibility |
|---|---|
| `crates/ajelix-agent` | Host-agnostic async Rust agent engine (streaming, tool loop, ARC compaction, resilience). Zero Tauri dependency. |
| `src-tauri` | Native Tauri 2 host: OIDC & BYOK providers, OS keyring, JSONL storage, workspace/git/LSP/MCP tools, and headless `ajelix-run`. |
| `src` | Vue 3 desktop UI: conversation view, composer, searchable model picker, file explorer, Monaco/PDF/HTML preview, git diff, skills, MCP, and agent builder. |

## Security & Contributing

- **Vulnerability reporting:** [SECURITY.md](./SECURITY.md)
- **Contributing:** [CONTRIBUTING.md](./CONTRIBUTING.md)
- **Code of Conduct:** [CODE_OF_CONDUCT.md](./CODE_OF_CONDUCT.md)
- **License:** [Apache License 2.0](./LICENSE)
