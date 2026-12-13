//! Isolated native workspace-app previews.
//!
//! The preview window has no Tauri capabilities. Its custom protocol resolves
//! every request through FileTree, so URL paths receive the same traversal
//! and symlink confinement checks as the rest of the desktop host.

use crate::error::{error, Result};
use crate::state::AppState;
use crate::workspace::FileTree;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tauri::http::{Method, Request, Response, StatusCode, Uri};
use tauri::webview::{Url, WebviewBuilder};
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, State, WebviewUrl};

pub const SCHEME: &str = "workspace-preview";
const CSP: &str = concat!(
    "sandbox allow-scripts allow-same-origin allow-forms allow-modals allow-popups allow-downloads; ",
    "default-src 'self' data: blob: http: https: ws: wss:; ",
    "script-src 'self' 'unsafe-inline' 'unsafe-eval' data: blob: http: https:; ",
    "style-src 'self' 'unsafe-inline' data: blob: http: https:; ",
    "img-src 'self' data: blob: http: https:; ",
    "font-src 'self' data: blob: http: https:; ",
    "connect-src 'self' data: blob: http: https: ws: wss:; ",
    "media-src 'self' data: blob: http: https:; ",
    "worker-src 'self' data: blob:; object-src 'none'"
);

fn response(status: StatusCode, content_type: &str, body: Vec<u8>) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header("Content-Type", content_type)
        .header("Content-Length", body.len())
        .header("Cache-Control", "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .header("Content-Security-Policy", CSP)
        .body(body)
        .expect("static workspace preview response headers are valid")
}

fn failure(status: StatusCode, message: &str) -> Response<Vec<u8>> {
    response(
        status,
        "text/plain; charset=utf-8",
        message.as_bytes().to_vec(),
    )
}

fn content_type(path: &str) -> &'static str {
    let extension = path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "pdf" => "application/pdf",
        "xml" => "application/xml; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn decode_segment(segment: &str) -> Result<String> {
    percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .map(|value| value.into_owned())
        .map_err(|_| error("workspace preview URL is not valid UTF-8"))
}

fn request_path(uri: &Uri) -> Result<(String, String)> {
    let mut segments = uri.path().split('/').filter(|segment| !segment.is_empty());
    let project_id = segments
        .next()
        .map(decode_segment)
        .transpose()?
        .ok_or_else(|| error("workspace preview URL is missing a project"))?;
    let mut relative = segments
        .map(decode_segment)
        .collect::<Result<Vec<_>>>()?
        .join("/");
    if relative.is_empty() || uri.path().ends_with('/') {
        relative.push_str("index.html");
    }
    if relative.is_empty() {
        return Err(error("workspace preview URL is missing an HTML file"));
    }
    Ok((project_id, relative))
}

pub fn serve(workspace: &FileTree, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() != Method::GET && request.method() != Method::HEAD {
        return failure(
            StatusCode::METHOD_NOT_ALLOWED,
            "Only GET and HEAD are allowed",
        );
    }
    let (project_id, relative) = match request_path(request.uri()) {
        Ok(path) => path,
        Err(_) => return failure(StatusCode::BAD_REQUEST, "Invalid workspace preview URL"),
    };
    match workspace.read_bytes(&project_id, &relative) {
        Ok(bytes) => {
            let length = bytes.len();
            let body = if request.method() == Method::HEAD {
                Vec::new()
            } else {
                bytes
            };
            let mut result = response(StatusCode::OK, content_type(&relative), body);
            result.headers_mut().insert("Content-Length", length.into());
            result
        }
        Err(_) => failure(StatusCode::NOT_FOUND, "Workspace asset not found"),
    }
}

fn preview_url(project_id: &str, relative: &str) -> Result<Url> {
    let mut url = Url::parse(&format!("{SCHEME}://localhost/"))
        .map_err(|e| error(format!("failed to construct workspace preview URL: {e}")))?;
    url.path_segments_mut()
        .map_err(|_| error("workspace preview URL cannot contain path segments"))?
        .push(project_id);
    for segment in relative.split('/').filter(|segment| !segment.is_empty()) {
        url.path_segments_mut()
            .map_err(|_| error("workspace preview URL cannot contain path segments"))?
            .push(segment);
    }
    Ok(url)
}

fn preview_label(project_id: &str) -> String {
    let digest = Sha256::digest(project_id.as_bytes());
    let suffix = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("preview-{suffix}")
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn preview_bounds(
    rect: PreviewRect,
) -> std::result::Result<(LogicalPosition<f64>, LogicalSize<f64>), String> {
    if ![rect.x, rect.y, rect.width, rect.height]
        .into_iter()
        .all(f64::is_finite)
        || rect.x < 0.0
        || rect.y < 0.0
        || rect.width < 1.0
        || rect.height < 1.0
    {
        return Err("native preview bounds are invalid".to_owned());
    }
    Ok((
        LogicalPosition::new(rect.x, rect.y),
        LogicalSize::new(rect.width, rect.height),
    ))
}

#[tauri::command]
pub async fn open_workspace_preview(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    project_id: String,
    path: String,
    rect: PreviewRect,
) -> std::result::Result<(), String> {
    let resolved = state
        .workspace
        .resolve(&project_id, &path)
        .map_err(|e| e.to_string())?;
    if !resolved.is_file() {
        return Err("workspace preview entry is not a file".to_owned());
    }
    if !matches!(
        resolved.extension().and_then(|value| value.to_str()),
        Some("html" | "htm")
    ) {
        return Err("native app preview requires an HTML entry file".to_owned());
    }
    let url = preview_url(&project_id, &path).map_err(|e| e.to_string())?;
    let label = preview_label(&project_id);
    let (position, size) = preview_bounds(rect)?;
    if let Some(webview) = app.get_webview(&label) {
        // Re-opening a file must RE-FETCH it. `navigate` does not.
        //
        // Reported as "index.html looks unstyled in the preview". The file had
        // its CSS inlined in a <style>; the webview was still showing an older
        // document that linked a stylesheet instead. Two separate reasons:
        //
        //  1. `navigate` to the URL already displayed is a no-op.
        //  2. Even for a different URL, `navigate` left the previous document
        //     in place on this custom protocol — the target kept reporting the
        //     OLD path, so switching a.html -> index.html still showed a.html.
        //
        // Comparing PATHS only: the engine reports the loaded URL as
        // `http://workspace-preview.localhost/<project>/<file>`, having
        // rewritten the custom scheme, so scheme/host comparisons never match.
        // `Webview::reload` is the primitive that re-requests; an eval'd
        // `location.reload()` did not.
        let showing_target = webview
            .url()
            .map(|current| current.path() == url.path())
            .unwrap_or(false);
        if showing_target {
            webview.reload().map_err(|e| e.to_string())?;
        } else {
            webview.navigate(url).map_err(|e| e.to_string())?;
        }
        webview.set_position(position).map_err(|e| e.to_string())?;
        webview.set_size(size).map_err(|e| e.to_string())?;
        webview.show().map_err(|e| e.to_string())?;
        return Ok(());
    }
    let window = app
        .get_window("main")
        .ok_or_else(|| "main application window is unavailable".to_owned())?;
    window
        .add_child(
            WebviewBuilder::new(label, WebviewUrl::CustomProtocol(url)),
            position,
            size,
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn set_workspace_preview_bounds(
    app: AppHandle,
    project_id: String,
    rect: PreviewRect,
) -> std::result::Result<(), String> {
    let label = preview_label(&project_id);
    let Some(webview) = app.get_webview(&label) else {
        return Ok(());
    };
    let (position, size) = preview_bounds(rect)?;
    webview.set_position(position).map_err(|e| e.to_string())?;
    webview.set_size(size).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn hide_workspace_preview(
    app: AppHandle,
    project_id: String,
) -> std::result::Result<(), String> {
    let label = preview_label(&project_id);
    if let Some(webview) = app.get_webview(&label) {
        webview.hide().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Project;
    use crate::storage::Storage;
    use std::fs;
    use tempfile::TempDir;

    struct Fixture {
        _temp: TempDir,
        workspace: FileTree,
    }

    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        fs::create_dir_all(root.join("dist/assets")).unwrap();
        let storage = Arc::new(Storage::new(temp.path().join("app-data")).unwrap());
        storage
            .save_project(&Project {
                id: "project".to_owned(),
                name: "Project".to_owned(),
                path: root.to_string_lossy().into_owned(),
                created_at: "now".to_owned(),
                updated_at: "now".to_owned(),
                extra: Default::default(),
            })
            .unwrap();
        fs::write(
            root.join("dist/index.html"),
            "<script src=\"./assets/app.js\"></script>",
        )
        .unwrap();
        fs::write(
            root.join("dist/assets/app.js"),
            "window.previewReady = true",
        )
        .unwrap();
        fs::write(root.join("outside.txt"), "not part of the workspace").unwrap();
        Fixture {
            _temp: temp,
            workspace: FileTree::new(storage),
        }
    }

    fn get(uri: &str) -> Request<Vec<u8>> {
        Request::builder().uri(uri).body(Vec::new()).unwrap()
    }

    #[test]
    fn serves_entry_and_relative_assets_with_isolated_csp() {
        let fixture = fixture();
        let html = serve(
            &fixture.workspace,
            &get("workspace-preview://localhost/project/dist/index.html"),
        );
        assert_eq!(html.status(), StatusCode::OK);
        assert_eq!(html.headers()["Content-Type"], "text/html; charset=utf-8");
        assert!(html.headers()["Content-Security-Policy"]
            .to_str()
            .unwrap()
            .contains("script-src 'self' 'unsafe-inline'"));
        assert_eq!(html.body(), b"<script src=\"./assets/app.js\"></script>");

        let script = serve(
            &fixture.workspace,
            &get("workspace-preview://localhost/project/dist/assets/app.js"),
        );
        assert_eq!(script.status(), StatusCode::OK);
        assert_eq!(
            script.headers()["Content-Type"],
            "text/javascript; charset=utf-8"
        );
        assert_eq!(script.body(), b"window.previewReady = true");
    }

    #[test]
    fn rejects_traversal_and_unknown_projects() {
        let fixture = fixture();
        for uri in [
            "workspace-preview://localhost/project/%2E%2E/outside.txt",
            "workspace-preview://localhost/missing/dist/index.html",
        ] {
            assert_ne!(
                serve(&fixture.workspace, &get(uri)).status(),
                StatusCode::OK
            );
        }
    }

    #[test]
    fn head_has_no_body_and_writes_are_rejected() {
        let fixture = fixture();
        let head = Request::builder()
            .method(Method::HEAD)
            .uri("workspace-preview://localhost/project/dist/index.html")
            .body(Vec::new())
            .unwrap();
        let result = serve(&fixture.workspace, &head);
        assert_eq!(result.status(), StatusCode::OK);
        assert!(result.body().is_empty());
        assert_eq!(
            result.headers()["Content-Length"],
            "<script src=\"./assets/app.js\"></script>"
                .len()
                .to_string()
                .as_str()
        );

        let post = Request::builder()
            .method(Method::POST)
            .uri("workspace-preview://localhost/project/dist/index.html")
            .body(Vec::new())
            .unwrap();
        assert_eq!(
            serve(&fixture.workspace, &post).status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
    }

    #[test]
    fn rejects_invalid_child_bounds() {
        for rect in [
            PreviewRect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 500.0,
            },
            PreviewRect {
                x: -1.0,
                y: 0.0,
                width: 600.0,
                height: 500.0,
            },
            PreviewRect {
                x: 0.0,
                y: 0.0,
                width: f64::NAN,
                height: 500.0,
            },
        ] {
            assert!(preview_bounds(rect).is_err());
        }
    }

    #[test]
    fn preview_url_preserves_real_relative_asset_paths() {
        let url = preview_url("project", "dist/index.html").unwrap();
        assert_eq!(
            url.as_str(),
            "workspace-preview://localhost/project/dist/index.html"
        );
        assert_eq!(
            url.join("./assets/app.js").unwrap().as_str(),
            "workspace-preview://localhost/project/dist/assets/app.js"
        );
    }
}
