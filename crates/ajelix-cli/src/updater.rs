use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

pub enum UpdateOutcome {
    AlreadyUpToDate(String),
    Updated { from: String, to: String, path: PathBuf },
}

/// Best-effort cleanup of `<current_exe>.old` left behind by a previous
/// in-place Windows self-update.
pub fn cleanup_old_binary() {
    if let Ok(exe) = std::env::current_exe() {
        let old = old_binary_path(&exe);
        if old.exists() {
            let _ = fs::remove_file(old);
        }
    }
}

fn old_binary_path(exe: &Path) -> PathBuf {
    let mut os = exe.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

fn download_temp_path(exe: &Path) -> PathBuf {
    let mut os = exe.as_os_str().to_os_string();
    os.push(".download");
    PathBuf::from(os)
}

pub fn platform_asset_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("ajelix-windows-x86_64.exe"),
        ("linux", "x86_64") => Some("ajelix-linux-x86_64"),
        ("linux", "aarch64") => Some("ajelix-linux-aarch64"),
        ("macos", "aarch64") => Some("ajelix-macos-aarch64"),
        ("macos", "x86_64") => Some("ajelix-macos-x86_64"),
        _ => None,
    }
}

pub fn is_newer_semver(candidate: &str, current: &str) -> bool {
    let parse = |s: &str| -> (u64, u64, u64) {
        let core = s.trim().trim_start_matches('v');
        let core = core.split('-').next().unwrap_or(core);
        let mut parts = core.split('.');
        let a = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let b = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let c = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        (a, b, c)
    };
    parse(candidate) > parse(current)
}

fn release_repo() -> String {
    std::env::var("AJELIX_REPO")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "AjelixAI/Ajelix-Code".to_string())
}

/// Checks if a newer CLI version is published on GitHub Releases.
pub async fn check_latest_cli_version() -> Option<String> {
    let latest = fetch_latest_release_version().await?;
    if is_newer_semver(&latest, env!("CARGO_PKG_VERSION")) {
        Some(latest)
    } else {
        None
    }
}

async fn fetch_latest_release_version() -> Option<String> {
    let repo = release_repo();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .user_agent(ajelix_desktop_lib::auth::USER_AGENT)
        .build()
        .ok()?;

    let manifest_url = format!("https://github.com/{repo}/releases/latest/download/latest.json");
    if let Ok(resp) = client.get(&manifest_url).send().await {
        if resp.status().is_success() {
            if let Ok(json) = resp.json::<Value>().await {
                if let Some(ver) = json
                    .get("version")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().trim_start_matches('v').to_string())
                    .filter(|s| !s.is_empty())
                {
                    return Some(ver);
                }
            }
        }
    }

    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let resp = client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let json: Value = resp.json().await.ok()?;
    json.get("tag_name")
        .and_then(Value::as_str)
        .map(|s| s.trim().trim_start_matches('v').to_string())
        .filter(|s| !s.is_empty())
}

fn validate_binary_header(bytes: &[u8]) -> std::result::Result<(), String> {
    const MIN_BINARY_BYTES: usize = 1024 * 1024;
    if bytes.len() < MIN_BINARY_BYTES {
        return Err(format!(
            "downloaded binary was unexpectedly small ({} bytes)",
            bytes.len()
        ));
    }
    #[cfg(windows)]
    if !bytes.starts_with(b"MZ") {
        return Err("downloaded file is not a valid Windows executable".to_string());
    }
    #[cfg(target_os = "linux")]
    if !bytes.starts_with(b"\x7fELF") {
        return Err("downloaded file is not a valid Linux ELF binary".to_string());
    }
    #[cfg(target_os = "macos")]
    {
        let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
        let is_macho = matches!(
            magic,
            [0xCF, 0xFA, 0xED, 0xFE]
                | [0xFE, 0xED, 0xFA, 0xCF]
                | [0xCA, 0xFE, 0xBA, 0xBE]
                | [0xBE, 0xBA, 0xFE, 0xCA]
        );
        if !is_macho {
            return Err("downloaded file is not a valid macOS Mach-O binary".to_string());
        }
    }
    Ok(())
}

fn file_sha256_hex(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Some(out)
}

async fn fetch_remote_asset_sha256(client: &reqwest::Client, repo: &str, asset: &str) -> Option<String> {
    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let resp = client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let json: Value = resp.json().await.ok()?;
    let assets = json.get("assets")?.as_array()?;
    for item in assets {
        if item.get("name").and_then(Value::as_str) == Some(asset) {
            if let Some(dig) = item.get("digest").and_then(Value::as_str) {
                if let Some(hex) = dig.strip_prefix("sha256:") {
                    return Some(hex.trim().to_ascii_lowercase());
                }
            }
        }
    }
    None
}

/// Downloads and swaps the current `ajelix` binary in place (handling Windows
/// locked-executable `.old` renaming and Unix atomic inode replacement).
pub async fn perform_self_update(force: bool) -> std::result::Result<UpdateOutcome, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let asset = platform_asset_name().ok_or_else(|| {
        format!(
            "Prebuilt binary updates are not available for {}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;

    let latest = fetch_latest_release_version()
        .await
        .ok_or_else(|| "Could not check latest release on GitHub".to_string())?;

    let raw_exe = std::env::current_exe()
        .map_err(|e| format!("Could not resolve running executable path: {e}"))?;
    let target_exe = fs::canonicalize(&raw_exe).unwrap_or(raw_exe);

    let repo = release_repo();
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(180))
        .user_agent(ajelix_desktop_lib::auth::USER_AGENT)
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    if !force && !is_newer_semver(&latest, &current) {
        // Also check SHA-256 digest so hotfix CLI rebuilds on the same version tag update cleanly.
        let local_sha = file_sha256_hex(&target_exe);
        let remote_sha = fetch_remote_asset_sha256(&client, &repo, asset).await;
        match (local_sha, remote_sha) {
            (Some(l), Some(r)) if l != r => {}
            _ => return Ok(UpdateOutcome::AlreadyUpToDate(current)),
        }
    }

    let download_url = format!("https://github.com/{repo}/releases/latest/download/{asset}");

    let resp = client
        .get(&download_url)
        .send()
        .await
        .map_err(|e| format!("Download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Release asset '{asset}' returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Interrupted while downloading update: {e}"))?;
    validate_binary_header(&bytes)?;

    let tmp_path = download_temp_path(&target_exe);
    {
        let mut f = File::create(&tmp_path).map_err(|e| {
            format!(
                "Cannot write update next to {} ({e}) — check directory permissions",
                target_exe.display()
            )
        })?;
        f.write_all(&bytes)
            .map_err(|e| format!("Failed writing update file: {e}"))?;
        let _ = f.sync_all();
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o755));
    }

    swap_executable(&tmp_path, &target_exe)?;

    Ok(UpdateOutcome::Updated {
        from: current,
        to: latest,
        path: target_exe,
    })
}

fn swap_executable(tmp_path: &Path, target_exe: &Path) -> std::result::Result<(), String> {
    #[cfg(not(windows))]
    {
        fs::rename(tmp_path, target_exe).map_err(|e| {
            let _ = fs::remove_file(tmp_path);
            format!("Could not replace {}: {e}", target_exe.display())
        })
    }

    #[cfg(windows)]
    {
        // On Windows, a currently running `.exe` cannot be overwritten directly,
        // but Win32 allows renaming the running `.exe` to `.exe.old` in the same
        // directory and then moving the newly downloaded `.exe` into place.
        if fs::rename(tmp_path, target_exe).is_ok() {
            return Ok(());
        }
        let old_path = old_binary_path(target_exe);
        let _ = fs::remove_file(&old_path);
        fs::rename(target_exe, &old_path).map_err(|e| {
            let _ = fs::remove_file(tmp_path);
            format!("Could not stage running binary {}: {e}", target_exe.display())
        })?;
        if let Err(e) = fs::rename(tmp_path, target_exe) {
            let _ = fs::rename(&old_path, target_exe);
            let _ = fs::remove_file(tmp_path);
            return Err(format!("Could not activate updated binary: {e}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_cleanly() {
        assert!(is_newer_semver("0.17.1", "0.17.0"));
        assert!(is_newer_semver("v0.18.0", "0.17.9"));
        assert!(!is_newer_semver("0.17.0", "0.17.0"));
        assert!(!is_newer_semver("0.16.9", "0.17.0"));
    }

    #[test]
    fn swaps_binary_file_cleanly() {
        let dir = std::env::temp_dir().join(format!("ajelix-upd-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("ajelix-bin");
        let tmp = download_temp_path(&target);
        fs::write(&target, b"old-binary").unwrap();
        fs::write(&tmp, b"new-binary").unwrap();
        swap_executable(&tmp, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new-binary");
        assert!(!tmp.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
