# Security Policy

## Reporting a Vulnerability
If you discover a security vulnerability in AjelixCode (such as workspace path traversal, symlink escape, IPC boundary bypass, or credential handling), please **do not** open a public GitHub issue.

Report it privately by emailing **security@ajelix.com** with:
- A clear description of the issue and affected component (`crates/ajelix-agent`, `src-tauri`, or `src`)
- Steps to reproduce or a proof of concept
- Any suggested mitigation

We will acknowledge your report promptly and coordinate a fix before public disclosure.

## Security Model
- **Workspace confinement:** File reads, writes, edits, and searches are confined to the active project folder (with symlink escape protection). Access outside the project requires explicit per-project external directory grants.
- **Credential storage:** OIDC refresh tokens, MCP secrets, and custom BYOK provider API keys are stored only in the OS keyring (`com.ajelix.desktop`) and never written to plain JSON settings files.
- **Preview isolation:** Workspace HTML previews render in a sandboxed cross-origin `<iframe>` served via the workspace-confined `workspace-preview://` protocol with zero Tauri IPC access, and any `preview-*` child webview has IPC commands rejected by the central invoke handler.
- **Project hooks:** Per-project `.ajelix/hooks.json` execution is disabled by default unless explicitly opted in (`AJELIX_ENABLE_PROJECT_HOOKS=1`).
- **External links:** Only `http://`, `https://`, and `mailto:` links are permitted to open in the system browser.
