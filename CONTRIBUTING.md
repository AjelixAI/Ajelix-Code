# Contributing to AjelixCode

Thank you for your interest in contributing to AjelixCode!

## Prerequisites
- **Node.js** 20+
- **Rust** 1.85+ (with Cargo)
- **Tauri 2 platform prerequisites** (WebView2 + MSVC Build Tools on Windows, Xcode Command Line Tools on macOS, WebKitGTK on Linux)

## Local development
```bash
npm install
npm run ajelix dev
```

You can test with an **Ajelix account**, a local server (**Ollama**, **LM Studio**, **vLLM**, **llama.cpp**), or any OpenAI-compatible API in **Settings → Models** (`Ctrl+,`).

## Running checks before opening a PR
```bash
cargo test --workspace
npm test
npm run build
```

## Pull request guidelines
- Keep PRs focused and well-scoped.
- Add or update unit tests (Rust `#[test]` or Vitest `*.test.js`) for behavioral changes.
- Never commit API keys, `.env.*` files, or updater signing keys (`*.key`).
- All contributions are licensed under the [Apache-2.0 License](./LICENSE).
