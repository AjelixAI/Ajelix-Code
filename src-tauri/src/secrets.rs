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

impl SecretStore for KeyringSecrets {
    fn get(&self, reference: &str) -> Result<String> {
        validate_reference(reference)?;
        keyring::Entry::new(KEYRING_SERVICE, reference)
            .map_err(|e| error(format!("keyring unavailable: {e}")))?
            .get_password()
            .map_err(|e| error(format!("cannot resolve secretRef '{reference}': {e}")))
    }

    fn set(&self, reference: &str, value: &str) -> Result<()> {
        validate_reference(reference)?;
        if value.is_empty() {
            return Err(error("secret value cannot be empty"));
        }
        keyring::Entry::new(KEYRING_SERVICE, reference)
            .map_err(|e| error(format!("keyring unavailable: {e}")))?
            .set_password(value)
            .map_err(|e| error(format!("cannot store secretRef '{reference}': {e}")))
    }

    fn delete(&self, reference: &str) -> Result<()> {
        validate_reference(reference)?;
        keyring::Entry::new(KEYRING_SERVICE, reference)
            .map_err(|e| error(format!("keyring unavailable: {e}")))?
            .delete_password()
            .map_err(|e| error(format!("cannot delete secretRef '{reference}': {e}")))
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
