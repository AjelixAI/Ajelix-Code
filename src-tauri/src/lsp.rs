//! Opt-in, zero-bloat LSP post-edit diagnostics.
//!
//! Never bundles language servers into the installer. Lazily auto-detects
//! language servers already installed in the project (`node_modules/.bin`,
//! `.venv`) or on `PATH` (including Windows `.cmd` shims), plus optional
//! project-local `.ajelix/lsp.json` overrides for any language.
//!
//! Collects diagnostics via both push (`textDocument/publishDiagnostics`) and
//! LSP 3.17 pull (`textDocument/diagnostic`), and returns newly surfaced errors
//! directly inside `edit_file` / `write_file` / `apply_patch` tool output —
//! zero new tool schemas added.

use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{oneshot, Mutex, Notify};

const IDLE_SHUTDOWN: Duration = Duration::from_secs(600);
const MAX_DIAGNOSTICS: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticItem {
    pub line: u64,
    pub col: u64,
    pub severity: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedServer {
    /// Process-sharing key (e.g. `.ts` and `.js` both use `"typescript"` so
    /// one `typescript-language-server` serves both without duplicating RAM).
    pub server_key: String,
    /// LSP `textDocument.languageId` sent on `didOpen`.
    pub language_id: String,
    /// Ordered candidate `(binary, args)` pairs tried until one is found.
    pub candidates: Vec<(String, Vec<String>)>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct CustomLspFile {
    #[serde(default)]
    servers: Vec<CustomLspRule>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CustomLspRule {
    extensions: Vec<String>,
    #[serde(default)]
    language_id: Option<String>,
    #[serde(default)]
    server_key: Option<String>,
    command: String,
    #[serde(default)]
    args: Vec<String>,
}

/// Resolve which LSP server(s) handle `file_path` inside `project_root`.
/// Checks optional `.ajelix/lsp.json` first, then built-in language defaults.
pub fn resolve_server_for_path(project_root: &Path, file_path: &Path) -> Option<ResolvedServer> {
    let ext = file_path.extension()?.to_str()?.to_ascii_lowercase();

    // 1. Project-local `.ajelix/lsp.json` override (supports any language).
    let custom_cfg = project_root.join(".ajelix").join("lsp.json");
    if let Ok(raw) = std::fs::read_to_string(&custom_cfg) {
        if let Ok(parsed) = serde_json::from_str::<CustomLspFile>(&raw) {
            for rule in parsed.servers {
                let matched = rule.extensions.iter().any(|e| {
                    e.trim()
                        .trim_start_matches('.')
                        .eq_ignore_ascii_case(&ext)
                });
                if matched && !rule.command.trim().is_empty() {
                    let language_id = rule
                        .language_id
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| ext.clone());
                    let server_key = rule
                        .server_key
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("custom:{}", rule.command.trim()));
                    return Some(ResolvedServer {
                        server_key,
                        language_id,
                        candidates: vec![(rule.command.trim().to_owned(), rule.args)],
                    });
                }
            }
        }
    }

    // 2. Built-in multi-language defaults with sensible fallbacks.
    let pair = |bin: &str, args: &[&str]| {
        (
            bin.to_owned(),
            args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
        )
    };
    match ext.as_str() {
        "rs" => Some(ResolvedServer {
            server_key: "rust".into(),
            language_id: "rust".into(),
            candidates: vec![pair("rust-analyzer", &[])],
        }),
        "ts" | "tsx" => Some(ResolvedServer {
            server_key: "typescript".into(),
            language_id: "typescript".into(),
            candidates: vec![pair("typescript-language-server", &["--stdio"])],
        }),
        "js" | "jsx" | "mjs" | "cjs" => Some(ResolvedServer {
            // Shares the exact same `typescript-language-server` instance as `.ts`.
            server_key: "typescript".into(),
            language_id: "javascript".into(),
            candidates: vec![pair("typescript-language-server", &["--stdio"])],
        }),
        "vue" => Some(ResolvedServer {
            server_key: "vue".into(),
            language_id: "vue".into(),
            candidates: vec![pair("vue-language-server", &["--stdio"])],
        }),
        "py" => Some(ResolvedServer {
            server_key: "python".into(),
            language_id: "python".into(),
            candidates: vec![
                pair("basedpyright-langserver", &["--stdio"]),
                pair("pyright-langserver", &["--stdio"]),
                pair("pylsp", &[]),
            ],
        }),
        "go" => Some(ResolvedServer {
            server_key: "go".into(),
            language_id: "go".into(),
            candidates: vec![pair("gopls", &[])],
        }),
        "cs" => Some(ResolvedServer {
            server_key: "csharp".into(),
            language_id: "csharp".into(),
            candidates: vec![pair("csharp-ls", &[])],
        }),
        "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" => Some(ResolvedServer {
            server_key: "clangd".into(),
            language_id: if ext == "c" { "c".into() } else { "cpp".into() },
            candidates: vec![pair("clangd", &[])],
        }),
        "php" => Some(ResolvedServer {
            server_key: "php".into(),
            language_id: "php".into(),
            candidates: vec![
                pair("intelephense", &["--stdio"]),
                pair("phpactor", &["language-server"]),
            ],
        }),
        "java" => Some(ResolvedServer {
            server_key: "java".into(),
            language_id: "java".into(),
            candidates: vec![pair("jdtls", &[])],
        }),
        _ => None,
    }
}

/// Resolve an executable path across project-local tool bins (`node_modules/.bin`,
/// `.venv`) and `PATH`, handling Windows `.exe` / `.cmd` / `.bat` npm shims.
pub fn resolve_server_binary(project_root: &Path, bin: &str) -> Option<PathBuf> {
    let raw = Path::new(bin);
    if raw.is_absolute() || bin.contains('/') || bin.contains('\\') {
        return probe_executable_file(raw);
    }

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    // 1. Project-local Node & Python virtualenvs take priority.
    search_dirs.push(project_root.join("node_modules").join(".bin"));
    #[cfg(windows)]
    {
        search_dirs.push(project_root.join(".venv").join("Scripts"));
        search_dirs.push(project_root.join("venv").join("Scripts"));
    }
    #[cfg(not(windows))]
    {
        search_dirs.push(project_root.join(".venv").join("bin"));
        search_dirs.push(project_root.join("venv").join("bin"));
    }

    // 2. Process PATH.
    if let Some(path_var) = std::env::var_os("PATH") {
        search_dirs.extend(std::env::split_paths(&path_var));
    }

    // 3. Common user tool install locations.
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            search_dirs.push(PathBuf::from(appdata).join("npm"));
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            search_dirs.push(PathBuf::from(profile).join(".cargo").join("bin"));
        }
    }
    #[cfg(not(windows))]
    {
        search_dirs.push(PathBuf::from("/opt/homebrew/bin"));
        search_dirs.push(PathBuf::from("/usr/local/bin"));
        if let Ok(home) = std::env::var("HOME") {
            let home_path = PathBuf::from(home);
            search_dirs.push(home_path.join(".cargo").join("bin"));
            search_dirs.push(home_path.join(".local").join("bin"));
        }
    }

    for dir in search_dirs {
        if let Some(found) = probe_executable_file(&dir.join(bin)) {
            return Some(found);
        }
    }
    None
}

fn probe_executable_file(base: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if base.extension().is_some() {
            return base.is_file().then(|| base.to_path_buf());
        }
        for ext in ["exe", "cmd", "bat"] {
            let candidate = base.with_extension(ext);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        base.is_file().then(|| base.to_path_buf())
    }
    #[cfg(not(windows))]
    {
        base.is_file().then(|| base.to_path_buf())
    }
}

fn build_server_command(resolved: &Path, args: &[String], project_root: &Path) -> tokio::process::Command {
    #[cfg(windows)]
    let mut cmd = {
        let is_batch = resolved
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
        if is_batch {
            let mut c = tokio::process::Command::new("cmd.exe");
            c.arg("/D").arg("/C").arg(resolved).args(args);
            c
        } else {
            let mut c = tokio::process::Command::new(resolved);
            c.args(args);
            c
        }
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = tokio::process::Command::new(resolved);
        c.args(args);
        c
    };

    cmd.current_dir(project_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.as_std_mut().creation_flags(0x0800_0000);
    }
    cmd
}

struct LspClient {
    _child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    versions: HashMap<String, i64>,
    diagnostics: Arc<Mutex<HashMap<String, Vec<DiagnosticItem>>>>,
    notify: Arc<Notify>,
    supports_pull: bool,
    last_used: Instant,
}

#[derive(Clone, Default)]
pub struct LspManager {
    clients: Arc<Mutex<HashMap<(PathBuf, String), Arc<Mutex<LspClient>>>>>,
    unavailable: Arc<Mutex<HashMap<(PathBuf, String), Instant>>>,
}

impl LspManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Notify the matching language server (if installed locally or on PATH)
    /// about an edit and collect diagnostics within `wait`. Completely fail-soft:
    /// returns an empty string when no server is installed or no diagnostics arrive.
    pub async fn diagnostics_after_edit(
        &self,
        project_root: &Path,
        file_path: &Path,
        content: &str,
        wait: Duration,
    ) -> String {
        let Some(spec) = resolve_server_for_path(project_root, file_path) else {
            return String::new();
        };
        let Some(client) = self.get_or_start(project_root, &spec).await else {
            return String::new();
        };

        let uri = file_uri(file_path);
        let uri_key = canonical_uri_key(&uri);

        let (stdin, pending, notify, store, supports_pull, pull_id) = {
            let mut guard = client.lock().await;
            guard.last_used = Instant::now();
            let already_open = guard.versions.contains_key(&uri_key);
            let version = guard.versions.entry(uri_key.clone()).or_insert(0);
            *version += 1;
            let ver = *version;

            // Clear stale cached diagnostics for this file before sending the edit.
            guard.diagnostics.lock().await.remove(&uri_key);

            let notification = if !already_open {
                json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/didOpen",
                    "params": {
                        "textDocument": {
                            "uri": uri,
                            "languageId": spec.language_id,
                            "version": ver,
                            "text": content,
                        }
                    }
                })
            } else {
                json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/didChange",
                    "params": {
                        "textDocument": { "uri": uri, "version": ver },
                        "contentChanges": [{ "text": content }],
                    }
                })
            };

            let did_save = json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didSave",
                "params": {
                    "textDocument": { "uri": uri },
                    "text": content,
                }
            });

            {
                let mut writer = guard.stdin.lock().await;
                if write_lsp_message(&mut writer, &notification).await.is_err() {
                    return String::new();
                }
                let _ = write_lsp_message(&mut writer, &did_save).await;
            }

            let pull_id = if guard.supports_pull {
                Some(guard.next_id.fetch_add(1, Ordering::Relaxed))
            } else {
                None
            };

            (
                guard.stdin.clone(),
                guard.pending.clone(),
                guard.notify.clone(),
                guard.diagnostics.clone(),
                guard.supports_pull,
                pull_id,
            )
        };

        let deadline = Instant::now() + wait;

        // 1. If the server supports LSP 3.17 pull diagnostics (`textDocument/diagnostic`,
        //    e.g. rust-analyzer), request them directly — catches native type errors
        //    immediately once indexed without waiting on flycheck.
        if supports_pull {
            if let Some(id) = pull_id {
                if let Some(pulled) = request_pull_diagnostics(
                    &stdin,
                    &pending,
                    id,
                    &uri,
                    deadline.saturating_duration_since(Instant::now()),
                )
                .await
                {
                    if pulled.iter().any(|d| d.severity == "error") {
                        return format_diagnostics(file_path, project_root, &pulled);
                    }
                }
            }
        }

        // 2. Also watch push `textDocument/publishDiagnostics` until deadline,
        //    ignoring empty clear notifications from earlier/other files.
        loop {
            let current = store.lock().await.get(&uri_key).cloned().unwrap_or_default();
            if current.iter().any(|d| d.severity == "error") {
                return format_diagnostics(file_path, project_root, &current);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let notified = notify.notified();
            if tokio::time::timeout(remaining.min(Duration::from_millis(350)), notified)
                .await
                .is_err()
            {
                if supports_pull {
                    let retry_id = {
                        let guard = client.lock().await;
                        guard.next_id.fetch_add(1, Ordering::Relaxed)
                    };
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if !rem.is_zero() {
                        if let Some(pulled) =
                            request_pull_diagnostics(&stdin, &pending, retry_id, &uri, rem).await
                        {
                            if pulled.iter().any(|d| d.severity == "error") {
                                return format_diagnostics(file_path, project_root, &pulled);
                            }
                        }
                    }
                }
            }
        }

        let final_items = store.lock().await.get(&uri_key).cloned().unwrap_or_default();
        format_diagnostics(file_path, project_root, &final_items)
    }

    async fn get_or_start(
        &self,
        project_root: &Path,
        spec: &ResolvedServer,
    ) -> Option<Arc<Mutex<LspClient>>> {
        // Reap idle servers opportunistically.
        {
            let mut map = self.clients.lock().await;
            let mut stale = Vec::new();
            for (k, v) in map.iter() {
                if let Ok(g) = v.try_lock() {
                    if g.last_used.elapsed() > IDLE_SHUTDOWN {
                        stale.push(k.clone());
                    }
                }
            }
            for k in stale {
                map.remove(&k);
            }
        }

        let key = (project_root.to_path_buf(), spec.server_key.clone());
        if let Some(existing) = self.clients.lock().await.get(&key).cloned() {
            return Some(existing);
        }

        // Back off for 5 minutes if no matching server binary was found.
        if let Some(at) = self.unavailable.lock().await.get(&key).copied() {
            if at.elapsed() < Duration::from_secs(300) {
                return None;
            }
        }

        // Resolve the first available candidate binary (local node_modules/.venv or PATH).
        let mut spawned: Option<Child> = None;
        for (bin, args) in &spec.candidates {
            let Some(resolved_path) = resolve_server_binary(project_root, bin) else {
                continue;
            };
            let mut cmd = build_server_command(&resolved_path, args, project_root);
            if let Ok(child) = cmd.spawn() {
                spawned = Some(child);
                break;
            }
        }
        let Some(mut child) = spawned else {
            self.unavailable.lock().await.insert(key, Instant::now());
            return None;
        };

        let (Some(stdin_raw), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return None;
        };
        let stdin = Arc::new(Mutex::new(stdin_raw));
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let diagnostics: Arc<Mutex<HashMap<String, Vec<DiagnosticItem>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let notify = Arc::new(Notify::new());

        // Background stdout JSON-RPC reader + server-request responder.
        let diag_bg = diagnostics.clone();
        let notify_bg = notify.clone();
        let pending_bg = pending.clone();
        let stdin_bg = stdin.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(msg)) = read_lsp_message(&mut reader).await {
                let method = msg.get("method").and_then(Value::as_str);
                let id_val = msg.get("id");

                // 1. Server-to-client request: reply immediately so servers never stall.
                if let (Some(id), Some(m)) = (id_val, method) {
                    let result = if m == "workspace/configuration" {
                        let count = msg
                            .pointer("/params/items")
                            .and_then(Value::as_array)
                            .map(|a| a.len())
                            .unwrap_or(1);
                        Value::Array(vec![json!({}); count])
                    } else {
                        Value::Null
                    };
                    let reply = json!({ "jsonrpc": "2.0", "id": id, "result": result });
                    let mut writer = stdin_bg.lock().await;
                    let _ = write_lsp_message(&mut writer, &reply).await;
                    continue;
                }

                // 2. Response to one of our requests (`initialize`, `textDocument/diagnostic`).
                if let Some(id) = id_val.and_then(Value::as_u64) {
                    if let Some(tx) = pending_bg.lock().await.remove(&id) {
                        let _ = tx.send(msg);
                    }
                    continue;
                }

                // 3. Push diagnostics notification.
                if method == Some("textDocument/publishDiagnostics") {
                    if let Some((uri, items)) = parse_publish_diagnostics(&msg) {
                        diag_bg
                            .lock()
                            .await
                            .insert(canonical_uri_key(&uri), items);
                        notify_bg.notify_waiters();
                    }
                }
            }
        });

        let root_uri = file_uri(project_root);
        let root_name = project_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("workspace");
        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "rootUri": root_uri,
                "workspaceFolders": [{ "uri": root_uri, "name": root_name }],
                "capabilities": {
                    "workspace": {
                        "configuration": true
                    },
                    "textDocument": {
                        "synchronization": {
                            "didSave": true
                        },
                        "publishDiagnostics": {
                            "relatedInformation": false
                        },
                        "diagnostic": {
                            "dynamicRegistration": false
                        }
                    }
                }
            }
        });

        let (init_tx, init_rx) = oneshot::channel();
        pending.lock().await.insert(1, init_tx);
        {
            let mut writer = stdin.lock().await;
            if write_lsp_message(&mut writer, &init).await.is_err() {
                return None;
            }
        }

        let init_resp = tokio::time::timeout(Duration::from_secs(5), init_rx)
            .await
            .ok()
            .and_then(Result::ok);
        let supports_pull = init_resp
            .as_ref()
            .and_then(|msg| msg.pointer("/result/capabilities/diagnosticProvider"))
            .is_some_and(|v| !v.is_null() && v != &Value::Bool(false));

        let initialized = json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} });
        {
            let mut writer = stdin.lock().await;
            let _ = write_lsp_message(&mut writer, &initialized).await;
        }

        let client = Arc::new(Mutex::new(LspClient {
            _child: child,
            stdin,
            next_id: AtomicU64::new(2),
            pending,
            versions: HashMap::new(),
            diagnostics,
            notify,
            supports_pull,
            last_used: Instant::now(),
        }));
        self.clients.lock().await.insert(key, client.clone());
        Some(client)
    }
}

async fn request_pull_diagnostics(
    stdin: &Arc<Mutex<ChildStdin>>,
    pending: &Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    id: u64,
    uri: &str,
    timeout: Duration,
) -> Option<Vec<DiagnosticItem>> {
    let (tx, rx) = oneshot::channel();
    pending.lock().await.insert(id, tx);
    let req = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "textDocument/diagnostic",
        "params": {
            "textDocument": { "uri": uri }
        }
    });
    {
        let mut writer = stdin.lock().await;
        if write_lsp_message(&mut writer, &req).await.is_err() {
            pending.lock().await.remove(&id);
            return None;
        }
    }
    let resp = tokio::time::timeout(timeout, rx).await.ok()?.ok()?;
    let items = resp.pointer("/result/items")?.as_array()?;
    Some(parse_diagnostic_array(items))
}

pub fn file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let stripped = raw.strip_prefix("//?/").unwrap_or(&raw);
    if stripped.starts_with('/') {
        format!("file://{stripped}")
    } else {
        format!("file:///{stripped}")
    }
}

/// Normalize LSP file URIs for reliable map lookup across Windows drive-letter
/// casing (`C:` vs `c:`) and percent-encoding (`%3A` vs `:`).
pub fn canonical_uri_key(uri: &str) -> String {
    let decoded = percent_encoding::percent_decode_str(uri).decode_utf8_lossy();
    let trimmed = decoded.trim_end_matches('/');
    #[cfg(windows)]
    {
        trimmed.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_owned()
    }
}

pub fn encode_lsp_frame(message: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(message).unwrap_or_default();
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut out = Vec::with_capacity(header.len() + body.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(&body);
    out
}

async fn write_lsp_message(stdin: &mut ChildStdin, message: &Value) -> std::io::Result<()> {
    let frame = encode_lsp_frame(message);
    stdin.write_all(&frame).await?;
    stdin.flush().await
}

async fn read_lsp_message<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
) -> std::io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<usize>().ok();
            }
        }
    }
    let len = content_length.unwrap_or(0);
    if len == 0 || len > 8 * 1024 * 1024 {
        return Ok(None);
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf).ok())
}

fn parse_diagnostic_array(list: &[Value]) -> Vec<DiagnosticItem> {
    let mut items = Vec::new();
    for diag in list.iter().take(MAX_DIAGNOSTICS) {
        let sev_num = diag.get("severity").and_then(Value::as_u64).unwrap_or(1);
        // Only surface errors (1) and warnings (2) — skip info/hints noise.
        if sev_num > 2 {
            continue;
        }
        let severity = if sev_num == 1 { "error" } else { "warning" };
        let line = diag
            .pointer("/range/start/line")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + 1;
        let col = diag
            .pointer("/range/start/character")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + 1;
        let message = diag
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        if !message.is_empty() {
            items.push(DiagnosticItem {
                line,
                col,
                severity,
                message,
            });
        }
    }
    items
}

pub fn parse_publish_diagnostics(msg: &Value) -> Option<(String, Vec<DiagnosticItem>)> {
    let params = msg.get("params")?;
    let uri = params.get("uri")?.as_str()?.to_owned();
    let list = params.get("diagnostics")?.as_array()?;
    Some((uri, parse_diagnostic_array(list)))
}

pub fn format_diagnostics(
    file_path: &Path,
    project_root: &Path,
    items: &[DiagnosticItem],
) -> String {
    let errors: Vec<&DiagnosticItem> = items.iter().filter(|d| d.severity == "error").collect();
    if errors.is_empty() {
        return String::new();
    }
    let display = file_path
        .strip_prefix(project_root)
        .unwrap_or(file_path)
        .to_string_lossy()
        .replace('\\', "/");
    let mut out = format!("\n[LSP diagnostics: {} error(s)]", errors.len());
    for d in errors.iter().take(MAX_DIAGNOSTICS) {
        out.push_str(&format!("\n- {display}:{}:{} — {}", d.line, d.col, d.message));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_server_key_reuses_one_typescript_server_for_ts_and_js() {
        let dir = tempfile::tempdir().unwrap();
        let ts = resolve_server_for_path(dir.path(), Path::new("src/app.ts")).unwrap();
        let js = resolve_server_for_path(dir.path(), Path::new("src/util.js")).unwrap();
        assert_eq!(ts.server_key, "typescript");
        assert_eq!(js.server_key, "typescript");
        assert_eq!(ts.language_id, "typescript");
        assert_eq!(js.language_id, "javascript");

        let py = resolve_server_for_path(dir.path(), Path::new("main.py")).unwrap();
        assert_eq!(py.candidates.len(), 3);
        assert_eq!(py.candidates[0].0, "basedpyright-langserver");
        assert_eq!(py.candidates[1].0, "pyright-langserver");
        assert_eq!(py.candidates[2].0, "pylsp");

        let php = resolve_server_for_path(dir.path(), Path::new("index.php")).unwrap();
        assert_eq!(php.server_key, "php");
        assert_eq!(php.language_id, "php");
        assert_eq!(php.candidates[0].0, "intelephense");
        assert_eq!(php.candidates[1].0, "phpactor");

        let java = resolve_server_for_path(dir.path(), Path::new("Main.java")).unwrap();
        assert_eq!(java.server_key, "java");
        assert_eq!(java.language_id, "java");
        assert_eq!(java.candidates[0].0, "jdtls");

        assert!(resolve_server_for_path(dir.path(), Path::new("README.md")).is_none());
    }

    #[test]
    fn custom_ajelix_lsp_json_overrides_and_adds_languages() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ajelix")).unwrap();
        std::fs::write(
            dir.path().join(".ajelix").join("lsp.json"),
            r#"{
              "servers": [
                { "extensions": [".rb"], "languageId": "ruby", "command": "solargraph", "args": ["stdio"] }
              ]
            }"#,
        )
        .unwrap();
        let rb = resolve_server_for_path(dir.path(), Path::new("app.rb")).unwrap();
        assert_eq!(rb.language_id, "ruby");
        assert_eq!(rb.candidates, vec![("solargraph".into(), vec!["stdio".into()])]);
    }

    #[test]
    fn resolve_server_binary_finds_local_node_modules_and_windows_cmd_shims() {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("node_modules").join(".bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        #[cfg(windows)]
        let shim = bin_dir.join("typescript-language-server.cmd");
        #[cfg(not(windows))]
        let shim = bin_dir.join("typescript-language-server");
        std::fs::write(&shim, "@echo off\r\n").unwrap();

        let resolved = resolve_server_binary(dir.path(), "typescript-language-server").unwrap();
        assert_eq!(resolved, shim);
    }

    #[test]
    fn canonical_uri_key_matches_percent_encoded_and_cased_windows_uris() {
        let a = canonical_uri_key("file:///C:/Users/alice/src/main.rs");
        let b = canonical_uri_key("file:///c%3A/Users/alice/src/main.rs");
        let c = canonical_uri_key("file:///c:/Users/alice/src/main.rs");
        #[cfg(windows)]
        {
            assert_eq!(a, b);
            assert_eq!(a, c);
        }
        #[cfg(not(windows))]
        {
            assert_eq!(
                canonical_uri_key("file:///repo/src%20file/main.rs"),
                "file:///repo/src file/main.rs"
            );
            let _ = (a, b, c);
        }
    }

    #[test]
    fn lsp_frame_and_diagnostic_parsing_round_trip() {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {
                "uri": "file:///C:/repo/src/app.ts",
                "diagnostics": [
                    { "severity": 1, "range": { "start": { "line": 9, "character": 4 } }, "message": "Cannot find name 'foo'" },
                    { "severity": 3, "range": { "start": { "line": 1, "character": 0 } }, "message": "Info hint ignored" }
                ]
            }
        });
        let frame = encode_lsp_frame(&msg);
        let text = String::from_utf8(frame).unwrap();
        assert!(text.starts_with("Content-Length: "));

        let (uri, items) = parse_publish_diagnostics(&msg).unwrap();
        assert_eq!(uri, "file:///C:/repo/src/app.ts");
        assert_eq!(items.len(), 1);
        let formatted = format_diagnostics(
            Path::new("C:/repo/src/app.ts"),
            Path::new("C:/repo"),
            &items,
        );
        assert!(formatted.contains("[LSP diagnostics: 1 error(s)]"));
        assert!(formatted.contains("src/app.ts:10:5 — Cannot find name 'foo'"));
    }

    /// Real integration check against `rust-analyzer` when installed on PATH.
    #[tokio::test]
    async fn real_rust_analyzer_reports_type_mismatch_after_edit() {
        if !matches!(
            std::process::Command::new("rust-analyzer")
                .arg("--version")
                .output(),
            Ok(out) if out.status.success()
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"lsp_probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let main_rs = dir.path().join("src").join("main.rs");
        let ok_src = "fn main() {\n    let x: i32 = 1;\n    let _ = x;\n}\n";
        std::fs::write(&main_rs, ok_src).unwrap();

        let mgr = LspManager::new();
        let _ = mgr
            .diagnostics_after_edit(dir.path(), &main_rs, ok_src, Duration::from_secs(6))
            .await;

        let bad_src = "fn main() {\n    let x: i32 = \"not_a_number\";\n    let _ = x;\n}\n";
        std::fs::write(&main_rs, bad_src).unwrap();

        let mut diag = String::new();
        for _ in 0..5 {
            diag = mgr
                .diagnostics_after_edit(dir.path(), &main_rs, bad_src, Duration::from_secs(3))
                .await;
            if !diag.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        assert!(
            diag.contains("[LSP diagnostics:"),
            "expected real rust-analyzer diagnostic, got: {diag:?}"
        );
    }
}
