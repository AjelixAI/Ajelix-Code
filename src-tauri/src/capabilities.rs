//! Hosted capability tools and the local memory store.
//!
//! Four tools execute through the hosted Ajelix OpenAI-compatible API with the
//! signed-in bearer token and optional tenant header:
//!
//! * `generate_image` — `POST /images/generations` (`ajelix-image`), saved into
//!   the project workspace under `images/`.
//! * `ocr` — `POST /chat/completions` (`ajelix-ocr`) with a PDF file part or an
//!   image data URL.
//! * `transcribe` — `POST /audio/transcriptions` (`ajelix-asr`) multipart.
//! * `web_search` — API-backed search/fetch. No route is documented today, so a
//!   missing route surfaces as an explicit `NOT_CONFIGURED` tool error; the
//!   desktop never scrapes or fetches pages directly.
//!
//! `memory` is fully local: entries live in app-data, not in the workspace, and
//! read-modify-write cycles are serialized process-wide.
//!
//! Constructors take [`HostedCapabilityConfig`] plus the local dependencies
//! (`Arc<FileTree>`, `Arc<Storage>`) so the host owns wiring.

use crate::error::{error, Result as AppResult};
use crate::storage::Storage;
use crate::workspace::FileTree;
use ajelix_agent::tools::{AgentTool, ToolExecutionContext, ToolResult};
use ajelix_agent::{AgentError, CancellationToken};
use async_trait::async_trait;
use base64::Engine as _;
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;


pub const IMAGE_MODEL: &str = "ajelix-image";
pub const OCR_MODEL: &str = "ajelix-ocr";
pub const TRANSCRIBE_MODEL: &str = "ajelix-asr";

pub const IMAGE_PATH: &str = "images/generations";
pub const CHAT_PATH: &str = "chat/completions";
/// The documented OCR route. The chat endpoint cannot accept a `file` content
/// part at all — it answers "Unsupported chat content part type: 'file'" — so
/// OCR never worked against it, and was not exercised until a PDF was tried.
pub const OCR_PATH: &str = "ocr";
/// Per-page output budget. JSON extraction of a dense page needs 2000-3000;
/// below that the reply is truncated mid-object.
const OCR_MAX_TOKENS: u32 = 4096;
pub const AUDIO_PATH: &str = "audio/transcriptions";

// The hosted API documents no web-search or page-fetch route today, so both
// start unconfigured and the tool reports `NOT_CONFIGURED` rather than
// contacting search engines or arbitrary pages from the desktop. The host can
// supply documented routes later through `HostedCapabilityConfig::with_web_routes`.
pub const IMAGE_TIMEOUT: Duration = Duration::from_secs(180);
pub const OCR_TIMEOUT: Duration = Duration::from_secs(120);
pub const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(180);
pub const WEB_TIMEOUT: Duration = Duration::from_secs(30);

const MAX_PROMPT_CHARS: usize = 8_000;
const MAX_INSTRUCTIONS_CHARS: usize = 2_000;
const MAX_OCR_INPUT_BYTES: usize = 20 * 1024 * 1024;
const MAX_AUDIO_INPUT_BYTES: usize = 20 * 1024 * 1024;
const MAX_IMAGE_OUTPUT_BYTES: usize = 20 * 1024 * 1024;
const MAX_IMAGE_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const MAX_TEXT_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TEXT_OUTPUT_CHARS: usize = 120_000;
const MAX_FETCH_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_FETCH_OUTPUT_CHARS: usize = 40_000;
const MAX_SEARCH_RESULTS: usize = 10;
const MAX_SEARCH_SNIPPET_CHARS: usize = 400;
const MAX_QUERY_CHARS: usize = 2_000;
const MAX_URL_CHARS: usize = 2_048;
const MAX_ERROR_BODY_CHARS: usize = 300;

const MEMORY_PROJECT_CHAR_BUDGET: usize = 8_000;
const MEMORY_USER_CHAR_BUDGET: usize = 4_000;
const MAX_MEMORY_ENTRY_CHARS: usize = 2_000;
const MAX_MEMORY_ENTRIES: usize = 200;
const MAX_MEMORY_FILE_BYTES: u64 = 512 * 1024;

/// Hosted API credentials for every capability tool. Mirrors the engine's
/// provider settings without borrowing them, so tools outlive a single run.
#[derive(Clone)]
pub struct HostedCapabilityConfig {
    pub base_url: String,
    pub access_token: String,
    web_search_path: Option<String>,
    web_fetch_path: Option<String>,
}

impl HostedCapabilityConfig {
    pub fn new(base_url: impl Into<String>, access_token: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            access_token: access_token.into(),
            web_search_path: None,
            web_fetch_path: None,
        }
    }

    /// Builds the capability config from the engine's provider credentials.
    ///
    /// Web search and fetch are enabled against the platform's own proxy
    /// (`/api/v1/web/*`), so the Linkup key stays server-side and the desktop
    /// never ships a third-party credential. Without these routes the tools are
    /// registered but permanently return NOT_CONFIGURED — which is what made
    /// `web_search` look implemented and do nothing.
    pub fn from_provider_settings(settings: &crate::auth::ProviderSettings) -> Self {
        // Paths are relative to `base_url`, which ALREADY ends in /api/v1.
        // Passing the absolute path here produced
        //   https://…/api/v1/api/v1/web/search   → 404
        // and the tool reported "no documented route", which reads as a missing
        // server route rather than a doubled prefix.
        Self::new(settings.base_url.clone(), settings.access_token.clone())
            .with_web_routes("web/search", "web/fetch")
    }

    /// Enables web search/fetch against documented API routes. Without this the
    /// web tools report `NOT_CONFIGURED` and never touch the network.
    pub fn with_web_routes(
        mut self,
        search_path: impl Into<String>,
        fetch_path: impl Into<String>,
    ) -> Self {
        self.web_search_path = Some(search_path.into());
        self.web_fetch_path = Some(fetch_path.into());
        self
    }
}

/// A tool-visible failure: either the run was cancelled, or a coded tool error.
#[derive(Debug)]
enum Failure {
    Cancelled,
    Tool { code: &'static str, message: String },
}

type ToolOutcome<T> = std::result::Result<T, Failure>;

impl Failure {
    fn tool(code: &'static str, message: impl Into<String>) -> Self {
        Self::Tool {
            code,
            message: message.into(),
        }
    }
}

fn tool_error<T>(code: &'static str, result: AppResult<T>) -> ToolOutcome<T> {
    result.map_err(|e| Failure::tool(code, e.to_string()))
}

fn finish(outcome: ToolOutcome<ToolResult>) -> ajelix_agent::Result<ToolResult> {
    match outcome {
        Ok(result) => Ok(result),
        Err(Failure::Cancelled) => Err(AgentError::cancelled()),
        Err(Failure::Tool { code, message }) => Ok(ToolResult::error(message, code)),
    }
}

#[derive(Clone)]
struct HostedClient {
    config: HostedCapabilityConfig,
    http: reqwest::Client,
}

impl HostedClient {
    fn new(config: HostedCapabilityConfig) -> AppResult<Self> {
        if config.base_url.trim().is_empty() {
            return Err(error("hosted capability base URL is empty"));
        }
        if config.access_token.trim().is_empty() {
            return Err(error("hosted capability access token is empty"));
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .user_agent(crate::auth::USER_AGENT)
            .build()
            .map_err(|e| error(format!("failed to build capability HTTP client: {e}")))?;
        Ok(Self { config, http })
    }

    fn endpoint(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.config.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        timeout: Duration,
    ) -> reqwest::RequestBuilder {
        let builder = self
            .http
            .request(method, self.endpoint(path))
            .timeout(timeout)
            .bearer_auth(&self.config.access_token);
        // No tenant header: the bearer token already scopes the request, and a
        // header disagreeing with its org claim is rejected outright.
        builder
    }
}

/// Sends a request and reads a bounded UTF-8 body. Response bytes are streamed
/// with a hard cap so a hostile or oversized payload cannot exhaust memory.
async fn send_text(
    request: reqwest::RequestBuilder,
    cancellation: &CancellationToken,
    label: &str,
    limit: usize,
) -> ToolOutcome<(reqwest::StatusCode, String)> {
    let (status, bytes) = send_bytes(request, cancellation, label, limit).await?;
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

async fn send_bytes(
    request: reqwest::RequestBuilder,
    cancellation: &CancellationToken,
    label: &str,
    limit: usize,
) -> ToolOutcome<(reqwest::StatusCode, Vec<u8>)> {
    let mut response = tokio::select! {
        _ = cancellation.cancelled() => return Err(Failure::Cancelled),
        response = request.send() => response.map_err(|e| {
            Failure::tool("NETWORK_ERROR", format!("{label} request failed: {e}"))
        })?,
    };
    let status = response.status();
    let mut body = Vec::new();
    loop {
        let chunk = tokio::select! {
            _ = cancellation.cancelled() => return Err(Failure::Cancelled),
            chunk = response.chunk() => chunk.map_err(|e| {
                Failure::tool("NETWORK_ERROR", format!("{label} response could not be read: {e}"))
            })?,
        };
        let Some(chunk) = chunk else { break };
        if body.len() + chunk.len() > limit {
            return Err(Failure::tool(
                "RESPONSE_TOO_LARGE",
                format!("{label} response exceeds the {limit} byte limit"),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok((status, body))
}

fn status_code(status: reqwest::StatusCode) -> &'static str {
    match status.as_u16() {
        401 | 403 => "UNAUTHORIZED",
        404 => "NOT_CONFIGURED",
        408 | 504 => "TIMEOUT",
        429 => "RATE_LIMITED",
        _ => "API_ERROR",
    }
}

fn ensure_success(status: reqwest::StatusCode, body: &str, label: &str) -> ToolOutcome<()> {
    if status.is_success() {
        return Ok(());
    }
    Err(Failure::tool(
        status_code(status),
        format!(
            "{label} failed with HTTP {}: {}",
            status.as_u16(),
            snippet(body, MAX_ERROR_BODY_CHARS)
        ),
    ))
}

fn parse_json(label: &str, body: &str) -> ToolOutcome<Value> {
    serde_json::from_str(body).map_err(|_| {
        Failure::tool(
            "INVALID_RESPONSE",
            format!(
                "{label} returned invalid JSON: {}",
                snippet(body, MAX_ERROR_BODY_CHARS)
            ),
        )
    })
}

fn snippet(text: &str, limit: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= limit {
        return collapsed;
    }
    let mut out = collapsed.chars().take(limit).collect::<String>();
    out.push('…');
    out
}

fn truncate_chars(text: &str, limit: usize) -> (String, bool) {
    if text.chars().count() <= limit {
        return (text.to_owned(), false);
    }
    (text.chars().take(limit).collect(), true)
}

fn required_text(arguments: &Value, key: &str, max_chars: usize) -> ToolOutcome<String> {
    let value = arguments
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            Failure::tool(
                "INVALID_ARGUMENTS",
                format!("'{key}' must be a non-empty string"),
            )
        })?;
    if value.chars().count() > max_chars {
        return Err(Failure::tool(
            "INVALID_ARGUMENTS",
            format!("'{key}' exceeds {max_chars} characters"),
        ));
    }
    Ok(value.to_owned())
}

fn optional_text(arguments: &Value, key: &str, max_chars: usize) -> ToolOutcome<Option<String>> {
    let Some(value) = arguments.get(key).and_then(Value::as_str) else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > max_chars {
        return Err(Failure::tool(
            "INVALID_ARGUMENTS",
            format!("'{key}' exceeds {max_chars} characters"),
        ));
    }
    Ok(Some(value.to_owned()))
}

/// A workspace-relative path, validated.
///
/// Relative is the whole contract: every file tool resolves against the project
/// root, and the system prompt states that root once. There is no mount prefix
/// and no absolute form — `/mnt/workspace/...` was a container path that does
/// not exist on a user's machine, and teaching the model to emit it meant the
/// tool had to silently strip it back off.
///
/// Absolute paths are REJECTED rather than rewritten, so a wrong path fails
/// loudly at the call instead of pointing somewhere unexpected.
fn workspace_relative_path(raw: &str) -> ToolOutcome<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Failure::tool(
            "INVALID_ARGUMENTS",
            "'path' must not be empty",
        ));
    }
    if trimmed.contains('\0') {
        return Err(Failure::tool(
            "INVALID_PATH",
            "paths must not contain NUL bytes",
        ));
    }
    let normalized = trimmed.replace('\\', "/");
    if normalized.starts_with('/') || Path::new(&normalized).is_absolute() {
        return Err(Failure::tool(
            "INVALID_PATH",
            "'path' must be workspace-relative, e.g. `images/logo.png` — not absolute",
        ));
    }
    if normalized.contains(':') {
        return Err(Failure::tool(
            "INVALID_PATH",
            "workspace paths must not contain ':'",
        ));
    }
    // Collapse "./" and "//", reject "..", and refuse a path that names nothing.
    let mut parts = Vec::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                return Err(Failure::tool(
                    "INVALID_PATH",
                    "parent segments are not allowed in workspace paths",
                ))
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err(Failure::tool(
            "INVALID_PATH",
            "path must name a workspace file",
        ));
    }
    Ok(parts.join("/"))
}

fn extension_of(path: &str) -> String {
    path.rsplit('.')
        .next()
        .filter(|ext| !ext.contains('/'))
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn file_name_of(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_owned()
}

fn sanitize_kebab(value: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
            pending_dash = false;
        } else {
            pending_dash = true;
        }
        if out.len() >= 60 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        "image".to_owned()
    } else {
        trimmed
    }
}

fn image_slug(value: &str) -> String {
    let value = value.trim();
    let without_extension = value
        .strip_suffix(".png")
        .or_else(|| value.strip_suffix(".PNG"))
        .or_else(|| value.strip_suffix(".jpg"))
        .or_else(|| value.strip_suffix(".jpeg"))
        .or_else(|| value.strip_suffix(".webp"))
        .unwrap_or(value);
    sanitize_kebab(without_extension)
}

fn image_extension(bytes: &[u8]) -> ToolOutcome<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Ok("png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Ok("jpg")
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Ok("webp")
    } else {
        Err(Failure::tool(
            "IMAGE_UNSUPPORTED_FORMAT",
            "the hosted image API returned an unrecognized image format",
        ))
    }
}

fn unique_image_path(
    workspace: &FileTree,
    project_id: &str,
    slug: &str,
    extension: &str,
) -> ToolOutcome<String> {
    for attempt in 1..=64 {
        let relative = if attempt == 1 {
            format!("images/{slug}.{extension}")
        } else {
            format!("images/{slug}-{attempt}.{extension}")
        };
        let path = tool_error("IMAGE_PATH_ERROR", workspace.resolve(project_id, &relative))?;
        if !path.exists() {
            return Ok(relative);
        }
    }
    Err(Failure::tool(
        "IMAGE_NAME_CONFLICT",
        format!("could not find a free file name for images/{slug}.{extension}"),
    ))
}

/// Extracts assistant text from an OpenAI-compatible chat completion payload.
#[cfg(test)]
fn message_content_text(value: &Value) -> Option<String> {
    let choice = value.get("choices")?.as_array()?.first()?;
    if let Some(content) = choice
        .get("message")
        .and_then(|message| message.get("content"))
    {
        match content {
            Value::String(text) => return Some(text.clone()),
            Value::Array(parts) => {
                let mut out = String::new();
                for part in parts {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        if !out.is_empty() {
                            out.push('\n');
                        }
                        out.push_str(text);
                    }
                }
                if !out.is_empty() {
                    return Some(out);
                }
            }
            _ => {}
        }
    }
    choice
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

// ------------------------------------------------------------------ image

pub struct GenerateImageTool {
    client: HostedClient,
    workspace: Arc<FileTree>,
}

impl GenerateImageTool {
    pub fn new(config: HostedCapabilityConfig, workspace: Arc<FileTree>) -> AppResult<Self> {
        Ok(Self {
            client: HostedClient::new(config)?,
            workspace,
        })
    }

    async fn run(
        &self,
        arguments: Value,
        context: &ToolExecutionContext,
        cancellation: &CancellationToken,
    ) -> ToolOutcome<ToolResult> {
        let prompt = required_text(&arguments, "prompt", MAX_PROMPT_CHARS)?;
        let slug = arguments
            .get("name")
            .and_then(Value::as_str)
            .map(image_slug)
            .filter(|slug| !slug.is_empty())
            .unwrap_or_else(|| "image".to_owned());
        let body = json!({
            "model": IMAGE_MODEL,
            "prompt": prompt,
            "n": 1,
            "response_format": "b64_json",
        });
        let request = self
            .client
            .request(reqwest::Method::POST, IMAGE_PATH, IMAGE_TIMEOUT)
            .json(&body);
        let (status, text) =
            send_text(request, cancellation, "image generation", MAX_IMAGE_RESPONSE_BYTES).await?;
        ensure_success(status, &text, "image generation")?;
        let payload = parse_json("image generation", &text)?;

        let entry = payload
            .get("data")
            .and_then(Value::as_array)
            .and_then(|data| data.first())
            .ok_or_else(|| {
                Failure::tool(
                    "IMAGE_EMPTY",
                    format!(
                        "the image API returned no image data: {}",
                        snippet(&text, MAX_ERROR_BODY_CHARS)
                    ),
                )
            })?;

        let bytes = if let Some(encoded) = entry.get("b64_json").and_then(Value::as_str) {
            base64::engine::general_purpose::STANDARD
                .decode(encoded.trim())
                .map_err(|_| {
                    Failure::tool(
                        "INVALID_RESPONSE",
                        "the image API returned invalid base64 image data",
                    )
                })?
        } else if let Some(url) = entry.get("url").and_then(Value::as_str) {
            self.download_image(url, cancellation).await?
        } else {
            return Err(Failure::tool(
                "IMAGE_EMPTY",
                "the image API response contained neither b64_json nor url",
            ));
        };

        if bytes.is_empty() {
            return Err(Failure::tool(
                "IMAGE_EMPTY",
                "the image API returned zero image bytes",
            ));
        }
        if bytes.len() > MAX_IMAGE_OUTPUT_BYTES {
            return Err(Failure::tool(
                "IMAGE_TOO_LARGE",
                format!(
                    "generated image is {} bytes; the limit is {MAX_IMAGE_OUTPUT_BYTES}",
                    bytes.len()
                ),
            ));
        }
        let extension = image_extension(&bytes)?;
        let project_id = context.project_id.to_string();
        let relative = unique_image_path(&self.workspace, &project_id, &slug, extension)?;
        tool_error(
            "IMAGE_WRITE_FAILED",
            self.workspace.write_bytes(&project_id, &relative, &bytes),
        )?;

        let display = relative.clone();
        let mut metadata = Map::new();
        metadata.insert("path".into(), json!(display));
        metadata.insert("workspacePath".into(), json!(relative));
        metadata.insert("model".into(), json!(IMAGE_MODEL));
        metadata.insert("bytes".into(), json!(bytes.len()));
        metadata.insert("format".into(), json!(extension));
        if let Some(revised) = entry.get("revised_prompt").and_then(Value::as_str) {
            metadata.insert("revisedPrompt".into(), json!(snippet(revised, 500)));
        }
        let output = format!(
            "Generated image saved to {display} ({} KB, {extension}).",
            (bytes.len() + 1023) / 1024
        );
        let mut result = ToolResult::file_operation(output, vec![relative], None);
        result.metadata = Some(metadata);
        Ok(result)
    }

    async fn download_image(
        &self,
        url: &str,
        cancellation: &CancellationToken,
    ) -> ToolOutcome<Vec<u8>> {
        let url = validate_http_url(url)?;
        let base = reqwest::Url::parse(self.client.config.base_url.trim())
            .map_err(|_| Failure::tool("CONFIGURATION_ERROR", "hosted base URL is not valid"))?;
        let parsed = reqwest::Url::parse(&url)
            .map_err(|_| Failure::tool("INVALID_URL", "image URL is not valid"))?;
        if parsed.host_str() != base.host_str() {
            return Err(Failure::tool(
                "IMAGE_URL_UNTRUSTED",
                "refusing to download a generated image from a host outside the hosted API",
            ));
        }
        let request = self
            .client
            .http
            .get(url)
            .timeout(Duration::from_secs(60))
            .bearer_auth(&self.client.config.access_token);
        // No tenant header: the bearer token already scopes the request, and a
        // header disagreeing with its org claim is rejected outright.
        let (status, bytes) = send_bytes(
            request,
            cancellation,
            "image download",
            MAX_IMAGE_OUTPUT_BYTES,
        )
        .await?;
        ensure_success(status, "", "image download")?;
        if bytes.len() > MAX_IMAGE_OUTPUT_BYTES {
            return Err(Failure::tool(
                "IMAGE_TOO_LARGE",
                format!(
                    "downloaded image is {} bytes; the limit is {MAX_IMAGE_OUTPUT_BYTES}",
                    bytes.len()
                ),
            ));
        }
        Ok(bytes)
    }
}

#[async_trait]
impl AgentTool for GenerateImageTool {
    fn name(&self) -> &str {
        "generate_image"
    }

    fn description(&self) -> &str {
        "Generate an image from a text description. Use when the user asks to create, draw, design, or visualize something (illustrations, logos, posters, scenes, concept art). Write a detailed visual prompt: subject, action, style (photorealistic, watercolor, flat vector…), composition, lighting, mood. The generated image is saved to the project workspace and shown to the user inline. To refine an image, call again with an adjusted prompt describing what to keep and what to change."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "Detailed visual prompt: subject, action, style, composition, lighting, mood."
                },
                "name": {
                    "type": "string",
                    "description": "Optional kebab-case file name for the saved PNG, without directory"
                }
            },
            "required": ["prompt"]
        })
    }

    fn timeout(&self) -> Option<Duration> {
        Some(IMAGE_TIMEOUT)
    }

    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        finish(self.run(arguments, &context, &cancellation).await)
    }
}

// -------------------------------------------------------------------- OCR

enum DocumentKind {
    Pdf,
    Image(&'static str),
}

fn document_kind(path: &str) -> ToolOutcome<DocumentKind> {
    match extension_of(path).as_str() {
        "pdf" => Ok(DocumentKind::Pdf),
        "png" => Ok(DocumentKind::Image("image/png")),
        "jpg" | "jpeg" => Ok(DocumentKind::Image("image/jpeg")),
        "webp" => Ok(DocumentKind::Image("image/webp")),
        "gif" => Ok(DocumentKind::Image("image/gif")),
        "bmp" => Ok(DocumentKind::Image("image/bmp")),
        "tif" | "tiff" => Ok(DocumentKind::Image("image/tiff")),
        _ => Err(Failure::tool(
            "OCR_UNSUPPORTED_TYPE",
            format!("ocr accepts PDF and image files; '{path}' is not supported"),
        )),
    }
}

pub struct OcrTool {
    client: HostedClient,
    workspace: Arc<FileTree>,
}

impl OcrTool {
    pub fn new(config: HostedCapabilityConfig, workspace: Arc<FileTree>) -> AppResult<Self> {
        Ok(Self {
            client: HostedClient::new(config)?,
            workspace,
        })
    }

    async fn run(
        &self,
        arguments: Value,
        context: &ToolExecutionContext,
        cancellation: &CancellationToken,
    ) -> ToolOutcome<ToolResult> {
        let raw_path = required_text(&arguments, "path", MAX_URL_CHARS)?;
        let relative = workspace_relative_path(&raw_path)?;
        let kind = document_kind(&relative)?;

        // `instructions` becomes the per-page PROMPT. The system turn stays the
        // platform default unless the caller supplies `system`, because the
        // documented guidance is explicit: a schema blob with "required" forces
        // the model to invent values for fields the document does not contain.
        let prompt = optional_text(&arguments, "instructions", MAX_INSTRUCTIONS_CHARS)?;
        let system = optional_text(&arguments, "system", MAX_INSTRUCTIONS_CHARS)?;

        let pages: Option<Vec<usize>> = arguments
            .get("pages")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|n| n as usize)
                    .collect::<Vec<_>>()
            })
            .filter(|list| !list.is_empty());

        let project_id = context.project_id.to_string();
        let bytes = tool_error(
            "OCR_READ_FAILED",
            self.workspace.read_bytes(&project_id, &relative),
        )?;
        if bytes.is_empty() {
            return Err(Failure::tool(
                "OCR_READ_FAILED",
                format!("{relative} is empty"),
            ));
        }
        if bytes.len() > MAX_OCR_INPUT_BYTES {
            return Err(Failure::tool(
                "OCR_INPUT_TOO_LARGE",
                format!(
                    "{relative} is {} bytes; the OCR input limit is {MAX_OCR_INPUT_BYTES}",
                    bytes.len()
                ),
            ));
        }

        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let media_type = match kind {
            DocumentKind::Pdf => "application/pdf",
            DocumentKind::Image(media_type) => media_type,
        };
        let mut body = json!({
            "model": OCR_MODEL,
            "document": {
                "type": "document_url",
                "document_url": format!("data:{media_type};base64,{encoded}"),
            },
            // Extraction, so no sampling: the documented default is 0 and any
            // temperature above it makes a transcription non-reproducible.
            "temperature": 0,
            "max_tokens": OCR_MAX_TOKENS,
        });
        if let Some(prompt) = prompt.as_deref() {
            body["prompt"] = json!(prompt);
        }
        if let Some(system) = system.as_deref() {
            body["system"] = json!(system);
        }
        if let Some(pages) = pages.as_ref() {
            body["pages"] = json!(pages);
        }

        let request = self
            .client
            .request(reqwest::Method::POST, OCR_PATH, OCR_TIMEOUT)
            .json(&body);
        let (status, text) =
            send_text(request, cancellation, "ocr", MAX_TEXT_RESPONSE_BYTES).await?;
        ensure_success(status, &text, "ocr")?;
        let payload = parse_json("ocr", &text)?;

        // pages[] is the contract. A single-page document still returns one
        // entry, so there is no chat-shaped fallback to write.
        let entries = payload
            .get("pages")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                Failure::tool(
                    "OCR_UNEXPECTED_RESPONSE",
                    format!(
                        "the OCR response had no pages[]: {}",
                        snippet(&text, MAX_ERROR_BODY_CHARS)
                    ),
                )
            })?;
        if entries.is_empty() {
            return Err(Failure::tool(
                "OCR_EMPTY",
                "the OCR response contained no pages",
            ));
        }

        let mut output = String::new();
        let mut processed = 0usize;
        for entry in entries {
            let index = entry.get("index").and_then(Value::as_u64).unwrap_or(0);
            let markdown = entry
                .get("markdown")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim();
            if markdown.is_empty() {
                continue;
            }
            processed += 1;
            // Page markers matter for a scanned contract: a value's page is
            // often how the user finds it again. One page needs no marker.
            if entries.len() > 1 {
                output.push_str(&format!("## page {}\n\n", index + 1));
            }
            output.push_str(markdown);
            output.push_str("\n\n");
        }
        let output = output.trim_end().to_owned();
        if output.is_empty() {
            return Err(Failure::tool(
                "OCR_EMPTY",
                "the OCR model returned no text for any page",
            ));
        }

        let (output, truncated) = truncate_chars(&output, MAX_TEXT_OUTPUT_CHARS);
        let output = if truncated {
            format!("{output}\n\n[output truncated]")
        } else {
            output
        };
        let mut metadata = Map::new();
        metadata.insert("model".into(), json!(OCR_MODEL));
        metadata.insert("path".into(), json!(relative.clone()));
        metadata.insert("pagesProcessed".into(), json!(processed));
        metadata.insert("truncated".into(), json!(truncated));
        Ok(ToolResult::success_with_metadata(output, metadata))
    }
}

#[async_trait]
impl AgentTool for OcrTool {
    fn name(&self) -> &str {
        "ocr"
    }

    fn description(&self) -> &str {
        "Extract text, forms, and tables from PDFs or scanned documents. THIS is how you read a PDF — do not shell out to pdftotext, python, or any PDF library, and do not try to open a PDF with read_file: it is binary. Do NOT use ocr to visually inspect screenshots, websites, or UI layouts — use read_file on the image instead so you see it directly with vision. Pass the workspace-relative path and the engine pages it. Bills per page: every page of a PDF, one page per image. Returns markdown per page, with `## page N` markers when there is more than one.\n\nFor structured output (invoice fields, a form) pass `instructions` describing the fields. Say explicitly what to do with a field the document does not contain — otherwise the model invents a confident value rather than leaving it empty."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Workspace-relative path of the PDF or image, e.g. `docs/scan.pdf` or `receipts/till.png`. Absolute paths are rejected."
                },
                "instructions": {
                    "type": "string",
                    "description": "What to extract. Omit for a plain transcription. For fields, list them and add: \"Use null for any field that does not appear in the document; never guess.\""
                },
                "system": {
                    "type": "string",
                    "description": "Optional replacement for the default extraction prompt. Rarely needed; prefer instructions."
                },
                "pages": {
                    "type": "array",
                    "items": { "type": "integer", "minimum": 0 },
                    "description": "Zero-based page subset for a PDF, e.g. [0] or [0,2]. Omit to read every page."
                }
            },
            "required": ["path"]
        })
    }

    fn timeout(&self) -> Option<Duration> {
        Some(OCR_TIMEOUT)
    }

    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        finish(self.run(arguments, &context, &cancellation).await)
    }
}

// ------------------------------------------------------------- transcribe

fn audio_media_type(path: &str) -> ToolOutcome<&'static str> {
    match extension_of(path).as_str() {
        "mp3" => Ok("audio/mpeg"),
        "wav" => Ok("audio/wav"),
        "m4a" | "mp4" => Ok("audio/mp4"),
        "webm" => Ok("audio/webm"),
        "ogg" | "oga" => Ok("audio/ogg"),
        "flac" => Ok("audio/flac"),
        "aac" => Ok("audio/aac"),
        "opus" => Ok("audio/opus"),
        "wma" => Ok("audio/x-ms-wma"),
        _ => Err(Failure::tool(
            "TRANSCRIBE_UNSUPPORTED_TYPE",
            format!("transcribe accepts audio files; '{path}' is not supported"),
        )),
    }
}

pub struct TranscribeTool {
    client: HostedClient,
    workspace: Arc<FileTree>,
}

impl TranscribeTool {
    pub fn new(config: HostedCapabilityConfig, workspace: Arc<FileTree>) -> AppResult<Self> {
        Ok(Self {
            client: HostedClient::new(config)?,
            workspace,
        })
    }

    async fn run(
        &self,
        arguments: Value,
        context: &ToolExecutionContext,
        cancellation: &CancellationToken,
    ) -> ToolOutcome<ToolResult> {
        let raw_path = required_text(&arguments, "path", MAX_URL_CHARS)?;
        let relative = workspace_relative_path(&raw_path)?;
        let media_type = audio_media_type(&relative)?;
        let language = optional_text(&arguments, "language", 16)?;
        let project_id = context.project_id.to_string();
        let bytes = tool_error(
            "TRANSCRIBE_READ_FAILED",
            self.workspace.read_bytes(&project_id, &relative),
        )?;
        if bytes.is_empty() {
            return Err(Failure::tool(
                "TRANSCRIBE_READ_FAILED",
                format!("{relative} is empty"),
            ));
        }
        if bytes.len() > MAX_AUDIO_INPUT_BYTES {
            return Err(Failure::tool(
                "TRANSCRIBE_INPUT_TOO_LARGE",
                format!(
                    "{relative} is {} bytes; the audio input limit is {MAX_AUDIO_INPUT_BYTES}",
                    bytes.len()
                ),
            ));
        }
        let part = Part::bytes(bytes)
            .file_name(file_name_of(&relative))
            .mime_str(media_type)
            .map_err(|e| Failure::tool("INVALID_ARGUMENTS", e.to_string()))?;
        let mut form = Form::new()
            .part("file", part)
            .text("model", TRANSCRIBE_MODEL);
        if let Some(language) = language {
            form = form.text("language", language);
        }
        let request = self
            .client
            .request(reqwest::Method::POST, AUDIO_PATH, TRANSCRIBE_TIMEOUT)
            .multipart(form);
        let (status, text) =
            send_text(request, cancellation, "transcription", MAX_TEXT_RESPONSE_BYTES).await?;
        ensure_success(status, &text, "transcription")?;
        let payload = parse_json("transcription", &text)?;
        let transcript = ["text", "transcript"]
            .iter()
            .find_map(|key| payload.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                Failure::tool(
                    "TRANSCRIBE_EMPTY",
                    format!(
                        "the transcription API returned no transcript: {}",
                        snippet(&text, MAX_ERROR_BODY_CHARS)
                    ),
                )
            })?
            .to_owned();
        let (output, truncated) = truncate_chars(&transcript, MAX_TEXT_OUTPUT_CHARS);
        let output = if truncated {
            format!("{output}\n\n[output truncated]")
        } else {
            output
        };
        let mut metadata = Map::new();
        metadata.insert("model".into(), json!(TRANSCRIBE_MODEL));
        metadata.insert("path".into(), json!(relative.clone()));
        metadata.insert("truncated".into(), json!(truncated));
        Ok(ToolResult::success_with_metadata(output, metadata))
    }
}

#[async_trait]
impl AgentTool for TranscribeTool {
    fn name(&self) -> &str {
        "transcribe"
    }

    fn description(&self) -> &str {
        "Transcribe an AUDIO file (mp3, wav, m4a, webm, ogg, flac...) to text via speech recognition. Bills per audio second. Use when the user uploads a recording, meeting, voicemail, or podcast and wants its spoken content as text. Pass its workspace-relative path (e.g. `recordings/call.mp3`). For PDFs or images use the ocr tool instead — this is audio only."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Workspace-relative path of the audio file, e.g. `recordings/call.mp3`. Relative to the project root; absolute paths are rejected."
                },
                "language": {
                    "type": "string",
                    "description": "Optional ISO-639-1 language code such as en or lv"
                }
            },
            "required": ["path"]
        })
    }

    fn timeout(&self) -> Option<Duration> {
        Some(TRANSCRIBE_TIMEOUT)
    }

    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        finish(self.run(arguments, &context, &cancellation).await)
    }
}

// -------------------------------------------------------------- web access

fn validate_http_url(value: &str) -> ToolOutcome<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(Failure::tool("INVALID_URL", "'url' must not be empty"));
    }
    if trimmed.chars().count() > MAX_URL_CHARS {
        return Err(Failure::tool(
            "INVALID_URL",
            format!("urls may not exceed {MAX_URL_CHARS} characters"),
        ));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| Failure::tool("INVALID_URL", format!("'{trimmed}' is not an absolute URL")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Failure::tool(
            "INVALID_URL",
            "only http and https URLs are allowed",
        ));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(Failure::tool("INVALID_URL", "urls must include a host"));
    }
    Ok(parsed.to_string())
}

fn tag_name(tag: &str) -> String {
    tag.trim_start_matches('/')
        .trim_start()
        .split(|ch: char| ch.is_whitespace() || ch == '/' || ch == '>')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        let candidate = &rest[index..];
        let end = candidate.find(';').filter(|end| *end <= 12);
        match end {
            Some(end) => {
                let entity = &candidate[1..end];
                match entity_value(entity) {
                    Some(value) => out.push_str(&value),
                    None => out.push_str(&candidate[..=end]),
                }
                rest = &candidate[end + 1..];
            }
            None => {
                out.push_str(candidate);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity_value(entity: &str) -> Option<String> {
    if let Some(number) = entity.strip_prefix('#') {
        let code = if let Some(hex) = number
            .strip_prefix('x')
            .or_else(|| number.strip_prefix('X'))
        {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            number.parse::<u32>().ok()?
        };
        return char::from_u32(code).map(|value| value.to_string());
    }
    let value = match entity {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "mdash" => "—",
        "ndash" => "–",
        "hellip" => "…",
        "rsquo" => "’",
        "lsquo" => "‘",
        "ldquo" => "“",
        "rdquo" => "”",
        "copy" => "©",
        "reg" => "®",
        _ => return None,
    };
    Some(value.to_owned())
}

fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "br"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
            | "ul"
    )
}

fn normalize_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    let mut newlines = 0usize;
    for ch in text.chars() {
        match ch {
            '\r' => {}
            '\n' => {
                newlines += 1;
                pending_space = false;
            }
            ' ' | '\t' | '\u{00a0}' | '\u{000c}' | '\u{200b}' => pending_space = true,
            _ => {
                if newlines > 0 {
                    out.push('\n');
                    if newlines > 1 {
                        out.push('\n');
                    }
                    newlines = 0;
                } else if pending_space && !out.is_empty() && !out.ends_with('\n') {
                    out.push(' ');
                }
                pending_space = false;
                out.push(ch);
            }
        }
    }
    out.trim().to_owned()
}

/// Converts an HTML document into readable text: drops tags, script/style
/// bodies and comments, decodes entities, and normalizes whitespace.
fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let Some(gt) = rest[lt..].find('>') else {
            rest = "";
            break;
        };
        let raw_tag = &rest[lt + 1..lt + gt];
        let name = tag_name(raw_tag);
        let after = &rest[lt + gt + 1..];
        if matches!(name.as_str(), "script" | "style" | "noscript" | "template") {
            let closing = format!("</{name}");
            match after.to_ascii_lowercase().find(&closing) {
                Some(index) => {
                    let tail = &after[index..];
                    rest = match tail.find('>') {
                        Some(end) => &tail[end + 1..],
                        None => "",
                    };
                }
                None => {
                    rest = "";
                }
            }
            out.push('\n');
            continue;
        }
        if is_block_tag(&name) {
            out.push('\n');
        }
        rest = after;
    }
    out.push_str(rest);
    normalize_whitespace(&decode_entities(&out))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SearchHit {
    title: String,
    url: String,
    snippet: String,
}

fn first_string<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Does this string name a page rather than a query?
///
/// Deliberately strict: a scheme AND a host, so a search like "rust 1.27"
/// or "go.dev release notes" is never mistaken for a URL.
fn looks_like_url(value: &str) -> bool {
    let trimmed = value.trim();
    let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && host.contains('.')
}

fn search_hits(payload: &Value) -> Vec<SearchHit> {
    let items = payload
        .get("results")
        .or_else(|| payload.get("data"))
        .or_else(|| payload.get("items"))
        .or_else(|| payload.get("hits"))
        .and_then(Value::as_array)
        .or_else(|| payload.as_array())
        .cloned()
        .unwrap_or_default();
    let mut hits = Vec::new();
    for item in items {
        let Some(url) = first_string(&item, &["url", "link", "href"]) else {
            continue;
        };
        let title = first_string(&item, &["title", "name"]).unwrap_or(url);
        let summary = first_string(&item, &["snippet", "description", "content", "text"])
            .map(|text| snippet(text, MAX_SEARCH_SNIPPET_CHARS))
            .unwrap_or_default();
        hits.push(SearchHit {
            title: snippet(title, 200),
            url: url.to_owned(),
            snippet: summary,
        });
        if hits.len() == MAX_SEARCH_RESULTS {
            break;
        }
    }
    hits
}

fn render_hits(query: &str, hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return format!("No web results found for \"{query}\".");
    }
    let mut out = format!("Web results for \"{query}\":\n");
    for (index, hit) in hits.iter().enumerate() {
        out.push_str(&format!("\n{}. {}\n   {}\n", index + 1, hit.title, hit.url));
        if !hit.snippet.is_empty() {
            out.push_str(&format!("   {}\n", hit.snippet));
        }
    }
    out.trim_end().to_owned()
}

/// API-backed search and fetch. The desktop never contacts search engines or
/// arbitrary pages itself; when the hosted API has no such route the tool
/// reports `NOT_CONFIGURED` instead of falling back to local scraping.
pub struct WebSearchTool {
    client: HostedClient,
}

impl WebSearchTool {
    pub fn new(config: HostedCapabilityConfig) -> AppResult<Self> {
        Ok(Self {
            client: HostedClient::new(config)?,
        })
    }

    async fn run(
        &self,
        arguments: &Value,
        cancellation: &CancellationToken,
    ) -> ToolOutcome<ToolResult> {
        let query = optional_text(arguments, "query", MAX_QUERY_CHARS)?;
        let url = optional_text(arguments, "url", MAX_URL_CHARS)?;
        let mode = match arguments.get("mode").and_then(Value::as_str) {
            Some(value) => {
                let value = value.trim().to_ascii_lowercase();
                if !matches!(value.as_str(), "search" | "fetch") {
                    return Err(Failure::tool(
                        "INVALID_ARGUMENTS",
                        "'mode' must be 'search' or 'fetch'",
                    ));
                }
                value
            }
            None if query.is_none() && url.is_some() => "fetch".to_owned(),
            None => "search".to_owned(),
        };
        if mode == "search" {
            // A model sometimes puts a URL in `query` and means "read this".
            // Treating it as a search term returns nothing useful, so route it
            // to fetch instead of searching for the literal URL string.
            if let Some(candidate) = query.as_deref().filter(|q| looks_like_url(q)) {
                if url.is_none() {
                    return self.fetch(candidate.trim(), cancellation).await;
                }
            }
            let query = query.ok_or_else(|| {
                Failure::tool("INVALID_ARGUMENTS", "'query' is required for search mode")
            })?;
            self.search(&query, arguments, cancellation).await
        } else {
            // Same tolerance in the other direction: mode=fetch with the URL in
            // `query`. Observed live, and the error it produced ("'url' is
            // required for fetch mode") pointed at the wrong argument.
            let url = match url {
                Some(url) => url,
                None => match query.as_deref().filter(|q| looks_like_url(q)) {
                    Some(candidate) => candidate.trim().to_owned(),
                    None => {
                        return Err(Failure::tool(
                            "INVALID_ARGUMENTS",
                            "'url' is required for fetch mode (a full http(s) URL, not a search query)",
                        ))
                    }
                },
            };
            self.fetch(&url, cancellation).await
        }
    }

    async fn search(
        &self,
        query: &str,
        arguments: &Value,
        cancellation: &CancellationToken,
    ) -> ToolOutcome<ToolResult> {
        let Some(path) = self.client.config.web_search_path.clone() else {
            return Err(unconfigured_route("web search"));
        };
        let limit = arguments
            .get("max_results")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(5)
            .clamp(1, MAX_SEARCH_RESULTS);
        let body = json!({"query": query, "max_results": limit});
        let request = self
            .client
            .request(reqwest::Method::POST, &path, WEB_TIMEOUT)
            .json(&body);
        let (status, text) =
            send_text(request, cancellation, "web search", MAX_FETCH_BODY_BYTES).await?;
        if !status.is_success() {
            return Err(web_route_failure(status, &text, "web search", &path));
        }
        let payload = parse_json("web search", &text)?;
        let hits = search_hits(&payload);
        let (output, truncated) =
            truncate_chars(&render_hits(query, &hits), MAX_FETCH_OUTPUT_CHARS);
        let output = if truncated {
            format!("{output}\n\n[output truncated]")
        } else {
            output
        };
        let mut metadata = Map::new();
        metadata.insert("mode".into(), json!("search"));
        metadata.insert("query".into(), json!(query));
        metadata.insert("resultCount".into(), json!(hits.len()));
        metadata.insert(
            "results".into(),
            Value::Array(
                hits.iter()
                    .map(|hit| json!({"title": hit.title, "url": hit.url, "snippet": hit.snippet}))
                    .collect(),
            ),
        );
        Ok(ToolResult::success_with_metadata(output, metadata))
    }

    async fn fetch(
        &self,
        raw_url: &str,
        cancellation: &CancellationToken,
    ) -> ToolOutcome<ToolResult> {
        let Some(path) = self.client.config.web_fetch_path.clone() else {
            return Err(unconfigured_route("web fetch"));
        };
        let url = validate_http_url(raw_url)?;
        let body = json!({"url": url});
        let request = self
            .client
            .request(reqwest::Method::POST, &path, WEB_TIMEOUT)
            .json(&body);
        let (status, text) =
            send_text(request, cancellation, "web fetch", MAX_FETCH_BODY_BYTES).await?;
        if !status.is_success() {
            return Err(web_route_failure(status, &text, "web fetch", &path));
        }
        let (title, content) = match serde_json::from_str::<Value>(&text) {
            Ok(payload) => {
                let title = first_string(&payload, &["title"]).map(str::to_owned);
                let content = first_string(&payload, &["content", "text", "markdown", "html"])
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        Failure::tool(
                            "INVALID_RESPONSE",
                            format!(
                                "web fetch returned no readable content: {}",
                                snippet(&text, MAX_ERROR_BODY_CHARS)
                            ),
                        )
                    })?;
                (title, content)
            }
            Err(_) => (None, text.clone()),
        };
        let content = if content.contains('<') && content.contains('>') {
            html_to_text(&content)
        } else {
            normalize_whitespace(&decode_entities(&content))
        };
        if content.is_empty() {
            return Err(Failure::tool(
                "FETCH_EMPTY",
                format!("{url} produced no readable text"),
            ));
        }
        let (content, truncated) = truncate_chars(&content, MAX_FETCH_OUTPUT_CHARS);
        let mut output = String::new();
        if let Some(title) = title.as_deref().filter(|title| !title.is_empty()) {
            output.push_str(&format!("# {title}\n\n"));
        }
        output.push_str(&format!("Source: {url}\n\n{content}"));
        if truncated {
            output.push_str("\n\n[output truncated]");
        }
        let mut metadata = Map::new();
        metadata.insert("mode".into(), json!("fetch"));
        metadata.insert("url".into(), json!(url));
        metadata.insert("truncated".into(), json!(truncated));
        Ok(ToolResult::success_with_metadata(output, metadata))
    }
}

fn unconfigured_route(label: &str) -> Failure {
    Failure::tool(
        "NOT_CONFIGURED",
        format!(
            "{label} is not available: the hosted API has no documented web route, so the desktop does not scrape or fetch pages directly."
        ),
    )
}

fn web_route_failure(status: reqwest::StatusCode, body: &str, label: &str, path: &str) -> Failure {
    if matches!(status.as_u16(), 404 | 405 | 501) {
        return Failure::tool(
            "NOT_CONFIGURED",
            format!(
                "{label} is not available: the hosted API has no documented route at {} (HTTP {}).",
                path.trim_start_matches('/'),
                status.as_u16()
            ),
        );
    }
    Failure::tool(
        status_code(status),
        format!(
            "{label} failed with HTTP {}: {}",
            status.as_u16(),
            snippet(body, MAX_ERROR_BODY_CHARS)
        ),
    )
}

#[async_trait]
impl AgentTool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "Search the web, or read one page. Two modes, each with its own required argument:\n\
         - search: set mode=\"search\" and query=<what to look for>.\n\
         - fetch: set mode=\"fetch\" and url=<the full http(s) URL to read>.\n\
         `query` and `url` are NOT interchangeable: `query` is never treated as a URL, and `url` is never searched. Running a search first and reading a result is the usual pattern."
    }

    fn parameters_schema(&self) -> Value {
        // `required` cannot express "url when mode=fetch" — JSON Schema needs
        // oneOf for that, which some providers mangle. Instead each property is
        // documented as conditionally required AND the run() path accepts a bare
        // URL in `query` for fetch mode, so a model that puts the URL in the
        // wrong field still works. Observed live: {"mode":"fetch","query":"https://…"}
        // failed with "'url' is required for fetch mode".
        json!({
            "type": "object",
            "properties": {
                "mode": {
                    "type": "string",
                    "enum": ["search", "fetch"],
                    "description": "REQUIRED. 'search' finds pages; 'fetch' reads one URL. Defaults to search."
                },
                "query": {
                    "type": "string",
                    "description": "REQUIRED when mode=search. The search text. Do not put a URL here for fetch mode; use url."
                },
                "url": {
                    "type": "string",
                    "description": "REQUIRED when mode=fetch. Full http(s) URL of the page to read."
                },
                "max_results": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 10,
                    "description": "Search mode only. Maximum results; default 5."
                }
            },
            "required": ["mode"],
            "anyOf": [
                { "properties": { "mode": { "const": "search" } }, "required": ["query"] },
                { "properties": { "mode": { "const": "fetch" } }, "required": ["url"] }
            ]
        })
    }

    fn timeout(&self) -> Option<Duration> {
        Some(WEB_TIMEOUT)
    }

    async fn validate_arguments(
        &self,
        arguments: &Value,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<bool> {
        let has = |key: &str| {
            arguments
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        };
        Ok(has("query") || has("url"))
    }

    async fn execute(
        &self,
        arguments: Value,
        _context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        finish(self.run(&arguments, &cancellation).await)
    }
}

// ---------------------------------------------------------------- memory

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemoryTarget {
    Project,
    User,
}

impl MemoryTarget {
    fn parse(value: Option<&str>) -> ToolOutcome<Self> {
        match value.map(str::trim) {
            Some("project") => Ok(Self::Project),
            Some("user") => Ok(Self::User),
            _ => Err(Failure::tool(
                "INVALID_ARGUMENTS",
                "'target' must be 'project' or 'user'",
            )),
        }
    }

    fn budget(self) -> usize {
        match self {
            Self::Project => MEMORY_PROJECT_CHAR_BUDGET,
            Self::User => MEMORY_USER_CHAR_BUDGET,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MemoryOperation {
    Add { content: String },
    Replace { old_text: String, content: String },
    Remove { old_text: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MemoryRequest {
    target: MemoryTarget,
    operation: MemoryOperation,
}

impl MemoryRequest {
    fn parse(arguments: &Value) -> ToolOutcome<Self> {
        let target = MemoryTarget::parse(arguments.get("target").and_then(Value::as_str))?;
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| {
                Failure::tool(
                    "INVALID_ARGUMENTS",
                    "'action' must be 'add', 'replace', or 'remove'",
                )
            })?;
        let operation = match action {
            "add" => MemoryOperation::Add {
                content: memory_entry_text(arguments, "content")?,
            },
            "replace" => MemoryOperation::Replace {
                old_text: memory_needle(arguments)?,
                content: memory_entry_text(arguments, "content")?,
            },
            "remove" => MemoryOperation::Remove {
                old_text: memory_needle(arguments)?,
            },
            other => {
                return Err(Failure::tool(
                    "INVALID_ARGUMENTS",
                    format!("unknown memory action '{other}'; use add, replace, or remove"),
                ))
            }
        };
        Ok(Self { target, operation })
    }
}

fn memory_entry_text(arguments: &Value, key: &str) -> ToolOutcome<String> {
    let value = arguments
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            Failure::tool(
                "INVALID_ARGUMENTS",
                format!("'{key}' must be a non-empty string"),
            )
        })?;
    if value.chars().count() > MAX_MEMORY_ENTRY_CHARS {
        return Err(Failure::tool(
            "MEMORY_ENTRY_TOO_LARGE",
            format!("a memory entry may not exceed {MAX_MEMORY_ENTRY_CHARS} characters"),
        ));
    }
    if value.contains('\n') && value.lines().count() > 4 {
        return Err(Failure::tool(
            "MEMORY_ENTRY_TOO_LARGE",
            "store one fact per entry instead of a multi-line block",
        ));
    }
    Ok(value.to_owned())
}

fn memory_needle(arguments: &Value) -> ToolOutcome<String> {
    let value = arguments
        .get("old_text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            Failure::tool(
                "INVALID_ARGUMENTS",
                "'old_text' must be a non-empty substring of an existing entry",
            )
        })?;
    if value.chars().count() > MAX_MEMORY_ENTRY_CHARS {
        return Err(Failure::tool(
            "INVALID_ARGUMENTS",
            "'old_text' is longer than any possible entry",
        ));
    }
    Ok(value.to_owned())
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct MemoryFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    entries: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MemoryReport {
    action: &'static str,
    entries: usize,
    used: usize,
    budget: usize,
}

type MemoryResult<T> = std::result::Result<T, (&'static str, String)>;

fn memory_failure(code: &'static str, message: impl Into<String>) -> (&'static str, String) {
    (code, message.into())
}

fn memory_used(entries: &[String]) -> usize {
    entries.iter().map(|entry| entry.chars().count()).sum()
}

fn memory_index(entries: &[String], needle: &str) -> MemoryResult<usize> {
    let matches = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.contains(needle))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    match matches.len() {
        0 => Err(memory_failure(
            "MEMORY_NOT_FOUND",
            format!("no memory entry contains \"{needle}\""),
        )),
        1 => Ok(matches[0]),
        count => Err(memory_failure(
            "MEMORY_AMBIGUOUS",
            format!("{count} memory entries contain \"{needle}\"; use a longer unique substring"),
        )),
    }
}

fn mutate_memory(
    path: &Path,
    request: &MemoryRequest,
    budget: usize,
) -> MemoryResult<MemoryReport> {
    let mut file = if path.exists() {
        Storage::read_json::<MemoryFile>(path, MAX_MEMORY_FILE_BYTES)
            .map_err(|e| memory_failure("MEMORY_READ_FAILED", e.to_string()))?
    } else {
        MemoryFile::default()
    };
    let used_before = memory_used(&file.entries);

    match &request.operation {
        MemoryOperation::Add { content } => {
            if file.entries.iter().any(|entry| entry == content) {
                return Err(memory_failure(
                    "MEMORY_DUPLICATE",
                    "that fact is already stored; use replace to change it",
                ));
            }
            if file.entries.len() >= MAX_MEMORY_ENTRIES {
                return Err(memory_failure(
                    "MEMORY_FULL",
                    format!(
                        "the {} store already holds {MAX_MEMORY_ENTRIES} entries; remove one first",
                        request.target.label()
                    ),
                ));
            }
            let added = content.chars().count();
            if used_before + added > budget {
                return Err(memory_failure(
                    "MEMORY_FULL",
                    format!(
                        "the {} store is limited to {budget} characters and holds {used_before}; replace or remove an entry before adding more",
                        request.target.label()
                    ),
                ));
            }
            file.entries.push(content.clone());
        }
        MemoryOperation::Replace { old_text, content } => {
            let index = memory_index(&file.entries, old_text)?;
            let previous = file.entries[index].chars().count();
            let replacement = content.chars().count();
            let after = used_before.saturating_sub(previous) + replacement;
            if after > budget {
                return Err(memory_failure(
                    "MEMORY_FULL",
                    format!(
                        "that replacement would use {after} of {budget} characters; shorten it or remove another entry"
                    ),
                ));
            }
            file.entries[index] = content.clone();
        }
        MemoryOperation::Remove { old_text } => {
            let index = memory_index(&file.entries, old_text)?;
            file.entries.remove(index);
        }
    }

    file.version = 1;
    let mut bytes = serde_json::to_vec_pretty(&file)
        .map_err(|e| memory_failure("MEMORY_WRITE_FAILED", e.to_string()))?;
    bytes.push(b'\n');
    Storage::atomic_write(path, &bytes)
        .map_err(|e| memory_failure("MEMORY_WRITE_FAILED", e.to_string()))?;
    Ok(MemoryReport {
        action: match &request.operation {
            MemoryOperation::Add { .. } => "added",
            MemoryOperation::Replace { .. } => "replaced",
            MemoryOperation::Remove { .. } => "removed",
        },
        entries: file.entries.len(),
        used: memory_used(&file.entries),
        budget,
    })
}

fn memory_digest(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Process-wide serialization of memory read-modify-write cycles. The guard is
/// held across the blocking load, mutation, and atomic write.
static MEMORY_LOCK: LazyLock<AsyncMutex<()>> = LazyLock::new(|| AsyncMutex::new(()));

/// Durable facts stored in app-data: one file per project and one per user.
pub struct MemoryTool {
    storage: Arc<Storage>,
}

impl MemoryTool {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self { storage }
    }

    fn memory_path(
        &self,
        target: MemoryTarget,
        project_id: &str,
        user_id: &str,
    ) -> AppResult<PathBuf> {
        let key = match target {
            MemoryTarget::Project => format!("memory/projects/{}.json", memory_digest(project_id)),
            MemoryTarget::User => format!("memory/users/{}.json", memory_digest(user_id)),
        };
        self.storage.path(key)
    }

    async fn apply(
        &self,
        project_id: &str,
        user_id: &str,
        request: MemoryRequest,
        cancellation: &CancellationToken,
    ) -> ToolOutcome<ToolResult> {
        if request.target == MemoryTarget::User && user_id.trim().is_empty() {
            return Err(Failure::tool(
                "MEMORY_NO_USER",
                "the user store needs a signed-in user id",
            ));
        }
        let path = tool_error(
            "MEMORY_PATH_ERROR",
            self.memory_path(request.target, project_id, user_id),
        )?;
        let budget = request.target.budget();
        let target = request.target;
        if cancellation.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        // The guard is held until the blocking mutation and atomic write finish,
        // so two runs can never interleave a read-modify-write cycle. The work is
        // short and bounded, so it is awaited rather than cancelled mid-write.
        let _guard = MEMORY_LOCK.lock().await;
        let report = tokio::task::spawn_blocking(move || mutate_memory(&path, &request, budget))
            .await
            .map_err(|e| Failure::tool("MEMORY_TASK_FAILED", e.to_string()))?
            .map_err(|(code, message)| Failure::tool(code, message))?;
        let mut metadata = Map::new();
        metadata.insert("target".into(), json!(target.label()));
        metadata.insert("action".into(), json!(report.action));
        metadata.insert("entries".into(), json!(report.entries));
        metadata.insert("characters".into(), json!(report.used));
        metadata.insert("budget".into(), json!(report.budget));
        Ok(ToolResult::success_with_metadata(
            format!(
                "{} {} entr{} in the {} memory store ({}/{} characters used).",
                match report.action {
                    "added" => "Added",
                    "replaced" => "Replaced",
                    _ => "Removed",
                },
                report.entries,
                if report.entries == 1 { "y" } else { "ies" },
                target.label(),
                report.used,
                report.budget
            ),
            metadata,
        ))
    }
}

#[async_trait]
impl AgentTool for MemoryTool {
    fn name(&self) -> &str {
        "memory"
    }

    fn description(&self) -> &str {
        "Save a durable fact across chats. Two stores: target=\"project\" for per-project notes (file layout, conventions, fixes, env quirks); target=\"user\" for the cross-project profile (name, preferences, communication style). Actions: add (append), replace (old_text = short unique substring of the entry; content = new full text), remove (old_text = short unique substring). Char-budget enforced; replace or remove an existing entry if full. One fact per entry."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["add", "replace", "remove"]
                },
                "target": {
                    "type": "string",
                    "enum": ["project", "user"],
                    "description": "project for this repository, user for cross-project preferences"
                },
                "content": {
                    "type": "string",
                    "description": "One fact, for add and replace"
                },
                "old_text": {
                    "type": "string",
                    "description": "Short unique substring of the existing entry, for replace and remove"
                }
            },
            "required": ["action", "target"]
        })
    }

    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(15))
    }

    async fn validate_arguments(
        &self,
        arguments: &Value,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<bool> {
        let has = |key: &str| {
            arguments
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        };
        let valid_target = matches!(
            arguments.get("target").and_then(Value::as_str),
            Some("project") | Some("user")
        );
        Ok(valid_target
            && match arguments.get("action").and_then(Value::as_str) {
                Some("add") => has("content"),
                Some("replace") => has("content") && has("old_text"),
                Some("remove") => has("old_text"),
                _ => false,
            })
    }

    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let request = match MemoryRequest::parse(&arguments) {
            Ok(request) => request,
            Err(failure) => return finish(Err(failure)),
        };
        let project_id = context.project_id.to_string();
        finish(
            self.apply(&project_id, &context.user_id, request, &cancellation)
                .await,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn memory_tool() -> (TempDir, MemoryTool) {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(Storage::new(temp.path().join("app-data")).unwrap());
        (temp, MemoryTool::new(storage))
    }

    async fn memory_call(
        tool: &MemoryTool,
        project: &str,
        user: &str,
        arguments: Value,
    ) -> ToolResult {
        match MemoryRequest::parse(&arguments) {
            Ok(request) => match tool
                .apply(project, user, request, &CancellationToken::new())
                .await
            {
                Ok(result) => result,
                Err(Failure::Tool { code, message }) => ToolResult::error(message, code),
                Err(Failure::Cancelled) => ToolResult::cancelled("cancelled"),
            },
            Err(Failure::Tool { code, message }) => ToolResult::error(message, code),
            Err(Failure::Cancelled) => ToolResult::cancelled("cancelled"),
        }
    }

    fn stored(tool: &MemoryTool, project: &str, user: &str, target: MemoryTarget) -> Vec<String> {
        let path = tool.memory_path(target, project, user).unwrap();
        if !path.exists() {
            return Vec::new();
        }
        Storage::read_json::<MemoryFile>(&path, MAX_MEMORY_FILE_BYTES)
            .unwrap()
            .entries
    }

    #[tokio::test]
    async fn memory_add_replace_and_remove_are_persistent() {
        let (_temp, tool) = memory_tool();
        let added = memory_call(
            &tool,
            "project-a",
            "user-1",
            json!({"action": "add", "target": "project", "content": "Build with npm run build"}),
        )
        .await;
        assert!(!added.is_error);
        assert!(added.output.contains("1 entry"));
        assert_eq!(
            stored(&tool, "project-a", "user-1", MemoryTarget::Project),
            vec!["Build with npm run build".to_owned()]
        );

        let replaced = memory_call(
            &tool,
            "project-a",
            "user-1",
            json!({
                "action": "replace",
                "target": "project",
                "old_text": "npm run build",
                "content": "Build with pnpm build"
            }),
        )
        .await;
        assert!(!replaced.is_error, "{}", replaced.output);
        assert_eq!(
            stored(&tool, "project-a", "user-1", MemoryTarget::Project),
            vec!["Build with pnpm build".to_owned()]
        );

        let removed = memory_call(
            &tool,
            "project-a",
            "user-1",
            json!({"action": "remove", "target": "project", "old_text": "pnpm"}),
        )
        .await;
        assert!(!removed.is_error, "{}", removed.output);
        assert!(stored(&tool, "project-a", "user-1", MemoryTarget::Project).is_empty());
    }

    #[tokio::test]
    async fn memory_targets_and_projects_are_isolated() {
        let (_temp, tool) = memory_tool();
        memory_call(
            &tool,
            "project-a",
            "user-1",
            json!({"action": "add", "target": "project", "content": "project a fact"}),
        )
        .await;
        memory_call(
            &tool,
            "project-b",
            "user-1",
            json!({"action": "add", "target": "project", "content": "project b fact"}),
        )
        .await;
        memory_call(
            &tool,
            "project-a",
            "user-1",
            json!({"action": "add", "target": "user", "content": "prefers Latvian"}),
        )
        .await;
        memory_call(
            &tool,
            "project-b",
            "user-2",
            json!({"action": "add", "target": "user", "content": "other user fact"}),
        )
        .await;

        assert_eq!(
            stored(&tool, "project-a", "user-1", MemoryTarget::Project),
            vec!["project a fact".to_owned()]
        );
        assert_eq!(
            stored(&tool, "project-b", "user-1", MemoryTarget::Project),
            vec!["project b fact".to_owned()]
        );
        // The user store is cross-project for one user and separate per user.
        assert_eq!(
            stored(&tool, "project-a", "user-1", MemoryTarget::User),
            vec!["prefers Latvian".to_owned()]
        );
        assert_eq!(
            stored(&tool, "project-b", "user-1", MemoryTarget::User),
            vec!["prefers Latvian".to_owned()]
        );
        assert_eq!(
            stored(&tool, "project-b", "user-2", MemoryTarget::User),
            vec!["other user fact".to_owned()]
        );
    }

    #[tokio::test]
    async fn memory_rejects_duplicates_ambiguous_matches_and_overflow() {
        let (_temp, tool) = memory_tool();
        memory_call(
            &tool,
            "p",
            "u",
            json!({"action": "add", "target": "user", "content": "likes tabs"}),
        )
        .await;
        let duplicate = memory_call(
            &tool,
            "p",
            "u",
            json!({"action": "add", "target": "user", "content": "likes tabs"}),
        )
        .await;
        assert!(duplicate.is_error);
        assert_eq!(duplicate.error_code.as_deref(), Some("MEMORY_DUPLICATE"));

        memory_call(
            &tool,
            "p",
            "u",
            json!({"action": "add", "target": "user", "content": "likes spaces"}),
        )
        .await;
        let ambiguous = memory_call(
            &tool,
            "p",
            "u",
            json!({"action": "remove", "target": "user", "old_text": "likes"}),
        )
        .await;
        assert!(ambiguous.is_error);
        assert_eq!(ambiguous.error_code.as_deref(), Some("MEMORY_AMBIGUOUS"));

        let missing = memory_call(
            &tool,
            "p",
            "u",
            json!({"action": "remove", "target": "user", "old_text": "nothing like this"}),
        )
        .await;
        assert_eq!(missing.error_code.as_deref(), Some("MEMORY_NOT_FOUND"));

        let first = memory_call(
            &tool,
            "p",
            "u",
            json!({"action": "add", "target": "project", "content": "x".repeat(MAX_MEMORY_ENTRY_CHARS)}),
        )
        .await;
        assert!(!first.is_error, "{}", first.output);
        let mut overflow = ToolResult::default();
        for index in 0..8u8 {
            let content = format!("{}{index}", "y".repeat(MAX_MEMORY_ENTRY_CHARS - 1));
            overflow = memory_call(
                &tool,
                "p",
                "u",
                json!({"action": "add", "target": "project", "content": content}),
            )
            .await;
            if overflow.is_error {
                break;
            }
        }
        assert!(overflow.is_error);
        assert_eq!(overflow.error_code.as_deref(), Some("MEMORY_FULL"));
    }

    #[test]
    fn workspace_paths_accept_relative_and_reject_escapes() {
        assert_eq!(workspace_relative_path("images/logo.png").unwrap(), "images/logo.png");
        assert_eq!(
            workspace_relative_path("./data//report.pdf").unwrap(),
            "data/report.pdf"
        );
        // The container mount is GONE, not tolerated: it does not exist on a
        // user's machine, so accepting it silently taught the model a path that
        // only worked because the tool stripped it back off.
        assert!(workspace_relative_path("/mnt/workspace/images/logo.png").is_err());
        // A drive-letter path is rejected: workspace paths are relative only.
        assert!(workspace_relative_path("C:\\work\\a.png").is_err());
        for bad in [
            "",
            "/etc/passwd",
            "../secret.png",
            "images/../../secret.png",
        ] {
            let failure = workspace_relative_path(bad).unwrap_err();
            assert!(
                matches!(failure, Failure::Tool { .. }),
                "{bad} should be rejected"
            );
        }
    }

    #[test]
    fn urls_must_be_absolute_http_or_https() {
        assert_eq!(
            validate_http_url(" https://example.com/a?b=1 ").unwrap(),
            "https://example.com/a?b=1"
        );
        assert_eq!(
            validate_http_url("http://example.com").unwrap(),
            "http://example.com/"
        );
        for bad in [
            "",
            "example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(validate_http_url(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn html_extraction_drops_markup_and_decodes_entities() {
        let html = "<html><head><title>Docs</title><style>body{color:red}</style>\
<script>var x = '<p>noise</p>';</script></head>\
<body><h1>Title</h1><p>First&nbsp;line &amp; more</p>\
<!-- comment --><div>Second   line</div></body></html>";
        let text = html_to_text(html);
        assert!(text.contains("Title"));
        assert!(text.contains("First line & more"));
        assert!(text.contains("Second line"));
        assert!(!text.contains("color:red"));
        assert!(!text.contains("noise"));
        assert!(!text.contains("comment"));
        assert!(!text.contains('<'));
    }

    #[test]
    fn image_names_are_kebab_and_extension_is_detected() {
        assert_eq!(image_slug("Logo Draft.png"), "logo-draft");
        assert_eq!(image_slug("  ***  "), "image");
        assert_eq!(
            image_extension(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).unwrap(),
            "png"
        );
        assert_eq!(image_extension(&[0xff, 0xd8, 0xff, 0xe0]).unwrap(), "jpg");
        assert!(image_extension(b"not an image").is_err());
    }

    #[test]
    fn document_and_audio_types_are_classified() {
        assert!(matches!(
            document_kind("scan.pdf").unwrap(),
            DocumentKind::Pdf
        ));
        assert!(matches!(
            document_kind("photo.JPG").unwrap(),
            DocumentKind::Image("image/jpeg")
        ));
        assert!(document_kind("notes.txt").is_err());
        assert_eq!(audio_media_type("meeting.m4a").unwrap(), "audio/mp4");
        assert!(audio_media_type("movie.mkv").is_err());
    }

    #[test]
    fn chat_content_is_extracted_from_string_and_parts() {
        let text = json!({"choices": [{"message": {"content": "  page one\npage two  "}}]});
        assert_eq!(
            message_content_text(&text).unwrap().trim(),
            "page one\npage two"
        );
        let parts = json!({"choices": [{"message": {"content": [
            {"type": "text", "text": "alpha"},
            {"type": "text", "text": "beta"}
        ]}}]});
        assert_eq!(message_content_text(&parts).unwrap(), "alpha\nbeta");
        assert!(message_content_text(&json!({"choices": []})).is_none());
    }

    #[test]
    fn search_results_accept_common_shapes_and_bound_output() {
        let payload = json!({"results": [
            {"title": "Rust", "url": "https://rust-lang.org", "snippet": "systems language"},
            {"name": "Docs", "link": "https://docs.rs", "description": "crate docs"},
            {"title": "missing url"}
        ]});
        let hits = search_hits(&payload);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[1].url, "https://docs.rs");
        let rendered = render_hits("rust", &hits);
        assert!(rendered.contains("1. Rust"));
        assert!(rendered.contains("https://docs.rs"));
        assert_eq!(search_hits(&json!({"results": []})).len(), 0);
        assert!(render_hits("nothing", &[]).contains("No web results"));
    }

    #[test]
    fn capability_tools_expose_the_required_names_and_descriptions() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(Storage::new(temp.path().join("app-data")).unwrap());
        let workspace = Arc::new(FileTree::new(storage.clone()));
        let config = HostedCapabilityConfig::new("https://example.test/api/v1", "token");

        let image = GenerateImageTool::new(config.clone(), workspace.clone()).unwrap();
        assert_eq!(image.name(), "generate_image");
        assert!(image.description().starts_with("Generate an image from a text description."));
        assert_eq!(image.timeout(), Some(IMAGE_TIMEOUT));
        assert_eq!(
            image.parameters_schema()["required"],
            json!(["prompt"])
        );

        let ocr = OcrTool::new(config.clone(), workspace).unwrap();
        assert_eq!(ocr.name(), "ocr");
        // The description now leads with the ACTION, because the model was
        // shelling out to PDF tools instead of calling this one.
        assert!(ocr
            .description()
            .starts_with("Extract text, forms, and tables from PDFs"));
        assert!(ocr.description().contains("use read_file on the image"));
        assert_eq!(ocr.timeout(), Some(OCR_TIMEOUT));

        let transcribe = TranscribeTool::new(config.clone(), Arc::new(FileTree::new(storage.clone())))
            .unwrap();
        assert_eq!(transcribe.name(), "transcribe");
        assert!(transcribe
            .description()
            .starts_with("Transcribe an AUDIO file"));
        assert_eq!(transcribe.timeout(), Some(TRANSCRIBE_TIMEOUT));

        let web = WebSearchTool::new(config).unwrap();
        assert_eq!(web.name(), "web_search");
        // The description now spells out each mode's required argument; the
        // old one-liner did not, which is how a model came to send a URL in
        // `query` with mode=fetch.
        assert!(web.description().starts_with("Search the web, or read one page"));
        assert_eq!(web.timeout(), Some(WEB_TIMEOUT));

        let memory = MemoryTool::new(storage);
        assert_eq!(memory.name(), "memory");
        assert!(memory
            .description()
            .starts_with("Save a durable fact across chats."));
    }

    #[tokio::test]
    async fn web_search_without_a_documented_route_reports_not_configured() {
        let config = HostedCapabilityConfig::new("https://example.test/api/v1", "token");
        let tool = WebSearchTool::new(config).unwrap();
        let context = ToolExecutionContext::new(
            &ajelix_agent::AgentToolCall::new("call", 0, "web_search", "{}"),
            &ajelix_agent::AgentRunContext::default(),
            CancellationToken::new(),
        );
        let result = tool
            .execute(
                json!({"mode": "search", "query": "rust"}),
                context.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(result.is_error);
        assert_eq!(result.error_code.as_deref(), Some("NOT_CONFIGURED"));
        let fetch = tool
            .execute(
                json!({"mode": "fetch", "url": "https://example.com"}),
                context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(fetch.error_code.as_deref(), Some("NOT_CONFIGURED"));
    }

    #[tokio::test]
    async fn concurrent_memory_adds_are_serialized() {
        let (_temp, tool) = memory_tool();
        let tool = Arc::new(tool);
        let mut jobs = Vec::new();
        for index in 0..8u32 {
            let tool = tool.clone();
            jobs.push(tokio::spawn(async move {
                memory_call(
                    &tool,
                    "race",
                    "user",
                    json!({"action": "add", "target": "project", "content": format!("fact {index}")}),
                )
                .await
            }));
        }
        for job in jobs {
            let result = job.await.unwrap();
            assert!(!result.is_error, "{}", result.output);
        }
        let mut entries = stored(&tool, "race", "user", MemoryTarget::Project);
        entries.sort();
        assert_eq!(entries.len(), 8);
        assert_eq!(entries[0], "fact 0");
        assert_eq!(entries[7], "fact 7");
    }

    #[test]
    fn oversized_and_multiline_entries_are_rejected() {
        let oversized = json!({
            "action": "add",
            "target": "project",
            "content": "x".repeat(MAX_MEMORY_ENTRY_CHARS + 1)
        });
        assert!(matches!(
            MemoryRequest::parse(&oversized).unwrap_err(),
            Failure::Tool {
                code: "MEMORY_ENTRY_TOO_LARGE",
                ..
            }
        ));
        let multiline = json!({
            "action": "add",
            "target": "project",
            "content": "one\ntwo\nthree\nfour\nfive"
        });
        assert!(MemoryRequest::parse(&multiline).is_err());
        assert!(MemoryRequest::parse(&json!({"action": "add", "target": "team", "content": "x"})).is_err());
        assert!(MemoryRequest::parse(&json!({"action": "replace", "target": "user", "content": "x"})).is_err());
    }
}
