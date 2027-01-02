//! Auto-discovery of local MCP servers across the user's machine.
//!
//! Scans:
//!   1. Standard user-level MCP config files already present on this machine
//!      so users can 1-click import servers they already configured locally.
//!   2. Running local app MCP sockets (`127.0.0.1:9876` Blender MCP,
//!      `127.0.0.1:3845` Figma Dev Mode MCP) with tight 60ms timeouts.
//!   3. Installed local apps on this machine (Blender, Figma, Playwright, Docker).
//!
//! Security: raw environment variable values discovered from third-party configs
//! are NEVER serialized to the WebView (`#[serde(skip_serializing)]`). Importing
//! a discovered server happens server-side in Rust, writing any env values
//! directly into the OS keyring via `SecretRef`.

use std::collections::{BTreeMap, HashSet};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{error, Result};
use crate::models::{McpManifest, McpTransport, SecretRef};
use crate::products::ProductStore;
use crate::secrets::SecretStore;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredMcpServer {
    pub key: String,
    pub name: String,
    pub description: String,
    /// Origin label shown as a calm pill: "Local config" or "Local App".
    pub source: String,
    /// "running" | "imported" | "installed" | "available"
    pub status: String,
    pub transport: McpTransport,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub cwd: Option<String>,
    pub env_keys: Vec<String>,
    #[serde(skip_serializing, default)]
    pub env_values: BTreeMap<String, String>,
    pub already_added: bool,
}

/// Discover MCP servers configured in other local AI tools + installed/running
/// local desktop apps on this machine.
pub fn discover_local_mcps(existing: &[McpManifest]) -> Vec<DiscoveredMcpServer> {
    let mut found: Vec<DiscoveredMcpServer> = Vec::new();
    let existing_names: HashSet<String> = existing
        .iter()
        .map(|m| m.name.trim().to_ascii_lowercase())
        .collect();
    let existing_cmds: HashSet<String> = existing
        .iter()
        .filter_map(|m| {
            m.command.as_deref().map(|c| {
                let mut s = c.trim().to_ascii_lowercase();
                if !m.args.is_empty() {
                    s.push(' ');
                    s.push_str(&m.args.join(" ").to_ascii_lowercase());
                }
                s
            })
        })
        .collect();
    let existing_urls: HashSet<String> = existing
        .iter()
        .filter_map(|m| m.url.as_deref().map(|u| u.trim().trim_end_matches('/').to_ascii_lowercase()))
        .collect();

    let is_added = |name: &str, cmd: Option<&str>, args: &[String], url: Option<&str>| -> bool {
        if existing_names.contains(&name.trim().to_ascii_lowercase()) {
            return true;
        }
        if let Some(c) = cmd {
            let mut full = c.trim().to_ascii_lowercase();
            if !args.is_empty() {
                full.push(' ');
                full.push_str(&args.join(" ").to_ascii_lowercase());
            }
            if existing_cmds.contains(&full) {
                return true;
            }
        }
        if let Some(u) = url {
            if existing_urls.contains(&u.trim().trim_end_matches('/').to_ascii_lowercase()) {
                return true;
            }
        }
        false
    };

    // 1. Scan standard user-level MCP config files already present on this machine.
    let mut seen_imported_names: HashSet<String> = HashSet::new();
    for (source, path) in external_mcp_config_paths() {
        if !path.is_file() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let parsed = if path.extension().and_then(|e| e.to_str()) == Some("toml") {
            parse_toml_mcps(&raw, source)
        } else {
            parse_mcp_servers_json(&raw, source)
        };
        for mut item in parsed {
            let norm = item.name.to_ascii_lowercase();
            if !seen_imported_names.insert(norm) {
                continue;
            }
            item.already_added = is_added(
                &item.name,
                item.command.as_deref(),
                &item.args,
                item.url.as_deref(),
            );
            found.push(item);
        }
    }

    // 2. Detect ONLY genuinely running or installed local desktop apps on this PC.
    let uvx_ok = has_binary("uvx");
    let npx_ok = has_binary("npx");
    let docker_ok = has_binary("docker");
    let blender_running = tcp_port_open(9876);
    let blender_installed = blender_running || is_blender_installed();
    let figma_running = tcp_port_open(3845);
    let figma_installed = figma_running || is_figma_installed();

    let mut catalog: Vec<DiscoveredMcpServer> = Vec::new();
    if blender_installed {
        catalog.push(DiscoveredMcpServer {
            key: "local:blender".into(),
            name: "blender".into(),
            description: if blender_running {
                "Blender MCP socket is live on localhost:9876 — create and edit 3D scenes directly in Blender.".into()
            } else {
                "Blender detected on this PC — enable the Blender MCP addon to edit 3D scenes live.".into()
            },
            source: "Local App".into(),
            status: if blender_running { "running" } else { "installed" }.into(),
            transport: McpTransport::Stdio,
            command: Some("uvx".into()),
            args: vec!["blender-mcp".into()],
            url: None,
            cwd: None,
            env_keys: Vec::new(),
            env_values: BTreeMap::new(),
            already_added: false,
        });
    }
    if figma_installed {
        catalog.push(DiscoveredMcpServer {
            key: "local:figma".into(),
            name: "figma".into(),
            description: if figma_running {
                "Figma Dev Mode MCP server is running on localhost:3845 — inspect frames, tokens, and assets.".into()
            } else {
                "Figma Desktop detected on this PC — enable Dev Mode MCP server in Figma preferences.".into()
            },
            source: "Local App".into(),
            status: if figma_running { "running" } else { "installed" }.into(),
            transport: McpTransport::StreamableHttp,
            command: None,
            args: Vec::new(),
            url: Some("http://127.0.0.1:3845/mcp".into()),
            cwd: None,
            env_keys: Vec::new(),
            env_values: BTreeMap::new(),
            already_added: false,
        });
    }
    if npx_ok {
        catalog.push(DiscoveredMcpServer {
            key: "local:playwright".into(),
            name: "playwright".into(),
            description: "Control a real headless or visible Chromium browser for testing and web automation.".into(),
            source: "Local App".into(),
            status: "installed".into(),
            transport: McpTransport::Stdio,
            command: Some("npx".into()),
            args: vec!["-y".into(), "@playwright/mcp@latest".into()],
            url: None,
            cwd: None,
            env_keys: Vec::new(),
            env_values: BTreeMap::new(),
            already_added: false,
        });
    }
    if docker_ok && uvx_ok {
        catalog.push(DiscoveredMcpServer {
            key: "local:docker".into(),
            name: "docker".into(),
            description: "Inspect and manage local Docker containers, images, logs, and compose stacks.".into(),
            source: "Local App".into(),
            status: "installed".into(),
            transport: McpTransport::Stdio,
            command: Some("uvx".into()),
            args: vec!["mcp-server-docker".into()],
            url: None,
            cwd: None,
            env_keys: Vec::new(),
            env_values: BTreeMap::new(),
            already_added: false,
        });
    }

    for mut item in catalog {
        // Don't duplicate a local preset if we already imported the same server name from a local config.
        if seen_imported_names.contains(&item.name.to_ascii_lowercase()) {
            continue;
        }
        item.already_added = is_added(
            &item.name,
            item.command.as_deref(),
            &item.args,
            item.url.as_deref(),
        );
        found.push(item);
    }

    // Sort: running -> imported (from local configs) -> installed -> available,
    // with not-yet-added items first inside each tier.
    found.sort_by_key(|item| {
        let rank = match item.status.as_str() {
            "running" => 0u8,
            "imported" => 1,
            "installed" => 2,
            _ => 3,
        };
        (item.already_added, rank, item.name.to_ascii_lowercase())
    });

    found
}

/// Import and persist a discovered MCP server by its `key`, storing any
/// discovered environment variables securely into `secrets` (`SecretRef`).
pub fn import_discovered_mcp(
    products: &ProductStore,
    secrets: &dyn SecretStore,
    key: &str,
) -> Result<McpManifest> {
    let existing = products.mcp().unwrap_or_default();
    let discovered = discover_local_mcps(&existing);
    let Some(item) = discovered.into_iter().find(|d| d.key == key) else {
        return Err(error(format!("discovered MCP server '{key}' not found")));
    };

    let id = uuid::Uuid::new_v4().to_string();
    let mut env = BTreeMap::new();
    for (k, v) in item.env_values {
        let secret_ref = format!("mcp-env-{id}-{k}");
        secrets.set(&secret_ref, &v)?;
        env.insert(k, SecretRef { secret_ref });
    }

    let manifest = McpManifest {
        id,
        name: item.name,
        transport: item.transport,
        command: item.command,
        args: item.args,
        env,
        cwd: item.cwd,
        url: item.url,
        headers: BTreeMap::new(),
        created_at: String::new(),
        updated_at: String::new(),
        extra: Default::default(),
    };
    products.save_mcp(manifest)
}

fn external_mcp_config_paths() -> Vec<(&'static str, PathBuf)> {
    let mut out = Vec::new();
    if let Some(home) = home_dir() {
        out.push(("Local config", home.join(".codex").join("config.toml")));
        out.push(("Local config", home.join(".claude.json")));
        out.push(("Local config", home.join(".cursor").join("mcp.json")));
        #[cfg(target_os = "macos")]
        out.push((
            "Local config",
            home.join("Library")
                .join("Application Support")
                .join("Claude")
                .join("claude_desktop_config.json"),
        ));
        #[cfg(target_os = "linux")]
        out.push((
            "Local config",
            home.join(".config")
                .join("Claude")
                .join("claude_desktop_config.json"),
        ));
    }
    #[cfg(windows)]
    if let Ok(appdata) = std::env::var("APPDATA") {
        out.push((
            "Local config",
            PathBuf::from(appdata)
                .join("Claude")
                .join("claude_desktop_config.json"),
        ));
    }
    out
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

fn tcp_port_open(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(60)).is_ok()
}

fn has_binary(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        if dir.join(name).is_file() {
            return true;
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                if dir.join(format!("{name}.{ext}")).is_file() {
                    return true;
                }
            }
        }
    }
    false
}

fn is_blender_installed() -> bool {
    if has_binary("blender") {
        return true;
    }
    #[cfg(windows)]
    {
        if Path::new(r"C:\Program Files\Blender Foundation").is_dir() {
            return true;
        }
    }
    #[cfg(target_os = "macos")]
    {
        if Path::new("/Applications/Blender.app").is_dir() {
            return true;
        }
    }
    false
}

fn is_figma_installed() -> bool {
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            if Path::new(&local).join("Figma").join("Figma.exe").is_file() {
                return true;
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if Path::new("/Applications/Figma.app").is_dir() {
            return true;
        }
    }
    false
}

/// Parse standard `{ "mcpServers": { "<name>": { "command": ..., "args": [...], "env": {...} } } }`
/// JSON MCP config files.
pub(crate) fn parse_mcp_servers_json(raw: &str, source: &str) -> Vec<DiscoveredMcpServer> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(map) = val.get("mcpServers").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, cfg) in map {
        let Some(obj) = cfg.as_object() else { continue };
        let cmd = obj.get("command").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let url = obj.get("url").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let (transport, command, args, url_opt) = if let Some(c) = cmd {
            let args: Vec<String> = obj
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            (McpTransport::Stdio, Some(c.to_string()), args, None)
        } else if let Some(u) = url {
            (McpTransport::StreamableHttp, None, Vec::new(), Some(u.to_string()))
        } else {
            continue;
        };

        let mut env_values = BTreeMap::new();
        if let Some(env_obj) = obj.get("env").and_then(Value::as_object) {
            for (k, v) in env_obj {
                if let Some(s) = v.as_str() {
                    env_values.insert(k.clone(), s.to_string());
                }
            }
        }
        let env_keys: Vec<String> = env_values.keys().cloned().collect();
        let cwd = obj
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let desc = match transport {
            McpTransport::Stdio => format!(
                "Found in {source} — runs `{}`",
                std::iter::once(command.as_deref().unwrap_or(""))
                    .chain(args.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            McpTransport::StreamableHttp => {
                format!("Found in {source} — {}", url_opt.as_deref().unwrap_or(""))
            }
        };
        let slug = source.to_ascii_lowercase().replace(' ', "-");
        out.push(DiscoveredMcpServer {
            key: format!("{slug}:{name}"),
            name: name.clone(),
            description: desc,
            source: source.to_string(),
            status: "imported".into(),
            transport,
            command,
            args,
            url: url_opt,
            cwd,
            env_keys,
            env_values,
            already_added: false,
        });
    }
    out
}

/// Lightweight parser for TOML `[mcp_servers.<name>]` and `[mcp_servers.<name>.env]` sections.
pub(crate) fn parse_toml_mcps(raw: &str, source: &str) -> Vec<DiscoveredMcpServer> {
    #[derive(Default)]
    struct Acc {
        command: Option<String>,
        args: Vec<String>,
        url: Option<String>,
        cwd: Option<String>,
        env: BTreeMap<String, String>,
    }

    let mut sections: BTreeMap<String, Acc> = BTreeMap::new();
    let mut current: Option<(String, bool)> = None; // (server_name, is_env_subtable)

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let header = trimmed[1..trimmed.len() - 1].trim();
            if let Some(rest) = header.strip_prefix("mcp_servers.") {
                if let Some(srv) = rest.strip_suffix(".env") {
                    let clean = srv.trim().trim_matches('"').trim_matches('\'').to_string();
                    if !clean.is_empty() {
                        current = Some((clean, true));
                        continue;
                    }
                } else if !rest.contains('.') {
                    let clean = rest.trim().trim_matches('"').trim_matches('\'').to_string();
                    if !clean.is_empty() {
                        sections.entry(clean.clone()).or_default();
                        current = Some((clean, false));
                        continue;
                    }
                }
            }
            current = None;
            continue;
        }

        let Some((ref srv_name, is_env)) = current else {
            continue;
        };
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let k = k_raw.trim().trim_matches('"').trim_matches('\'');
        let v = strip_toml_inline_comment(v_raw).trim();
        let entry = sections.entry(srv_name.clone()).or_default();

        if is_env {
            if let Some(s) = unquote_toml_str(v) {
                entry.env.insert(k.to_string(), s);
            }
            continue;
        }

        match k {
            "command" => entry.command = unquote_toml_str(v),
            "url" => entry.url = unquote_toml_str(v),
            "cwd" => entry.cwd = unquote_toml_str(v),
            "args" => {
                if v.starts_with('[') && v.ends_with(']') {
                    let inner = &v[1..v.len() - 1];
                    entry.args = inner
                        .split(',')
                        .filter_map(|part| unquote_toml_str(part.trim()))
                        .collect();
                }
            }
            _ => {}
        }
    }

    let mut out = Vec::new();
    for (name, acc) in sections {
        let (transport, command, args, url) = if let Some(cmd) = acc.command.filter(|s| !s.is_empty()) {
            (McpTransport::Stdio, Some(cmd), acc.args, None)
        } else if let Some(u) = acc.url.filter(|s| !s.is_empty()) {
            (McpTransport::StreamableHttp, None, Vec::new(), Some(u))
        } else {
            continue;
        };
        let env_keys: Vec<String> = acc.env.keys().cloned().collect();
        let desc = match transport {
            McpTransport::Stdio => format!(
                "Found in {source} — runs `{}`",
                std::iter::once(command.as_deref().unwrap_or(""))
                    .chain(args.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            McpTransport::StreamableHttp => {
                format!("Found in {source} — {}", url.as_deref().unwrap_or(""))
            }
        };
        let slug = source.to_ascii_lowercase().replace(' ', "-");
        out.push(DiscoveredMcpServer {
            key: format!("{slug}:{name}"),
            name,
            description: desc,
            source: source.to_string(),
            status: "imported".into(),
            transport,
            command,
            args,
            url,
            cwd: acc.cwd,
            env_keys,
            env_values: acc.env,
            already_added: false,
        });
    }
    out
}

fn strip_toml_inline_comment(s: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    for (idx, ch) in s.char_indices() {
        match ch {
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_double && !in_single => return &s[..idx],
            _ => {}
        }
    }
    s
}

fn unquote_toml_str(s: &str) -> Option<String> {
    let t = s.trim();
    if t.len() >= 2 && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\''))) {
        Some(t[1..t.len() - 1].to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_toml_stdio_and_env() {
        let toml = r#"
model = "default"

[mcp_servers.blender]
command = "uvx"
args = ["blender-mcp"]

[mcp_servers.blender.env]
BLENDER_PORT = "9876"

[mcp_servers.docs]
url = "https://mcp.example.com/mcp"
"#;
        let items = parse_toml_mcps(toml, "Local config");
        assert_eq!(items.len(), 2);
        let blender = items.iter().find(|i| i.name == "blender").unwrap();
        assert_eq!(blender.transport, McpTransport::Stdio);
        assert_eq!(blender.command.as_deref(), Some("uvx"));
        assert_eq!(blender.args, vec!["blender-mcp"]);
        assert_eq!(blender.env_keys, vec!["BLENDER_PORT"]);
        assert_eq!(blender.env_values.get("BLENDER_PORT").map(String::as_str), Some("9876"));
        // Verify env_values is never serialized to frontend JSON.
        let serialized = serde_json::to_string(blender).unwrap();
        assert!(!serialized.contains("9876"), "raw env values must never leak in JSON");

        let docs = items.iter().find(|i| i.name == "docs").unwrap();
        assert_eq!(docs.transport, McpTransport::StreamableHttp);
        assert_eq!(docs.url.as_deref(), Some("https://mcp.example.com/mcp"));
    }

    #[test]
    fn parses_standard_mcp_servers_json() {
        let json = r#"{
            "mcpServers": {
                "blender": {
                    "command": "uvx",
                    "args": ["blender-mcp"],
                    "env": { "BLENDER_HOST": "127.0.0.1" }
                }
            }
        }"#;
        let items = parse_mcp_servers_json(json, "Local config");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].key, "local-config:blender");
        assert_eq!(items[0].command.as_deref(), Some("uvx"));
        assert_eq!(items[0].args, vec!["blender-mcp"]);
        assert_eq!(items[0].env_keys, vec!["BLENDER_HOST"]);
    }
}
