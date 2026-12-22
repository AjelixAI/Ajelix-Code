//! Cross-platform 24/7 background playbook service manager.
//!
//! Installs, checks, and removes an OS-native background service running
//! `ajelix daemon -y` so scheduled hybrid (0-token script -> AI escalation)
//! and AI playbooks run 24/7 across reboots without keeping a terminal open:
//! - Linux (`root`): `/etc/systemd/system/ajelix-daemon.service`
//! - Linux (user):   `~/.config/systemd/user/ajelix-daemon.service`
//! - macOS:          `~/Library/LaunchAgents/com.ajelix.daemon.plist`
//! - Windows:        Scheduled Task `AjelixCodeDaemon` (`ONLOGON`) + immediate hidden start

use std::path::Path;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct ServiceStatus {
    pub installed: bool,
    pub active: bool,
    pub detail: String,
}

pub fn query_status() -> ServiceStatus {
    #[cfg(target_os = "linux")]
    {
        query_linux_status()
    }
    #[cfg(target_os = "windows")]
    {
        query_windows_status()
    }
    #[cfg(target_os = "macos")]
    {
        query_macos_status()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        ServiceStatus {
            installed: false,
            active: false,
            detail: "unsupported OS".to_string(),
        }
    }
}

pub fn install_service(cwd: &Path) -> std::result::Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("could not locate ajelix binary: {e}"))?;
    let workdir = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    #[cfg(target_os = "linux")]
    {
        install_linux(&exe, &workdir)
    }
    #[cfg(target_os = "windows")]
    {
        install_windows(&exe, &workdir)
    }
    #[cfg(target_os = "macos")]
    {
        install_macos(&exe, &workdir)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (exe, workdir);
        Err("background service installer is not supported on this OS".to_string())
    }
}

pub fn uninstall_service() -> std::result::Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        uninstall_linux()
    }
    #[cfg(target_os = "windows")]
    {
        uninstall_windows()
    }
    #[cfg(target_os = "macos")]
    {
        uninstall_macos()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        Err("background service installer is not supported on this OS".to_string())
    }
}

#[cfg(target_os = "linux")]
fn is_linux_root() -> bool {
    std::env::var("USER").ok().as_deref() == Some("root")
        || Path::new("/root").exists()
            && std::env::var("HOME").ok().as_deref() == Some("/root")
        || Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
}

#[cfg(target_os = "linux")]
fn linux_unit_path(is_root: bool) -> PathBuf {
    if is_root {
        PathBuf::from("/etc/systemd/system/ajelix-daemon.service")
    } else {
        let base = dirs::config_dir().unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            PathBuf::from(home).join(".config")
        });
        base.join("systemd").join("user").join("ajelix-daemon.service")
    }
}

#[cfg(target_os = "linux")]
fn query_linux_status() -> ServiceStatus {
    let is_root = is_linux_root();
    let unit = linux_unit_path(is_root);
    let installed = unit.exists();
    let mut cmd = Command::new("systemctl");
    if !is_root {
        cmd.arg("--user");
    }
    let active = cmd
        .args(["is-active", "ajelix-daemon.service"])
        .output()
        .ok()
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "active");
    let scope = if is_root { "systemd system" } else { "systemd --user" };
    ServiceStatus {
        installed,
        active,
        detail: format!("{scope} ({})", unit.display()),
    }
}

#[cfg(target_os = "linux")]
fn install_linux(exe: &Path, cwd: &Path) -> std::result::Result<String, String> {
    let is_root = is_linux_root();
    let unit_path = linux_unit_path(is_root);
    if let Some(parent) = unit_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let wanted_by = if is_root { "multi-user.target" } else { "default.target" };
    let unit_body = format!(
        "[Unit]\n\
Description=AjelixCode 24/7 Playbook Daemon\n\
After=network-online.target\n\
Wants=network-online.target\n\
\n\
[Service]\n\
Type=simple\n\
WorkingDirectory={cwd}\n\
ExecStart=\"{exe}\" -C \"{cwd}\" daemon -y\n\
Restart=always\n\
RestartSec=10\n\
\n\
[Install]\n\
WantedBy={wanted_by}\n",
        cwd = cwd.display(),
        exe = exe.display(),
    );
    std::fs::write(&unit_path, unit_body).map_err(|e| format!("failed to write {}: {e}", unit_path.display()))?;

    let run_systemctl = |args: &[&str]| -> std::result::Result<(), String> {
        let mut c = Command::new("systemctl");
        if !is_root {
            c.arg("--user");
        }
        let out = c.args(args).output().map_err(|e| format!("systemctl failed: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    };

    run_systemctl(&["daemon-reload"])?;
    run_systemctl(&["enable", "--now", "ajelix-daemon.service"])?;
    Ok(format!("24/7 daemon active ({})", unit_path.display()))
}

#[cfg(target_os = "linux")]
fn uninstall_linux() -> std::result::Result<String, String> {
    let is_root = is_linux_root();
    let unit_path = linux_unit_path(is_root);
    let mut stop = Command::new("systemctl");
    if !is_root {
        stop.arg("--user");
    }
    let _ = stop.args(["disable", "--now", "ajelix-daemon.service"]).output();
    if unit_path.exists() {
        let _ = std::fs::remove_file(&unit_path);
    }
    let mut reload = Command::new("systemctl");
    if !is_root {
        reload.arg("--user");
    }
    let _ = reload.arg("daemon-reload").output();
    Ok("24/7 daemon service stopped and removed".to_string())
}

#[cfg(target_os = "windows")]
const WIN_TASK_NAME: &str = "AjelixCodeDaemon";

#[cfg(target_os = "windows")]
fn query_windows_status() -> ServiceStatus {
    let out = Command::new("schtasks")
        .args(["/Query", "/TN", WIN_TASK_NAME, "/FO", "CSV", "/NH"])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let line = String::from_utf8_lossy(&o.stdout);
            let running = line.contains("Running");
            ServiceStatus {
                installed: true,
                active: true,
                detail: if running {
                    format!("Scheduled Task '{WIN_TASK_NAME}' (Running)")
                } else {
                    format!("Scheduled Task '{WIN_TASK_NAME}' (Enabled)")
                },
            }
        }
        _ => ServiceStatus {
            installed: false,
            active: false,
            detail: format!("Scheduled Task '{WIN_TASK_NAME}' not installed"),
        },
    }
}

#[cfg(target_os = "windows")]
fn install_windows(exe: &Path, cwd: &Path) -> std::result::Result<String, String> {
    let clean_cwd = cwd.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let clean_exe = exe.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let tr = format!("\"{clean_exe}\" -C \"{clean_cwd}\" daemon -y");
    let out = Command::new("schtasks")
        .args([
            "/Create",
            "/F",
            "/SC",
            "ONLOGON",
            "/TN",
            WIN_TASK_NAME,
            "/TR",
            &tr,
        ])
        .output()
        .map_err(|e| format!("schtasks failed: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let _ = Command::new("schtasks")
        .args(["/Run", "/TN", WIN_TASK_NAME])
        .output();
    Ok(format!("24/7 daemon active (Scheduled Task '{WIN_TASK_NAME}')"))
}

#[cfg(target_os = "windows")]
fn uninstall_windows() -> std::result::Result<String, String> {
    let _ = Command::new("schtasks")
        .args(["/End", "/TN", WIN_TASK_NAME])
        .output();
    let _ = Command::new("schtasks")
        .args(["/Delete", "/F", "/TN", WIN_TASK_NAME])
        .output();
    Ok(format!("Removed Scheduled Task '{WIN_TASK_NAME}'"))
}

#[cfg(target_os = "macos")]
fn macos_plist_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join("Library")
        .join("LaunchAgents")
        .join("com.ajelix.daemon.plist")
}

#[cfg(target_os = "macos")]
fn query_macos_status() -> ServiceStatus {
    let plist = macos_plist_path();
    let installed = plist.exists();
    let active = Command::new("launchctl")
        .args(["list", "com.ajelix.daemon"])
        .output()
        .ok()
        .is_some_and(|o| o.status.success());
    ServiceStatus {
        installed,
        active,
        detail: format!("launchd ({})", plist.display()),
    }
}

#[cfg(target_os = "macos")]
fn install_macos(exe: &Path, cwd: &Path) -> std::result::Result<String, String> {
    let plist = macos_plist_path();
    if let Some(parent) = plist.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
  <key>Label</key><string>com.ajelix.daemon</string>\n\
  <key>WorkingDirectory</key><string>{cwd}</string>\n\
  <key>ProgramArguments</key>\n\
  <array>\n\
    <string>{exe}</string>\n\
    <string>-C</string>\n\
    <string>{cwd}</string>\n\
    <string>daemon</string>\n\
    <string>-y</string>\n\
  </array>\n\
  <key>RunAtLoad</key><true/>\n\
  <key>KeepAlive</key><true/>\n\
</dict>\n\
</plist>\n",
        cwd = cwd.display(),
        exe = exe.display(),
    );
    std::fs::write(&plist, body).map_err(|e| e.to_string())?;
    let _ = Command::new("launchctl")
        .args(["unload", &plist.to_string_lossy()])
        .output();
    let out = Command::new("launchctl")
        .args(["load", "-w", &plist.to_string_lossy()])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(format!("24/7 daemon active ({})", plist.display()))
}

#[cfg(target_os = "macos")]
fn uninstall_macos() -> std::result::Result<String, String> {
    let plist = macos_plist_path();
    let _ = Command::new("launchctl")
        .args(["unload", "-w", &plist.to_string_lossy()])
        .output();
    if plist.exists() {
        let _ = std::fs::remove_file(&plist);
    }
    Ok("24/7 launchd daemon removed".to_string())
}
