use crate::error::{error, Result};
use crate::models::SecretRef;

pub const KEYRING_SERVICE: &str = "com.ajelix.desktop";

pub trait SecretStore: Send + Sync {
    fn get(&self, reference: &str) -> Result<String>;
    fn set(&self, reference: &str, value: &str) -> Result<()>;
    fn delete(&self, reference: &str) -> Result<()>;
}

#[derive(Debug, Default)]
pub struct KeyringSecrets;

/// Headless, in-memory secret store for CLI/benchmark runs inside containers
/// where no OS keyring or D-Bus Secret Service exists.
#[derive(Debug, Default)]
pub struct MemorySecrets {
    entries: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

impl SecretStore for MemorySecrets {
    fn get(&self, reference: &str) -> Result<String> {
        validate_reference(reference)?;
        let guard = self
            .entries
            .lock()
            .map_err(|_| error("memory secret store poisoned"))?;
        guard
            .get(reference)
            .cloned()
            .ok_or_else(|| error(format!("cannot resolve secretRef '{reference}': not found")))
    }

    fn set(&self, reference: &str, value: &str) -> Result<()> {
        validate_reference(reference)?;
        if value.is_empty() {
            return Err(error("secret value cannot be empty"));
        }
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| error("memory secret store poisoned"))?;
        guard.insert(reference.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, reference: &str) -> Result<()> {
        validate_reference(reference)?;
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| error("memory secret store poisoned"))?;
        guard.remove(reference);
        Ok(())
    }
}

impl KeyringSecrets {
    /// Returns `Ok(Some(value))` if found, `Ok(None)` if absent, or `Err` on a
    /// real storage failure. On Linux environments without a running D-Bus
    /// Secret Service daemon (WSL2, minimal WMs, locked KWallet), falls back
    /// automatically to an owner-only (`0600`) file in the user's data dir.
    pub fn get_optional(&self, reference: &str) -> Result<Option<String>> {
        validate_reference(reference)?;
        match keyring::Entry::new(KEYRING_SERVICE, reference) {
            Ok(entry) => match entry.get_password() {
                Ok(value) => Ok(Some(value)),
                Err(keyring::Error::NoEntry) => {
                    #[cfg(target_os = "linux")]
                    {
                        return linux_fallback::get(reference);
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        Ok(None)
                    }
                }
                Err(e) => {
                    #[cfg(target_os = "linux")]
                    {
                        let _ = e;
                        return linux_fallback::get(reference);
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        Err(error(format!("cannot resolve secretRef '{reference}': {e}")))
                    }
                }
            },
            Err(e) => {
                #[cfg(target_os = "linux")]
                {
                    let _ = e;
                    linux_fallback::get(reference)
                }
                #[cfg(not(target_os = "linux"))]
                {
                    Err(error(format!("keyring unavailable: {e}")))
                }
            }
        }
    }
}

impl SecretStore for KeyringSecrets {
    fn get(&self, reference: &str) -> Result<String> {
        self.get_optional(reference)?
            .ok_or_else(|| error(format!("cannot resolve secretRef '{reference}': not found")))
    }

    fn set(&self, reference: &str, value: &str) -> Result<()> {
        validate_reference(reference)?;
        if value.is_empty() {
            return Err(error("secret value cannot be empty"));
        }
        match keyring::Entry::new(KEYRING_SERVICE, reference) {
            Ok(entry) => match entry.set_password(value) {
                Ok(()) => Ok(()),
                Err(e) => {
                    #[cfg(target_os = "linux")]
                    {
                        let _ = e;
                        linux_fallback::set(reference, value)
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        Err(error(format!("cannot store secretRef '{reference}': {e}")))
                    }
                }
            },
            Err(e) => {
                #[cfg(target_os = "linux")]
                {
                    let _ = e;
                    linux_fallback::set(reference, value)
                }
                #[cfg(not(target_os = "linux"))]
                {
                    Err(error(format!("keyring unavailable: {e}")))
                }
            }
        }
    }

    fn delete(&self, reference: &str) -> Result<()> {
        validate_reference(reference)?;
        let mut keyring_ok = false;
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, reference) {
            match entry.delete_password() {
                Ok(()) | Err(keyring::Error::NoEntry) => {
                    keyring_ok = true;
                }
                Err(e) => {
                    #[cfg(not(target_os = "linux"))]
                    return Err(error(format!("cannot delete secretRef '{reference}': {e}")));
                    #[cfg(target_os = "linux")]
                    {
                        let _ = e;
                    }
                }
            }
        }
        #[cfg(target_os = "linux")]
        {
            let _ = keyring_ok;
            linux_fallback::delete(reference)
        }
        #[cfg(not(target_os = "linux"))]
        {
            if keyring_ok {
                Ok(())
            } else {
                Err(error("keyring unavailable"))
            }
        }
    }
}

pub fn resolve(reference: &SecretRef, secrets: &dyn SecretStore) -> Result<String> {
    secrets.get(&reference.secret_ref)
}

fn validate_reference(reference: &str) -> Result<()> {
    if reference.is_empty() || reference.len() > 256 || reference.chars().any(char::is_control) {
        return Err(error("invalid secretRef"));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
mod linux_fallback {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::path::PathBuf;
    use std::sync::Mutex;

    static FILE_LOCK: Mutex<()> = Mutex::new(());

    fn store_path() -> Result<PathBuf> {
        let base = if let Ok(dir) = std::env::var("AJELIX_DATA_DIR") {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                PathBuf::from(trimmed)
            } else {
                default_data_dir()?
            }
        } else {
            default_data_dir()?
        };
        Ok(base.join("credentials.json"))
    }

    fn default_data_dir() -> Result<PathBuf> {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed).join(KEYRING_SERVICE));
            }
        }
        let home = std::env::var("HOME")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .ok_or_else(|| error("cannot determine Linux data directory for credentials"))?;
        Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join(KEYRING_SERVICE))
    }

    fn read_map(path: &PathBuf) -> Result<BTreeMap<String, String>> {
        match fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map_err(|e| error(format!("corrupt credential store: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(error(format!("cannot read credential store: {e}"))),
        }
    }

    fn write_map(path: &PathBuf, map: &BTreeMap<String, String>) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| error(format!("cannot create credential dir: {e}")))?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
        let tmp = path.with_extension("json.tmp");
        let payload = serde_json::to_vec_pretty(map)
            .map_err(|e| error(format!("cannot encode credential store: {e}")))?;
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| error(format!("cannot write credential store: {e}")))?;
        file.write_all(&payload)
            .map_err(|e| error(format!("cannot write credential store: {e}")))?;
        file.sync_all()
            .map_err(|e| error(format!("cannot flush credential store: {e}")))?;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        fs::rename(&tmp, path)
            .map_err(|e| error(format!("cannot persist credential store: {e}")))?;
        Ok(())
    }

    pub fn get(reference: &str) -> Result<Option<String>> {
        let _guard = FILE_LOCK
            .lock()
            .map_err(|_| error("credential store lock poisoned"))?;
        let path = store_path()?;
        let map = read_map(&path)?;
        Ok(map.get(reference).cloned())
    }

    pub fn set(reference: &str, value: &str) -> Result<()> {
        let _guard = FILE_LOCK
            .lock()
            .map_err(|_| error("credential store lock poisoned"))?;
        let path = store_path()?;
        let mut map = read_map(&path)?;
        map.insert(reference.to_owned(), value.to_owned());
        write_map(&path, &map)
    }

    pub fn delete(reference: &str) -> Result<()> {
        let _guard = FILE_LOCK
            .lock()
            .map_err(|_| error("credential store lock poisoned"))?;
        let path = store_path()?;
        let mut map = read_map(&path)?;
        if map.remove(reference).is_some() {
            write_map(&path, &map)?;
        }
        Ok(())
    }
}
