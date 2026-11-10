//! Content-addressed chat image storage and model-time hydration.

use crate::error::{error, Result};
use crate::workspace::Workspace;
use ajelix_agent::message::{AgentContent, AgentContentPart};
use base64::Engine as _;
use sha2::{Digest, Sha256};

pub const MAX_IMAGES_PER_MESSAGE: usize = 10;
pub const MAX_IMAGE_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_MESSAGE_IMAGE_BYTES: usize = 24 * 1024 * 1024;
const REFERENCE_SCHEME: &str = "ajelix-attachment://";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredImage {
    pub url: String,
    pub storage_path: String,
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

pub fn normalize_media_type(value: &str) -> String {
    value
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn extension(media_type: &str) -> &'static str {
    match media_type {
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "jpg",
    }
}

pub fn admit_image(media_type: &str, bytes: usize, aggregate: usize) -> Result<()> {
    if !matches!(
        media_type,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    ) {
        return Err(error(format!(
            "UNSUPPORTED_IMAGE_TYPE: {media_type} is not an accepted raster image type"
        )));
    }
    if bytes > MAX_IMAGE_BYTES {
        return Err(error(format!(
            "IMAGE_TOO_LARGE: one image may not exceed 12 MB"
        )));
    }
    if aggregate > MAX_MESSAGE_IMAGE_BYTES {
        return Err(error(
            "IMAGES_TOO_LARGE: images in one message may not exceed 24 MB",
        ));
    }
    Ok(())
}

pub fn store_image(
    workspace: &Workspace,
    project_id: &str,
    media_type: &str,
    bytes: &[u8],
) -> Result<StoredImage> {
    let media_type = normalize_media_type(media_type);
    admit_image(&media_type, bytes.len(), bytes.len())?;
    let digest = hex_encode(&Sha256::digest(bytes));
    let storage_path = format!("chat-attachments/{digest}.{}", extension(&media_type));
    workspace.write_bytes(project_id, &storage_path, bytes)?;
    let url = format!("{REFERENCE_SCHEME}{project_id}/{storage_path}?mt={media_type}");
    Ok(StoredImage { url, storage_path })
}

/// Replace inline base64 parts with resolvable references. The live message is
/// never mutated; this projection is used only when persisting a chat row.
pub fn reference_images(
    workspace: &Workspace,
    project_id: &str,
    content: AgentContent,
) -> AgentContent {
    let AgentContent::Parts(parts) = content else {
        return content;
    };
    AgentContent::Parts(
        parts
            .into_iter()
            .map(|part| {
                let AgentContentPart::ImageUrl { image_url } = &part else {
                    return part;
                };
                let Some(encoded) = image_url.url.strip_prefix("data:") else {
                    return part;
                };
                let Some((media_type, payload)) = encoded.split_once(";base64,") else {
                    return part;
                };
                let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(payload) else {
                    return part;
                };
                match store_image(workspace, project_id, media_type, &bytes) {
                    Ok(stored) => AgentContentPart::image_url(stored.url, image_url.detail.clone()),
                    Err(_) => part,
                }
            })
            .collect(),
    )
}

fn hydrate_url(
    workspace: &Workspace,
    project_id: &str,
    url: &str,
    detail: Option<String>,
) -> Option<AgentContentPart> {
    let path = url.strip_prefix(REFERENCE_SCHEME)?.split('?').next()?;
    let (owner, storage_path) = path.split_once('/')?;
    if owner != project_id {
        return Some(AgentContentPart::text(format!(
            "Image unavailable: attachment belongs to another project"
        )));
    }
    let media_type = url
        .split_once("?mt=")
        .map(|(_, media)| media)
        .unwrap_or("image/jpeg");
    match workspace.read_bytes(project_id, storage_path) {
        Ok(bytes) => Some(AgentContentPart::image_base64(
            &base64::engine::general_purpose::STANDARD.encode(bytes),
            media_type,
            detail,
        )),
        Err(_) => Some(AgentContentPart::text(format!(
            "Image unavailable: {storage_path}"
        ))),
    }
}

/// Hydrate references back to byte-identical inline images for the model.
pub fn hydrate_images(
    workspace: &Workspace,
    project_id: &str,
    content: AgentContent,
) -> AgentContent {
    let AgentContent::Parts(parts) = content else {
        return content;
    };
    AgentContent::Parts(
        parts
            .into_iter()
            .map(|part| {
                let AgentContentPart::ImageUrl { image_url } = &part else {
                    return part;
                };
                if image_url.url.starts_with(REFERENCE_SCHEME) {
                    if let Some(hydrated) = hydrate_url(
                        workspace,
                        project_id,
                        &image_url.url,
                        image_url.detail.clone(),
                    ) {
                        return hydrated;
                    }
                }
                part
            })
            .collect(),
    )
}

/// Browser URL for a stored reference, preserving project scoping.
pub fn browser_url(reference: &str) -> Option<String> {
    let path = reference
        .strip_prefix(REFERENCE_SCHEME)?
        .split('?')
        .next()?;
    let (project_id, storage_path) = path.split_once('/')?;
    Some(format!(
        "/api/storage/download?path={storage_path}&scope=project:{project_id}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Project;
    use crate::storage::Storage;
    use std::sync::Arc;

    fn fixture() -> (tempfile::TempDir, Workspace, String) {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(Storage::new(temp.path().join("app-data")).unwrap());
        let now = chrono::Utc::now().to_rfc3339();
        let project = Project {
            id: "project".into(),
            name: "Project".into(),
            path: temp.path().display().to_string(),
            created_at: now.clone(),
            updated_at: now,
            extra: Default::default(),
        };
        storage.save_project(&project).unwrap();
        let workspace = Workspace::new(storage);
        (temp, workspace, project.id)
    }

    #[test]
    fn identical_images_dedupe_and_hydrate_byte_identically() {
        let (_temp, workspace, project) = fixture();
        let bytes = vec![7_u8; 5000];
        let first = store_image(&workspace, &project, "image/png", &bytes).unwrap();
        let second = store_image(&workspace, &project, "image/png", &bytes).unwrap();
        assert_eq!(first, second);
        let part = hydrate_url(&workspace, &project, &first.url, None).unwrap();
        let AgentContentPart::ImageUrl { image_url } = part else {
            panic!("expected hydrated image")
        };
        assert_eq!(
            image_url.url,
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )
        );
    }

    #[test]
    fn persisted_reference_hydrates_without_mutating_live_parts() {
        let (_temp, workspace, project) = fixture();
        let payload = base64::engine::general_purpose::STANDARD.encode(vec![9_u8; 2500]);
        let original = AgentContent::Parts(vec![
            AgentContentPart::text("look"),
            AgentContentPart::image_base64(&payload, "image/png", None),
        ]);
        let projected = reference_images(&workspace, &project, original.clone());
        assert!(matches!(original, AgentContent::Parts(_)));
        let AgentContent::Parts(projected_parts) = projected else {
            panic!("expected parts")
        };
        let AgentContentPart::ImageUrl { image_url } = &projected_parts[1] else {
            panic!("expected image reference")
        };
        assert!(image_url.url.starts_with(REFERENCE_SCHEME));
        assert!(!image_url.url.starts_with("data:"));
        let hydrated = hydrate_images(&workspace, &project, AgentContent::Parts(projected_parts));
        let AgentContent::Parts(hydrated_parts) = hydrated else {
            panic!("expected hydrated parts")
        };
        let AgentContentPart::ImageUrl { image_url } = &hydrated_parts[1] else {
            panic!("expected hydrated image")
        };
        assert_eq!(image_url.url, format!("data:image/png;base64,{payload}"));
        assert_eq!(browser_url(&image_url.url), None);
    }

    #[test]
    fn browser_url_preserves_project_scope() {
        let url = format!("{REFERENCE_SCHEME}project/chat-attachments/a.png?mt=image/png");
        assert_eq!(
            browser_url(&url).as_deref(),
            Some("/api/storage/download?path=chat-attachments/a.png&scope=project:project")
        );
    }

    #[test]
    fn unreadable_reference_degrades_to_text() {
        let (_temp, workspace, project) = fixture();
        let url = format!("{REFERENCE_SCHEME}{project}/chat-attachments/missing.png?mt=image/png");
        let part = hydrate_url(&workspace, &project, &url, None).unwrap();
        let AgentContentPart::Text { text } = part else {
            panic!("expected text fallback")
        };
        assert!(text.contains("unavailable"));
    }

    #[test]
    fn admission_rejects_bad_types_and_oversize_batches() {
        assert!(admit_image("image/svg+xml", 10, 10).is_err());
        assert!(admit_image("image/png", MAX_IMAGE_BYTES + 1, MAX_IMAGE_BYTES + 1).is_err());
        assert!(admit_image(
            "image/png",
            MAX_MESSAGE_IMAGE_BYTES + 1,
            MAX_MESSAGE_IMAGE_BYTES + 1
        )
        .is_err());
        assert!(admit_image("image/png", 100, 100).is_ok());
    }
}
