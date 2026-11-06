use ajelix_desktop_lib::mcp::McpService;
use ajelix_desktop_lib::models::{McpManifest, McpTransport};
use ajelix_desktop_lib::secrets::KeyringSecrets;
use std::fs;
use std::sync::Arc;

#[tokio::test]
async fn stdio_server_discovers_and_invokes_echo_tool() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("mcp_server.py");
    fs::write(
        &script,
        r#"import json, sys

def send(message):
    sys.stdout.write(json.dumps(message, separators=(',', ':')) + '\n')
    sys.stdout.flush()

for line in sys.stdin:
    try:
        request = json.loads(line)
    except Exception:
        continue
    method = request.get('method')
    if method == 'initialize':
        send({"jsonrpc":"2.0","id":request.get('id'),"result":{
            "protocolVersion":"2025-03-26",
            "capabilities":{"tools":{}},
            "serverInfo":{"name":"test-mcp","version":"1.0"}
        }})
    elif method == 'tools/list':
        send({"jsonrpc":"2.0","id":request.get('id'),"result":{"tools":[{
            "name":"echo","description":"Echo text",
            "inputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}
        }]}})
    elif method == 'resources/list':
        send({"jsonrpc":"2.0","id":request.get('id'),"result":{"resources":[]}})
    elif method == 'prompts/list':
        send({"jsonrpc":"2.0","id":request.get('id'),"result":{"prompts":[]}})
    elif method == 'tools/call':
        args = request.get('params', {}).get('arguments', {})
        send({"jsonrpc":"2.0","id":request.get('id'),"result":{
            "content":[{"type":"text","text":args.get('text','')}]
        }})
"#,
    )
    .unwrap();
    let service = McpService::new(Arc::new(KeyringSecrets));
    let manifest = McpManifest {
        id: "smoke".into(),
        name: "Smoke".into(),
        transport: McpTransport::Stdio,
        command: Some("python".into()),
        args: vec![script.to_string_lossy().into_owned()],
        env: Default::default(),
        cwd: None,
        url: None,
        headers: Default::default(),
        created_at: String::new(),
        updated_at: String::new(),
        extra: Default::default(),
    };
    let discovered = service.test(&manifest).await.expect("MCP discovery");
    assert_eq!(discovered.tools.len(), 1);
    assert_eq!(discovered.tools[0]["name"], "echo");

    let result = service
        .call_tool(&manifest, "echo", serde_json::json!({"text": "wired"}))
        .await
        .expect("MCP tool call");
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    assert_eq!(text, "wired");
}
