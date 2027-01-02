use crate::error::{error, AppError, Result};
use crate::models::{McpManifest, McpTransport};
use crate::secrets::{resolve, SecretStore};
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, TRANSFER_ENCODING,
};
use reqwest::Response;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::{timeout, Instant};

const PROTOCOL_VERSION: &str = "2025-03-26";
const OVERALL_TIMEOUT: Duration = Duration::from_secs(30);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_STDIO_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 8 * 1024 * 1024;
const MCP_SESSION_ID: HeaderName = HeaderName::from_static("mcp-session-id");
const MCP_PROTOCOL_VERSION: HeaderName = HeaderName::from_static("mcp-protocol-version");

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpTestResult {
    pub server_info: Value,
    pub capabilities: Value,
    pub tools: Vec<Value>,
    pub resources: Vec<Value>,
    pub prompts: Vec<Value>,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Clone)]
pub struct McpService {
    secrets: Arc<dyn SecretStore>,
}

impl McpService {
    pub fn new(secrets: Arc<dyn SecretStore>) -> Self {
        Self { secrets }
    }

    /// Invoke one discovered MCP tool with a fresh, bounded session.
    pub async fn call_tool(
        &self,
        manifest: &McpManifest,
        name: &str,
        arguments: Value,
    ) -> Result<Value> {
        let operation =
            async {
                let mut client = McpClient::connect(manifest, self.secrets.as_ref()).await?;
                let initialized = client
                .request_with_timeout(STARTUP_TIMEOUT, "initialize", json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "ajelix-code", "version": env!("CARGO_PKG_VERSION")}
                }))
                .await?;
                into_object(initialized, "initialize result")?
                    .remove("protocolVersion")
                    .as_ref()
                    .and_then(Value::as_str)
                    .filter(|version| *version == PROTOCOL_VERSION)
                    .ok_or_else(|| error("MCP server returned an unsupported protocol version"))?;
                client.notify("notifications/initialized").await?;
                let result = client
                    .request("tools/call", json!({"name": name, "arguments": arguments}))
                    .await?;
                client.close().await?;
                Ok(result)
            };
        timeout(OVERALL_TIMEOUT, operation)
            .await
            .map_err(|_| error("MCP tool call timed out"))?
    }

    pub async fn test(&self, manifest: &McpManifest) -> Result<McpTestResult> {
        let started = Instant::now();
        let outcome = match timeout(OVERALL_TIMEOUT, self.test_inner(manifest)).await {
            Ok(result) => result?,
            Err(_) => {
                return Err(error(format!(
                    "MCP test timed out after {} seconds",
                    OVERALL_TIMEOUT.as_secs()
                )))
            }
        };

        Ok(McpTestResult {
            server_info: outcome.server_info,
            capabilities: outcome.capabilities,
            tools: outcome.tools,
            resources: outcome.resources,
            prompts: outcome.prompts,
            duration_ms: started.elapsed().as_millis() as u64,
            session_id: outcome.session_id,
        })
    }

    async fn test_inner(&self, manifest: &McpManifest) -> Result<TestOutcome> {
        let mut client = McpClient::connect(manifest, self.secrets.as_ref()).await?;
        let mut discovery = discover(&mut client).await?;
        discovery.session_id = client.session_id();
        client.close().await?;
        Ok(discovery)
    }
}

struct TestOutcome {
    server_info: Value,
    capabilities: Value,
    tools: Vec<Value>,
    resources: Vec<Value>,
    prompts: Vec<Value>,
    session_id: Option<String>,
}

async fn discover(client: &mut McpClient) -> Result<TestOutcome> {
    let initialized = client
        .request_with_timeout(
            STARTUP_TIMEOUT,
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "ajelix-code",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )
        .await?;
    let mut initialized = into_object(initialized, "initialize result")?;
    match initialized
        .remove("protocolVersion")
        .as_ref()
        .and_then(Value::as_str)
    {
        Some(PROTOCOL_VERSION) => {}
        _ => return Err(error("MCP server returned an unsupported protocol version")),
    }
    let server_info = initialized
        .remove("serverInfo")
        .filter(Value::is_object)
        .ok_or_else(|| error("MCP initialize result is missing serverInfo"))?;
    let capabilities = initialized
        .remove("capabilities")
        .filter(Value::is_object)
        .ok_or_else(|| error("MCP initialize result is missing capabilities"))?;

    client.notify("notifications/initialized").await?;

    let tools = client.request("tools/list", json!({})).await?;
    let tools = take_array(tools, "tools", "tools/list result")?;

    let resources = match client.request("resources/list", json!({})).await {
        Ok(result) => take_array(result, "resources", "resources/list result")?,
        Err(err) if err.is_method_not_found() => Vec::new(),
        Err(err) => return Err(err.into()),
    };
    let prompts = match client.request("prompts/list", json!({})).await {
        Ok(result) => take_array(result, "prompts", "prompts/list result")?,
        Err(err) if err.is_method_not_found() => Vec::new(),
        Err(err) => return Err(err.into()),
    };

    Ok(TestOutcome {
        server_info,
        capabilities,
        tools,
        resources,
        prompts,
        session_id: None,
    })
}

fn into_object(value: Value, context: &str) -> Result<Map<String, Value>> {
    match value {
        Value::Object(object) => Ok(object),
        _ => Err(error(format!("MCP {context} must be a JSON object"))),
    }
}

fn take_array(value: Value, field: &str, context: &str) -> Result<Vec<Value>> {
    let mut object = into_object(value, context)?;
    match object.remove(field) {
        Some(Value::Array(values)) => Ok(values),
        _ => Err(error(format!("MCP {context} is missing the {field} array"))),
    }
}

#[derive(Debug)]
enum RpcError {
    Transport(AppError),
    Server { code: i64, message: String },
}

impl RpcError {
    fn is_method_not_found(&self) -> bool {
        matches!(self, Self::Server { code: -32601, .. })
    }
}

impl From<RpcError> for AppError {
    fn from(value: RpcError) -> Self {
        match value {
            RpcError::Transport(err) => err,
            RpcError::Server { code, message } => {
                error(format!("MCP JSON-RPC error {code}: {message}"))
            }
        }
    }
}

fn transport_error(message: impl Into<String>) -> RpcError {
    RpcError::Transport(error(message))
}

type RpcResult<T> = std::result::Result<T, RpcError>;

struct McpClient {
    transport: Transport,
    next_id: u64,
}

enum Transport {
    Stdio(Box<StdioClient>),
    Http(Box<HttpClient>),
}

impl McpClient {
    async fn connect(manifest: &McpManifest, secrets: &dyn SecretStore) -> Result<Self> {
        let transport = match manifest.transport {
            McpTransport::Stdio => {
                Transport::Stdio(Box::new(StdioClient::spawn(manifest, secrets)?))
            }
            McpTransport::StreamableHttp => {
                Transport::Http(Box::new(HttpClient::new(manifest, secrets)?))
            }
        };
        Ok(Self {
            transport,
            next_id: 1,
        })
    }

    async fn request(&mut self, method: &str, params: Value) -> RpcResult<Value> {
        self.request_with_timeout(REQUEST_TIMEOUT, method, params)
            .await
    }

    async fn request_with_timeout(
        &mut self,
        request_timeout: Duration,
        method: &str,
        params: Value,
    ) -> RpcResult<Value> {
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| transport_error("MCP request ID space exhausted"))?;
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });

        timeout(request_timeout, async {
            match &mut self.transport {
                Transport::Stdio(client) => client.request(request, id).await,
                Transport::Http(client) => client.request(request, id).await,
            }
        })
        .await
        .map_err(|_| {
            transport_error(format!(
                "MCP request '{method}' timed out after {} seconds",
                request_timeout.as_secs()
            ))
        })?
    }

    async fn notify(&mut self, method: &str) -> RpcResult<()> {
        let notification = json!({
            "jsonrpc": "2.0",
            "method": method
        });
        timeout(REQUEST_TIMEOUT, async {
            match &mut self.transport {
                Transport::Stdio(client) => client.notify(&notification).await,
                Transport::Http(client) => client.notify(notification).await,
            }
        })
        .await
        .map_err(|_| transport_error("MCP initialized notification timed out"))?
    }

    fn session_id(&self) -> Option<String> {
        match &self.transport {
            Transport::Stdio(_) => None,
            Transport::Http(client) => client.session_id.clone(),
        }
    }

    async fn close(&mut self) -> Result<()> {
        if let Transport::Stdio(client) = &mut self.transport {
            client.stdin.take();
            let _ = client.child.start_kill();
            match timeout(SHUTDOWN_TIMEOUT, client.child.wait()).await {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    return Err(error(format!("cannot clean up MCP child process: {err}")))
                }
                Err(_) => return Err(error("MCP child process cleanup timed out")),
            }
        }
        Ok(())
    }
}

struct StdioClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    output_bytes: usize,
}

impl StdioClient {
    fn spawn(manifest: &McpManifest, secrets: &dyn SecretStore) -> Result<Self> {
        validate_stdio_manifest(manifest)?;
        let command_path = manifest.command.as_deref().unwrap_or_default();
        let mut environment = BTreeMap::new();
        for (name, reference) in &manifest.env {
            environment.insert(name.clone(), resolve(reference, secrets)?);
        }

        let mut command = build_stdio_command(command_path, &manifest.args);
        command
            .envs(&environment)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(cwd) = &manifest.cwd {
            command.current_dir(cwd);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            command.as_std_mut().creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command
            .spawn()
            .map_err(|err| error(format!("cannot start MCP stdio server: {err}")))?;
        drop(environment);
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| error("MCP stdio server stdin was not piped"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| error("MCP stdio server stdout was not piped"))?;
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            output_bytes: 0,
        })
    }

    async fn request(&mut self, request: Value, id: u64) -> RpcResult<Value> {
        self.write(&request).await?;
        loop {
            let line = read_bounded_line(&mut self.stdout, &mut self.output_bytes)
                .await?
                .ok_or_else(|| transport_error("MCP stdio server closed stdout"))?;
            if line.is_empty() {
                continue;
            }
            let message = serde_json::from_slice(&line)
                .map_err(|err| transport_error(format!("invalid MCP stdio JSON message: {err}")))?;
            if let Some(result) = match_response(message, id)? {
                return Ok(result);
            }
        }
    }

    async fn notify(&mut self, notification: &Value) -> RpcResult<()> {
        self.write(notification).await
    }

    async fn write(&mut self, message: &Value) -> RpcResult<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| transport_error("MCP stdio server stdin is closed"))?;
        let mut encoded = serde_json::to_vec(message)
            .map_err(|err| transport_error(format!("cannot encode MCP request: {err}")))?;
        if encoded.len() + 1 > MAX_LINE_BYTES {
            return Err(transport_error("MCP stdio request exceeds the line limit"));
        }
        encoded.push(b'\n');
        stdin
            .write_all(&encoded)
            .await
            .map_err(|err| transport_error(format!("cannot write MCP stdio request: {err}")))?;
        stdin
            .flush()
            .await
            .map_err(|err| transport_error(format!("cannot flush MCP stdio request: {err}")))
    }
}

impl Drop for StdioClient {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

/// Builds a `tokio::process::Command` for a stdio MCP server.
///
/// On Windows, `Command::new("npx")` fails with `ENOENT` because `npx` is a
/// `.cmd` batch shim (`npx.cmd`), not an `.exe`. When `program` resolves to a
/// `.cmd` / `.bat` script on `PATH` (or ends with `.cmd`/`.bat`), invoke it
/// through `cmd.exe /C` so every Node/npx/pnpm/yarn MCP server works out of
/// the box on Windows.
fn build_stdio_command(program: &str, args: &[String]) -> Command {
    #[cfg(windows)]
    {
        if let Some(script_path) = resolve_windows_batch_shim(program) {
            let mut cmd = Command::new("cmd.exe");
            cmd.arg("/C").arg(script_path).args(args);
            return cmd;
        }
    }
    let mut cmd = Command::new(program);
    cmd.args(args);
    cmd
}

#[cfg(windows)]
fn resolve_windows_batch_shim(program: &str) -> Option<std::path::PathBuf> {
    let lower = program.to_ascii_lowercase();
    if lower.ends_with(".cmd") || lower.ends_with(".bat") {
        return Some(std::path::PathBuf::from(program));
    }
    if lower.ends_with(".exe") {
        return None;
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        // Prefer a real .exe if present in the same directory.
        if dir.join(format!("{program}.exe")).is_file() {
            return None;
        }
        for ext in ["cmd", "bat"] {
            let candidate = dir.join(format!("{program}.{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

async fn read_bounded_line<R>(
    reader: &mut R,
    output_bytes: &mut usize,
) -> RpcResult<Option<Vec<u8>>>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = Vec::new();
    loop {
        let available = match timeout(READ_TIMEOUT, reader.fill_buf()).await {
            Ok(result) => result
                .map_err(|err| transport_error(format!("cannot read MCP stdio response: {err}")))?,
            Err(_) => return Err(transport_error("timed out reading MCP stdio response")),
        };
        if available.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Ok(Some(line))
            };
        }

        let consumed = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |position| position + 1);
        if line.len() + consumed > MAX_LINE_BYTES {
            return Err(transport_error("MCP stdio response exceeds the line limit"));
        }
        *output_bytes = output_bytes
            .checked_add(consumed)
            .ok_or_else(|| transport_error("MCP stdio output size overflow"))?;
        if *output_bytes > MAX_STDIO_OUTPUT_BYTES {
            return Err(transport_error(
                "MCP stdio server exceeded the output limit",
            ));
        }

        let has_newline = available[consumed - 1] == b'\n';
        line.extend_from_slice(&available[..consumed]);
        reader.consume(consumed);
        if has_newline {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(line));
        }
    }
}

struct HttpClient {
    client: reqwest::Client,
    url: reqwest::Url,
    headers: HeaderMap,
    session_id: Option<String>,
}

impl HttpClient {
    fn new(manifest: &McpManifest, secrets: &dyn SecretStore) -> Result<Self> {
        let url = validate_http_manifest(manifest)?;
        let mut headers = HeaderMap::new();
        for (name, reference) in &manifest.headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| error("invalid MCP HTTP header name"))?;
            if name == CONTENT_LENGTH || name == TRANSFER_ENCODING {
                return Err(error(
                    "MCP HTTP headers cannot override content framing headers",
                ));
            }
            let secret = resolve(reference, secrets)?;
            let value = HeaderValue::from_bytes(secret.as_bytes())
                .map_err(|_| error("invalid resolved MCP HTTP header value"))?;
            headers.insert(name, value);
        }
        let client = reqwest::Client::builder()
            .connect_timeout(STARTUP_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| error(format!("cannot create MCP HTTP client: {err}")))?;
        Ok(Self {
            client,
            url,
            headers,
            session_id: None,
        })
    }

    async fn request(&mut self, request: Value, id: u64) -> RpcResult<Value> {
        let response = self.send(request).await?;
        self.capture_session(&response)?;
        ensure_success(&response)?;
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .ok_or_else(|| transport_error("MCP HTTP response is missing Content-Type"))?
            .to_str()
            .map_err(|_| transport_error("invalid MCP HTTP Content-Type"))?
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();

        if content_type == "application/json" || content_type.ends_with("+json") {
            let body = read_bounded_body(response).await?;
            let message = serde_json::from_slice(&body)
                .map_err(|err| transport_error(format!("invalid MCP HTTP JSON response: {err}")))?;
            return match_response(message, id)?.ok_or_else(|| {
                transport_error("MCP HTTP JSON response did not match the request ID")
            });
        }
        if content_type == "text/event-stream" {
            return read_sse_response(response, id).await;
        }
        Err(transport_error(format!(
            "unsupported MCP HTTP response Content-Type: {content_type}"
        )))
    }

    async fn notify(&mut self, notification: Value) -> RpcResult<()> {
        let response = self.send(notification).await?;
        self.capture_session(&response)?;
        ensure_success(&response)?;
        Ok(())
    }

    async fn send(&mut self, message: Value) -> RpcResult<Response> {
        let body = serde_json::to_vec(&message)
            .map_err(|err| transport_error(format!("cannot encode MCP HTTP request: {err}")))?;
        if body.len() > MAX_LINE_BYTES {
            return Err(transport_error("MCP HTTP request exceeds the size limit"));
        }
        let mut headers = self.headers.clone();
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            MCP_PROTOCOL_VERSION,
            HeaderValue::from_static(PROTOCOL_VERSION),
        );
        if let Some(session_id) = &self.session_id {
            let value = HeaderValue::from_bytes(session_id.as_bytes())
                .map_err(|_| transport_error("invalid MCP session ID"))?;
            headers.insert(MCP_SESSION_ID, value);
        }
        self.client
            .post(self.url.clone())
            .headers(headers)
            .body(body)
            .send()
            .await
            .map_err(|err| transport_error(format!("MCP HTTP request failed: {err}")))
    }

    fn capture_session(&mut self, response: &Response) -> RpcResult<()> {
        if let Some(value) = response.headers().get(MCP_SESSION_ID) {
            let session_id = value
                .to_str()
                .map_err(|_| transport_error("MCP server returned an invalid session ID"))?;
            if session_id.is_empty() {
                return Err(transport_error("MCP server returned an empty session ID"));
            }
            self.session_id = Some(session_id.to_owned());
        }
        Ok(())
    }
}

fn ensure_success(response: &Response) -> RpcResult<()> {
    if response.status().is_success() {
        check_content_length(response)?;
        return Ok(());
    }
    let status = response.status();
    Err(transport_error(format!(
        "MCP HTTP request failed with status {} ({})",
        status.as_u16(),
        status.canonical_reason().unwrap_or("unknown status")
    )))
}

fn check_content_length(response: &Response) -> RpcResult<()> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_HTTP_BODY_BYTES as u64)
    {
        return Err(transport_error(
            "MCP HTTP response Content-Length exceeds the size limit",
        ));
    }
    Ok(())
}

async fn read_bounded_body(mut response: Response) -> RpcResult<Vec<u8>> {
    check_content_length(&response)?;
    let mut body = Vec::new();
    loop {
        let chunk = match timeout(READ_TIMEOUT, response.chunk()).await {
            Ok(Ok(Some(chunk))) => Some(chunk),
            Ok(Ok(None)) => None,
            Ok(Err(err)) => {
                return Err(transport_error(format!(
                    "cannot read MCP HTTP response: {err}"
                )))
            }
            Err(_) => return Err(transport_error("timed out reading MCP HTTP response")),
        };
        match chunk {
            Some(chunk) => append_bounded(&mut body, &chunk)?,
            None => break,
        }
    }
    Ok(body)
}

fn append_bounded(body: &mut Vec<u8>, chunk: &[u8]) -> RpcResult<()> {
    let new_length = body
        .len()
        .checked_add(chunk.len())
        .ok_or_else(|| transport_error("MCP HTTP response size overflow"))?;
    if new_length > MAX_HTTP_BODY_BYTES {
        return Err(transport_error("MCP HTTP response exceeds the size limit"));
    }
    body.extend_from_slice(chunk);
    Ok(())
}

async fn read_sse_response(mut response: Response, request_id: u64) -> RpcResult<Value> {
    check_content_length(&response)?;
    let mut decoder = SseDecoder::new();
    let mut received = 0usize;
    loop {
        let chunk = match timeout(READ_TIMEOUT, response.chunk()).await {
            Ok(Ok(Some(chunk))) => Some(chunk),
            Ok(Ok(None)) => None,
            Ok(Err(err)) => {
                return Err(transport_error(format!(
                    "cannot read MCP HTTP response: {err}"
                )))
            }
            Err(_) => return Err(transport_error("timed out reading MCP HTTP response")),
        };
        let Some(chunk) = chunk else {
            break;
        };
        received = received
            .checked_add(chunk.len())
            .ok_or_else(|| transport_error("MCP HTTP response size overflow"))?;
        if received > MAX_HTTP_BODY_BYTES {
            return Err(transport_error("MCP SSE response exceeds the size limit"));
        }
        for message in decoder.push(&chunk)? {
            if let Some(result) = match_response(message, request_id)? {
                return Ok(result);
            }
        }
    }
    for message in decoder.finish()? {
        if let Some(result) = match_response(message, request_id)? {
            return Ok(result);
        }
    }
    Err(transport_error(
        "MCP SSE stream ended without a matching response",
    ))
}

fn match_response(message: Value, request_id: u64) -> RpcResult<Option<Value>> {
    let object = match message {
        Value::Object(object) => object,
        _ => return Err(transport_error("MCP JSON-RPC message must be an object")),
    };
    match object.get("id") {
        None | Some(Value::Null) => return Ok(None),
        Some(id) if id.as_u64() == Some(request_id) => {}
        Some(_) => return Ok(None),
    }
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(transport_error(
            "MCP response has an unsupported JSON-RPC version",
        ));
    }
    if let Some(err) = object.get("error") {
        let err = err
            .as_object()
            .ok_or_else(|| transport_error("MCP JSON-RPC error must be an object"))?;
        let code = err
            .get("code")
            .and_then(Value::as_i64)
            .ok_or_else(|| transport_error("MCP JSON-RPC error is missing its code"))?;
        let message = err
            .get("message")
            .and_then(Value::as_str)
            .ok_or_else(|| transport_error("MCP JSON-RPC error is missing its message"))?;
        return Err(RpcError::Server {
            code,
            message: message.to_owned(),
        });
    }
    object
        .get("result")
        .cloned()
        .map(Some)
        .ok_or_else(|| transport_error("MCP JSON-RPC response is missing its result"))
}

struct SseDecoder {
    line: Vec<u8>,
    data: Vec<u8>,
    has_data: bool,
    skip_lf: bool,
}

impl SseDecoder {
    fn new() -> Self {
        Self {
            line: Vec::new(),
            data: Vec::new(),
            has_data: false,
            skip_lf: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) -> RpcResult<Vec<Value>> {
        let mut messages = Vec::new();
        for byte in chunk {
            if self.skip_lf {
                self.skip_lf = false;
                if *byte == b'\n' {
                    continue;
                }
            }
            match *byte {
                b'\n' => {
                    if let Some(message) = self.finish_line()? {
                        messages.push(message);
                    }
                }
                b'\r' => {
                    self.skip_lf = true;
                    if let Some(message) = self.finish_line()? {
                        messages.push(message);
                    }
                }
                byte => {
                    if self.line.len() == MAX_LINE_BYTES {
                        return Err(transport_error("MCP SSE line exceeds the size limit"));
                    }
                    self.line.push(byte);
                }
            }
        }
        Ok(messages)
    }

    fn finish(mut self) -> RpcResult<Vec<Value>> {
        let mut messages = Vec::new();
        if !self.line.is_empty() {
            if let Some(message) = self.finish_line()? {
                messages.push(message);
            }
        }
        if self.has_data {
            if let Some(message) = self.dispatch()? {
                messages.push(message);
            }
        }
        Ok(messages)
    }

    fn finish_line(&mut self) -> RpcResult<Option<Value>> {
        if self.line.is_empty() {
            return self.dispatch();
        }
        if self.line[0] == b':' {
            self.line.clear();
            return Ok(None);
        }
        let separator = self.line.iter().position(|byte| *byte == b':');
        let (field, mut value) = match separator {
            Some(position) => (&self.line[..position], &self.line[position + 1..]),
            None => (&self.line[..], &self.line[0..0]),
        };
        if value.first() == Some(&b' ') {
            value = &value[1..];
        }
        if field == b"data" {
            if self.has_data {
                self.data.push(b'\n');
            }
            if self.data.len() + value.len() > MAX_HTTP_BODY_BYTES {
                return Err(transport_error("MCP SSE event exceeds the size limit"));
            }
            self.data.extend_from_slice(value);
            self.has_data = true;
        }
        self.line.clear();
        Ok(None)
    }

    fn dispatch(&mut self) -> RpcResult<Option<Value>> {
        if !self.has_data {
            return Ok(None);
        }
        let data = std::mem::take(&mut self.data);
        self.has_data = false;
        let message = serde_json::from_slice(&data)
            .map_err(|err| transport_error(format!("invalid MCP SSE JSON data: {err}")))?;
        Ok(Some(message))
    }
}

fn validate_stdio_manifest(manifest: &McpManifest) -> Result<()> {
    if manifest
        .command
        .as_deref()
        .is_none_or(|command| command.trim().is_empty())
    {
        return Err(error("MCP stdio transport requires a command"));
    }
    if manifest.url.is_some() || !manifest.headers.is_empty() {
        return Err(error(
            "MCP stdio transport cannot specify a URL or HTTP headers",
        ));
    }
    if manifest.cwd.as_deref().is_some_and(|cwd| cwd.is_empty()) {
        return Err(error("MCP stdio working directory cannot be empty"));
    }
    for name in manifest.env.keys() {
        if name.is_empty() || name.contains('=') || name.contains('\0') {
            return Err(error("invalid MCP stdio environment variable name"));
        }
    }
    Ok(())
}

fn validate_http_manifest(manifest: &McpManifest) -> Result<reqwest::Url> {
    let raw_url = manifest
        .url
        .as_deref()
        .filter(|url| !url.trim().is_empty())
        .ok_or_else(|| error("MCP streamable HTTP transport requires a URL"))?;
    if manifest.command.is_some()
        || !manifest.args.is_empty()
        || !manifest.env.is_empty()
        || manifest.cwd.is_some()
    {
        return Err(error(
            "MCP streamable HTTP transport cannot specify stdio command fields",
        ));
    }
    let url = reqwest::Url::parse(raw_url)
        .map_err(|err| error(format!("invalid MCP streamable HTTP URL: {err}")))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(error("MCP streamable HTTP URL must use HTTP or HTTPS"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(error(
            "MCP URL cannot contain credentials; use secretRef headers",
        ));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_decoder_handles_split_multiline_events_and_comments() {
        let mut decoder = SseDecoder::new();
        assert!(decoder
            .push(b": keepalive\r\nevent: message\r\ndata: {\"jsonrpc\":")
            .unwrap()
            .is_empty());
        let messages = decoder
            .push(b"\"2.0\",\r\ndata: \"id\":7,\"result\":{\"ok\":true}}\r\n\r\n")
            .unwrap();
        assert_eq!(messages.len(), 1);
        let result = match_response(messages.into_iter().next().unwrap(), 7)
            .unwrap()
            .unwrap();
        assert_eq!(result, json!({"ok": true}));
    }

    #[test]
    fn sse_decoder_tolerates_notifications_and_finishes_final_event() {
        let mut decoder = SseDecoder::new();
        let messages = decoder
            .push(b"data: {\"jsonrpc\":\"2.0\",\"method\":\"notice\"}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":[]}")
            .unwrap();
        assert_eq!(messages.len(), 1);
        assert!(match_response(messages[0].clone(), 2).unwrap().is_none());
        let messages = decoder.finish().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(
            match_response(messages[0].clone(), 2).unwrap().unwrap(),
            json!([])
        );
    }

    #[test]
    fn response_matching_ignores_other_ids_and_preserves_server_errors() {
        assert!(
            match_response(json!({"jsonrpc":"2.0", "id":9, "result":{}}), 3)
                .unwrap()
                .is_none()
        );
        assert!(match_response(
            json!({"jsonrpc":"2.0", "method":"notifications/message", "params":{}}),
            3
        )
        .unwrap()
        .is_none());

        let err = match_response(
            json!({"jsonrpc":"2.0", "id":3, "error":{"code":-32601,"message":"missing"}}),
            3,
        )
        .unwrap_err();
        assert!(err.is_method_not_found());
        assert!(AppError::from(err).to_string().contains("missing"));
    }

    #[test]
    fn response_matching_rejects_malformed_matching_responses() {
        let err = match_response(json!({"jsonrpc":"2.0", "id":1}), 1).unwrap_err();
        assert!(AppError::from(err)
            .to_string()
            .contains("missing its result"));
        assert!(match_response(json!({"jsonrpc":"1.0", "id":1, "result":{}}), 1).is_err());
    }
}
