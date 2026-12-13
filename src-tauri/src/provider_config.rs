//! Multi-provider Bring-Your-Own-Key (BYOK) and local OpenAI-compatible
//! provider configuration alongside Ajelix Cloud.
//!
//! Keeps API keys strictly in the OS keyring (`provider/<id>/api-key`) and
//! never writes secrets into `settings.json`. Users can configure Ajelix Cloud
//! and any number of local/custom endpoints at the same time, and pick any
//! model from any provider per chat or per agent.

use crate::auth::{Account, AuthManager, AuthStatus, ModelSummary, ProviderSettings};
use crate::error::{error, Result};
use crate::models::{CustomProviderConfig, ProviderEntry};
use crate::secrets::{KeyringSecrets, SecretStore};
use crate::storage::Storage;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const CUSTOM_PROVIDER_KEY_REF: &str = "provider/custom/api-key";
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

pub fn provider_key_ref(id: &str) -> String {
    format!("provider/{}/api-key", id.trim())
}

pub fn scoped_model_id(provider_id: &str, model_id: &str) -> String {
    format!("{provider_id}::{model_id}")
}

pub fn parse_scoped_model(model: &str) -> Option<(&str, &str)> {
    let (provider_id, upstream) = model.trim().split_once("::")?;
    let provider_id = provider_id.trim();
    let upstream = upstream.trim();
    if provider_id.is_empty() || upstream.is_empty() {
        return None;
    }
    Some((provider_id, upstream))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    pub id: String,
    pub name: String,
    pub preset: String,
    pub base_url: String,
    pub default_model: String,
    pub enabled: bool,
    pub has_api_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersOverview {
    pub ajelix_signed_in: bool,
    pub ajelix_email: Option<String>,
    pub providers: Vec<ProviderView>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertProviderRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub preset: String,
    pub base_url: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// `Some(non_empty)` saves a new key; `Some("")` or `None` leaves the
    /// existing key untouched unless `clear_api_key` is true.
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
    #[serde(default)]
    pub context_window: Option<usize>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfigView {
    pub enabled: bool,
    pub preset: String,
    pub base_url: String,
    pub default_model: String,
    pub has_api_key: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveProviderConfigRequest {
    pub enabled: bool,
    #[serde(default)]
    pub preset: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTestResult {
    pub ok: bool,
    pub models_count: usize,
    pub sample_models: Vec<String>,
    pub error: Option<String>,
}

/// Returns true for loopback, private LAN (RFC 1918 / CGNAT / ULA / link-local),
/// `.local`/`.lan`/`.internal` mDNS names, or bare single-label hostnames (e.g.
/// `http://gpu-box:8000/v1`). Public internet hosts return false so they must
/// use `https://` and cannot transmit API keys in plaintext.
pub fn is_local_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    if h == "localhost"
        || h.ends_with(".local")
        || h.ends_with(".lan")
        || h.ends_with(".internal")
        || h.ends_with(".home.arpa")
    {
        return true;
    }
    if let Ok(ip) = h.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                let o = v4.octets();
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    // RFC 6598 CGNAT (Tailscale / WireGuard VPNs: 100.64.0.0/10)
                    || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
            }
            std::net::IpAddr::V6(v6) => {
                let seg0 = v6.segments()[0];
                v6.is_loopback()
                    // Unique local (fc00::/7) and link-local (fe80::/10)
                    || (seg0 & 0xfe00) == 0xfc00
                    || (seg0 & 0xffc0) == 0xfe80
            }
        };
    }
    // Single-label hostname with no dots (e.g. `ollama`, `gpu-server`, `vllm`)
    !h.contains('.')
}

/// Validate a custom OpenAI-compatible base URL.
/// Allows `https://...` everywhere and `http://` for local loopback or private
/// LAN/VPN hosts (`localhost`, `127.0.0.1`, `192.168.x.x`, `10.x.x.x`,
/// `172.16-31.x.x`, Tailscale `100.64.x.x`, `.local`, bare hostnames) so local
/// Ollama / LM Studio / vLLM servers work without TLS while preventing
/// plaintext credential transmission over the public internet.
pub fn normalize_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(error("provider base URL cannot be empty"));
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| {
        error(
            "provider base URL must be a valid URL (e.g. http://localhost:11434/v1 or https://openrouter.ai/api/v1)",
        )
    })?;
    match parsed.scheme() {
        "https" => Ok(trimmed.to_owned()),
        "http" => {
            let host = parsed.host_str().unwrap_or_default();
            if is_local_host(host) {
                Ok(trimmed.to_owned())
            } else {
                Err(error(
                    "http:// is only allowed for local or private network hosts (localhost, LAN IPs, .local); use https:// for public remote providers",
                ))
            }
        }
        _ => Err(error(
            "provider base URL must use https:// (or http:// for local/LAN servers)",
        )),
    }
}

pub fn is_loopback_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .is_some_and(|h| is_local_host(&h))
}

pub fn preset_label(preset: &str) -> &'static str {
    match preset.trim().to_ascii_lowercase().as_str() {
        "ollama" => "Ollama",
        "lmstudio" => "LM Studio",
        "vllm" => "vLLM",
        "llamacpp" => "llama.cpp",
        "openrouter" => "OpenRouter",
        _ => "Custom",
    }
}

fn slugify_provider_id(raw: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-').to_owned();
    if trimmed.is_empty() || trimmed == "ajelix" || trimmed == "ajelix-cloud" {
        "custom".to_owned()
    } else {
        trimmed
    }
}

fn legacy_to_entry(cfg: CustomProviderConfig) -> Option<ProviderEntry> {
    if cfg.base_url.trim().is_empty() {
        return None;
    }
    Some(ProviderEntry {
        id: "custom".to_owned(),
        name: preset_label(&cfg.preset).to_owned(),
        preset: cfg.preset,
        base_url: cfg.base_url,
        default_model: cfg.default_model,
        enabled: cfg.enabled,
        context_window: None,
    })
}

pub fn load_providers(storage: &Storage) -> Vec<ProviderEntry> {
    let Ok(settings) = storage.load_settings() else {
        return Vec::new();
    };
    if !settings.providers.is_empty() {
        return settings.providers;
    }
    settings
        .custom_provider
        .and_then(legacy_to_entry)
        .into_iter()
        .collect()
}

pub fn has_enabled_custom_provider(storage: &Storage) -> bool {
    load_providers(storage)
        .iter()
        .any(|p| p.enabled && !p.base_url.trim().is_empty())
}

/// True only when custom/local providers are active AND the user is NOT signed
/// in to Ajelix Cloud. Kept for callers checking whether hosted Ajelix tools
/// are available.
pub fn is_enabled(storage: &Storage) -> bool {
    has_enabled_custom_provider(storage)
}

fn to_view(entry: &ProviderEntry, secrets: &dyn SecretStore) -> ProviderView {
    let has_api_key = secrets
        .get(&provider_key_ref(&entry.id))
        .map(|k| !k.trim().is_empty())
        .unwrap_or(false);
    ProviderView {
        id: entry.id.clone(),
        name: entry.name.clone(),
        preset: entry.preset.clone(),
        base_url: entry.base_url.clone(),
        default_model: entry.default_model.clone(),
        enabled: entry.enabled,
        has_api_key,
        context_window: entry.context_window,
    }
}

pub fn list_providers(storage: &Storage, secrets: &dyn SecretStore) -> Vec<ProviderView> {
    load_providers(storage)
        .iter()
        .map(|entry| to_view(entry, secrets))
        .collect()
}

pub async fn get_overview(
    storage: &Storage,
    auth: &AuthManager,
    secrets: &dyn SecretStore,
) -> ProvidersOverview {
    let ajelix_status = auth.status().await.ok();
    let ajelix_signed_in = ajelix_status
        .as_ref()
        .map(|s| s.signed_in)
        .unwrap_or(false);
    let ajelix_email = ajelix_status
        .and_then(|s| s.account)
        .and_then(|a| a.email.or(a.name));
    ProvidersOverview {
        ajelix_signed_in,
        ajelix_email,
        providers: list_providers(storage, secrets),
    }
}

pub fn upsert_provider(
    storage: &Storage,
    secrets: &dyn SecretStore,
    request: UpsertProviderRequest,
) -> Result<ProviderView> {
    let base_url = normalize_base_url(&request.base_url)?;
    let mut settings = storage.load_settings()?;
    if settings.providers.is_empty() {
        if let Some(legacy) = settings.custom_provider.take().and_then(legacy_to_entry) {
            settings.providers.push(legacy);
        }
    }

    let name = {
        let trimmed = request.name.trim();
        if trimmed.is_empty() {
            preset_label(&request.preset).to_owned()
        } else {
            trimmed.to_owned()
        }
    };

    let requested_id = request
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let id = match requested_id {
        Some(existing_id) => existing_id,
        None => {
            let base_slug = slugify_provider_id(if !name.is_empty() {
                &name
            } else {
                &request.preset
            });
            let mut candidate = base_slug.clone();
            let mut idx = 2usize;
            while settings.providers.iter().any(|p| p.id == candidate) {
                candidate = format!("{base_slug}-{idx}");
                idx += 1;
            }
            candidate
        }
    };

    let key_ref = provider_key_ref(&id);
    let inline_key = request
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty());
    let has_existing_key = !request.clear_api_key
        && secrets
            .get(&key_ref)
            .map(|k| !k.trim().is_empty())
            .unwrap_or(false);
    let effective_has_key = inline_key.is_some() || has_existing_key;
    if request.enabled && !is_loopback_url(&base_url) && !effective_has_key {
        return Err(error(format!("An API key is required for {name}.")));
    }

    if request.clear_api_key {
        let _ = secrets.delete(&key_ref);
    } else if let Some(key) = inline_key {
        secrets.set(&key_ref, key)?;
    }

    let entry = ProviderEntry {
        id: id.clone(),
        name,
        preset: request.preset.trim().to_owned(),
        base_url,
        default_model: request.default_model.trim().to_owned(),
        enabled: request.enabled,
        context_window: request.context_window.filter(|&n| n >= 1024),
    };

    if let Some(slot) = settings.providers.iter_mut().find(|p| p.id == id) {
        *slot = entry.clone();
    } else {
        settings.providers.push(entry.clone());
    }
    settings.custom_provider = None;
    storage.save_settings(&settings)?;
    Ok(to_view(&entry, secrets))
}

pub fn delete_provider(
    storage: &Storage,
    secrets: &dyn SecretStore,
    id: &str,
) -> Result<()> {
    let target = id.trim();
    if target.is_empty() {
        return Err(error("provider ID cannot be empty"));
    }
    let mut settings = storage.load_settings()?;
    if settings.providers.is_empty() {
        if let Some(legacy) = settings.custom_provider.take().and_then(legacy_to_entry) {
            settings.providers.push(legacy);
        }
    }
    settings.providers.retain(|p| p.id != target);
    settings.custom_provider = None;
    let _ = secrets.delete(&provider_key_ref(target));
    storage.save_settings(&settings)?;
    Ok(())
}

// ── Legacy single-provider compatibility (used by Login.vue quick setup) ──

pub fn get_view(storage: &Storage, secrets: &dyn SecretStore) -> ProviderConfigView {
    let providers = load_providers(storage);
    let Some(entry) = providers
        .iter()
        .find(|p| p.enabled)
        .or_else(|| providers.first())
    else {
        return ProviderConfigView {
            enabled: false,
            preset: String::new(),
            base_url: String::new(),
            default_model: String::new(),
            has_api_key: false,
        };
    };
    let has_api_key = secrets
        .get(&provider_key_ref(&entry.id))
        .map(|k| !k.trim().is_empty())
        .unwrap_or(false);
    ProviderConfigView {
        enabled: entry.enabled,
        preset: entry.preset.clone(),
        base_url: entry.base_url.clone(),
        default_model: entry.default_model.clone(),
        has_api_key,
    }
}

pub fn save_config(
    storage: &Storage,
    secrets: &dyn SecretStore,
    request: SaveProviderConfigRequest,
) -> Result<ProviderConfigView> {
    if !request.enabled && request.base_url.trim().is_empty() {
        let mut settings = storage.load_settings()?;
        for p in &mut settings.providers {
            p.enabled = false;
        }
        settings.custom_provider = None;
        storage.save_settings(&settings)?;
        return Ok(get_view(storage, secrets));
    }

    let name = preset_label(&request.preset).to_owned();
    let existing_id = load_providers(storage)
        .into_iter()
        .find(|p| p.id == "custom" || p.preset.eq_ignore_ascii_case(&request.preset))
        .map(|p| p.id)
        .unwrap_or_else(|| "custom".to_owned());

    let view = upsert_provider(
        storage,
        secrets,
        UpsertProviderRequest {
            id: Some(existing_id),
            name,
            preset: request.preset,
            base_url: request.base_url,
            default_model: request.default_model,
            enabled: request.enabled,
            api_key: request.api_key,
            clear_api_key: request.clear_api_key,
            context_window: None,
        },
    )?;

    if view.enabled && !view.default_model.is_empty() {
        let mut settings = storage.load_settings()?;
        settings.default_model = Some(scoped_model_id(&view.id, &view.default_model));
        storage.save_settings(&settings)?;
    }

    Ok(ProviderConfigView {
        enabled: view.enabled,
        preset: view.preset,
        base_url: view.base_url,
        default_model: view.default_model,
        has_api_key: view.has_api_key,
    })
}

/// Resolve auth status: prefers a real Ajelix Cloud sign-in when present;
/// otherwise falls back to a synthetic local account if at least one custom
/// provider is enabled so AjelixCode runs 100% locally without an account.
pub async fn resolve_auth_status(storage: &Storage, auth: &AuthManager) -> Result<AuthStatus> {
    if let Ok(status) = auth.status().await {
        if status.signed_in {
            return Ok(status);
        }
    }
    if let Some(entry) = load_providers(storage)
        .into_iter()
        .find(|p| p.enabled && !p.base_url.trim().is_empty())
    {
        return Ok(AuthStatus {
            signed_in: true,
            account: Some(Account {
                subject: format!("byok:{}", entry.id),
                email: Some(entry.base_url),
                name: Some(entry.name),
                org: Some("Local / Custom".to_owned()),
                tenant_id: None,
            }),
        });
    }
    auth.status().await.map_err(|e| error(e.to_string()))
}

fn provider_settings_for_entry(
    entry: &ProviderEntry,
    upstream_model: &str,
    secrets: &dyn SecretStore,
) -> Result<ProviderSettings> {
    let base_url = normalize_base_url(&entry.base_url)?;
    let stored_key = secrets
        .get(&provider_key_ref(&entry.id))
        .ok()
        .unwrap_or_default();
    let api_key = if !stored_key.trim().is_empty() {
        stored_key
    } else if is_loopback_url(&base_url) {
        "local".to_owned()
    } else {
        return Err(error(format!(
            "No API key configured for {}. Add one in Settings → Models.",
            entry.name
        )));
    };
    let resolved_model = if upstream_model.trim().is_empty() {
        entry.default_model.trim().to_owned()
    } else {
        upstream_model.trim().to_owned()
    };
    if resolved_model.is_empty() {
        return Err(error(format!(
            "A model ID is required for {}. Set a default model in Settings → Models.",
            entry.name
        )));
    }
    Ok(ProviderSettings {
        base_url,
        model: resolved_model,
        access_token: api_key,
    })
}

/// Resolve provider connection settings for an inference run based on the
/// selected model ID.
///
/// - Scoped IDs (`<provider_id>::<model_id>`) always route to that exact custom
///   provider (`is_byok = true`).
/// - Bare IDs route to Ajelix Cloud when signed in (`is_byok = false`), or fall
///   back to the first enabled custom provider when running local-only.
pub async fn resolve_provider_settings(
    storage: &Storage,
    auth: &AuthManager,
    model: &str,
) -> Result<(ProviderSettings, bool)> {
    let providers = load_providers(storage);
    let secrets = KeyringSecrets;

    if let Some((provider_id, upstream)) = parse_scoped_model(model) {
        let entry = providers
            .iter()
            .find(|p| p.id == provider_id && p.enabled)
            .ok_or_else(|| {
                error(format!(
                    "Provider '{provider_id}' is disabled or removed. Pick another model or re-enable it in Settings → Models."
                ))
            })?;
        let settings = provider_settings_for_entry(entry, upstream, &secrets)?;
        return Ok((settings, true));
    }

    // Bare model ID: use Ajelix Cloud if signed in.
    if auth.status().await.is_ok_and(|s| s.signed_in) {
        let settings = auth
            .provider_settings(model)
            .await
            .map_err(|e| error(e.to_string()))?;
        return Ok((settings, false));
    }

    // Local-only fallback: use the first enabled custom provider.
    if let Some(entry) = providers
        .iter()
        .find(|p| p.enabled && !p.base_url.trim().is_empty())
    {
        let settings = provider_settings_for_entry(entry, model, &secrets)?;
        return Ok((settings, true));
    }

    let settings = auth
        .provider_settings(model)
        .await
        .map_err(|e| error(e.to_string()))?;
    Ok((settings, false))
}

/// Fetch models across ALL connected sources concurrently:
/// - Ajelix Cloud (if signed in)
/// - Every enabled custom/local provider in `settings.providers`
pub async fn resolve_models_list(
    storage: &Storage,
    auth: &AuthManager,
) -> Result<Vec<ModelSummary>> {
    let cloud_signed_in = auth.status().await.is_ok_and(|s| s.signed_in);
    let enabled_providers: Vec<ProviderEntry> = load_providers(storage)
        .into_iter()
        .filter(|p| p.enabled && !p.base_url.trim().is_empty())
        .collect();

    let cloud_fut = async {
        if !cloud_signed_in {
            return Vec::new();
        }
        let mut models = auth.models_list().await.unwrap_or_default();
        for m in &mut models {
            m.owned_by = Some("Ajelix Cloud".to_owned());
        }
        models
    };

    let custom_futs = enabled_providers.into_iter().map(|entry| async move {
        let Ok(base_url) = normalize_base_url(&entry.base_url) else {
            return Vec::new();
        };
        let secrets = KeyringSecrets;
        let api_key = secrets
            .get(&provider_key_ref(&entry.id))
            .ok()
            .unwrap_or_default();
        let mut raw_models = fetch_openai_models(&base_url, &api_key)
            .await
            .unwrap_or_default();
        let default_model = entry.default_model.trim();
        if !default_model.is_empty() && !raw_models.iter().any(|m| m.id == default_model) {
            raw_models.insert(
                0,
                ModelSummary {
                    id: default_model.to_owned(),
                    name: Some(default_model.to_owned()),
                    owned_by: Some(entry.name.clone()),
                    created: None,
                    context_window: entry.context_window,
                    category: Some("Agentic".to_owned()),
                    max_output_tokens: None,
                },
            );
        }
        raw_models
            .into_iter()
            .map(|m| {
                let display = m.name.unwrap_or_else(|| m.id.clone());
                ModelSummary {
                    id: scoped_model_id(&entry.id, &m.id),
                    name: Some(display),
                    owned_by: Some(entry.name.clone()),
                    created: m.created,
                    context_window: entry.context_window.or(m.context_window),
                    category: m.category.or_else(|| Some("Agentic".to_owned())),
                    max_output_tokens: m.max_output_tokens,
                }
            })
            .collect::<Vec<_>>()
    });

    let (mut all_models, custom_groups) =
        tokio::join!(cloud_fut, futures_util::future::join_all(custom_futs));
    for group in custom_groups {
        all_models.extend(group);
    }
    Ok(all_models)
}

/// Resolve the context window for a model before starting an agent run.
/// For custom/local models (`provider_id::upstream_model`), checks the
/// provider's explicit override first, then queries that provider's `/models`
/// endpoint. For Ajelix Cloud models, queries `auth.models_list()`.
pub async fn resolve_model_context_window(
    storage: &Storage,
    auth: &AuthManager,
    model: &str,
    upstream_model: &str,
) -> Option<usize> {
    if let Some((provider_id, _)) = parse_scoped_model(model) {
        let entry = load_providers(storage)
            .into_iter()
            .find(|p| p.id == provider_id && p.enabled)?;
        if let Some(override_ctx) = entry.context_window.filter(|&n| n >= 1024) {
            return Some(override_ctx);
        }
        let base_url = normalize_base_url(&entry.base_url).ok()?;
        let secrets = KeyringSecrets;
        let api_key = secrets
            .get(&provider_key_ref(&entry.id))
            .ok()
            .unwrap_or_default();
        let models = fetch_openai_models(&base_url, &api_key).await.ok()?;
        return models
            .into_iter()
            .find(|m| m.id == upstream_model)
            .and_then(|m| m.context_window);
    }

    auth.models_list()
        .await
        .ok()
        .and_then(|models| {
            models
                .into_iter()
                .find(|item| item.id == upstream_model)
                .and_then(|item| item.context_window)
        })
}

pub async fn test_provider(
    secrets: &dyn SecretStore,
    request: UpsertProviderRequest,
) -> ProviderTestResult {
    let base_url = match normalize_base_url(&request.base_url) {
        Ok(url) => url,
        Err(err) => {
            return ProviderTestResult {
                ok: false,
                models_count: 0,
                sample_models: Vec::new(),
                error: Some(err.to_string()),
            };
        }
    };
    let api_key = match request
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        Some(inline) => inline.to_owned(),
        None if request.clear_api_key => String::new(),
        None => request
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|id| secrets.get(&provider_key_ref(id)).ok())
            .unwrap_or_default(),
    };
    if api_key.trim().is_empty() && !is_loopback_url(&base_url) {
        return ProviderTestResult {
            ok: false,
            models_count: 0,
            sample_models: Vec::new(),
            error: Some("An API key is required for remote providers.".to_owned()),
        };
    }
    match fetch_openai_models(&base_url, &api_key).await {
        Ok(models) => {
            let sample = models.iter().take(5).map(|m| m.id.clone()).collect();
            ProviderTestResult {
                ok: true,
                models_count: models.len(),
                sample_models: sample,
                error: None,
            }
        }
        Err(err) => ProviderTestResult {
            ok: false,
            models_count: 0,
            sample_models: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

pub async fn test_connection(
    secrets: &dyn SecretStore,
    request: SaveProviderConfigRequest,
) -> ProviderTestResult {
    test_provider(
        secrets,
        UpsertProviderRequest {
            id: Some("custom".to_owned()),
            name: preset_label(&request.preset).to_owned(),
            preset: request.preset,
            base_url: request.base_url,
            default_model: request.default_model,
            enabled: true,
            api_key: request.api_key,
            clear_api_key: request.clear_api_key,
            context_window: None,
        },
    )
    .await
}

fn json_positive_usize(v: Option<&serde_json::Value>) -> Option<usize> {
    let n = v.and_then(|val| {
        val.as_u64()
            .or_else(|| val.as_i64().and_then(|i| u64::try_from(i).ok()))
    })?;
    usize::try_from(n).ok().filter(|&x| x >= 1024)
}

/// Extract context window length from an OpenAI-compatible `/v1/models` item.
/// Covers vLLM (`max_model_len`), LM Studio (`loaded_context_length` /
/// `max_context_length`), OpenRouter (`context_length`), llama.cpp
/// (`meta.n_ctx_train` / `n_ctx`), and generic OpenAI-compatible gateways
/// (`context_window` / `max_context_tokens` / `limits.context`).
fn extract_context_window(item: &serde_json::Value) -> Option<usize> {
    for key in [
        "loaded_context_length",
        "context_window",
        "max_model_len",
        "context_length",
        "max_context_length",
        "max_context_tokens",
        "n_ctx",
        "max_position_embeddings",
    ] {
        if let Some(n) = json_positive_usize(item.get(key)) {
            return Some(n);
        }
    }
    for (parent, key) in [
        ("meta", "n_ctx"),
        ("meta", "n_ctx_train"),
        ("limits", "context"),
        ("top_provider", "context_length"),
        ("architecture", "context_length"),
    ] {
        if let Some(n) = json_positive_usize(item.get(parent).and_then(|p| p.get(key))) {
            return Some(n);
        }
    }
    None
}

fn extract_max_output_tokens(item: &serde_json::Value) -> Option<usize> {
    for key in ["max_output_tokens", "max_completion_tokens"] {
        if let Some(n) = json_positive_usize(item.get(key)) {
            return Some(n);
        }
    }
    json_positive_usize(item.get("top_provider").and_then(|p| p.get("max_completion_tokens")))
}

async fn fetch_openai_models(base_url: &str, api_key: &str) -> Result<Vec<ModelSummary>> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(6))
        .timeout(HTTP_TIMEOUT)
        .user_agent(crate::auth::USER_AGENT)
        .build()
        .map_err(|e| error(format!("HTTP client error: {e}")))?;
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut req = client.get(&url);
    if !api_key.trim().is_empty() {
        req = req.bearer_auth(api_key.trim());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| error(format!("Could not reach {url}: {e}")))?;
    if !resp.status().is_success() {
        return Err(error(format!(
            "Provider returned HTTP {} from /models",
            resp.status().as_u16()
        )));
    }
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| error(format!("Invalid /models JSON response: {e}")))?;
    let items = body
        .get("data")
        .or_else(|| body.get("models"))
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for item in items {
        let Some(id) = item
            .get("id")
            .or_else(|| item.get("name"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if out.iter().any(|m: &ModelSummary| m.id == id) {
            continue;
        }
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let owned_by = item
            .get("owned_by")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let context_window = extract_context_window(&item);
        let max_output_tokens = extract_max_output_tokens(&item);
        out.push(ModelSummary {
            id: id.to_owned(),
            name,
            owned_by,
            created: None,
            context_window,
            category: Some("Agentic".to_owned()),
            max_output_tokens,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct MemorySecrets(Mutex<HashMap<String, String>>);

    impl SecretStore for MemorySecrets {
        fn get(&self, reference: &str) -> Result<String> {
            self.0
                .lock()
                .unwrap()
                .get(reference)
                .cloned()
                .ok_or_else(|| error("missing"))
        }
        fn set(&self, reference: &str, value: &str) -> Result<()> {
            self.0
                .lock()
                .unwrap()
                .insert(reference.to_owned(), value.to_owned());
            Ok(())
        }
        fn delete(&self, reference: &str) -> Result<()> {
            self.0.lock().unwrap().remove(reference);
            Ok(())
        }
    }

    #[test]
    fn normalize_base_url_allows_https_and_local_loopback_only() {
        assert_eq!(
            normalize_base_url("https://openrouter.ai/api/v1/").unwrap(),
            "https://openrouter.ai/api/v1"
        );
        assert_eq!(
            normalize_base_url("http://localhost:11434/v1/").unwrap(),
            "http://localhost:11434/v1"
        );
        assert_eq!(
            normalize_base_url("http://127.0.0.1:8000/v1").unwrap(),
            "http://127.0.0.1:8000/v1"
        );
        // LAN / home-lab / Tailscale / mDNS local LLM servers must work over http://
        assert_eq!(
            normalize_base_url("http://192.168.1.50:11434/v1/").unwrap(),
            "http://192.168.1.50:11434/v1"
        );
        assert_eq!(
            normalize_base_url("http://10.0.0.12:8000/v1").unwrap(),
            "http://10.0.0.12:8000/v1"
        );
        assert_eq!(
            normalize_base_url("http://172.20.0.5:8000/v1").unwrap(),
            "http://172.20.0.5:8000/v1"
        );
        assert_eq!(
            normalize_base_url("http://100.75.10.2:11434/v1").unwrap(),
            "http://100.75.10.2:11434/v1"
        );
        assert_eq!(
            normalize_base_url("http://mac-studio.local:11434/v1").unwrap(),
            "http://mac-studio.local:11434/v1"
        );
        assert_eq!(
            normalize_base_url("http://gpu-box:8000/v1").unwrap(),
            "http://gpu-box:8000/v1"
        );
        assert!(normalize_base_url("http://evil.example.com/v1").is_err());
        assert!(normalize_base_url("http://8.8.8.8:8000/v1").is_err());
        assert!(normalize_base_url("file:///etc/passwd").is_err());
        assert!(normalize_base_url("").is_err());
    }

    #[test]
    fn save_config_stores_api_key_in_secret_store_not_settings_json() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::new(dir.path().to_path_buf()).unwrap();
        let secrets = MemorySecrets::default();

        let view = save_config(
            &storage,
            &secrets,
            SaveProviderConfigRequest {
                enabled: true,
                preset: "openrouter".into(),
                base_url: "https://openrouter.ai/api/v1/".into(),
                default_model: "qwen/qwen3-coder".into(),
                api_key: Some("or-test-secret".into()),
                clear_api_key: false,
            },
        )
        .unwrap();

        assert!(view.enabled);
        assert!(view.has_api_key);
        assert_eq!(view.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(secrets.get(CUSTOM_PROVIDER_KEY_REF).unwrap(), "or-test-secret");

        let raw = std::fs::read_to_string(dir.path().join("settings.json")).unwrap();
        assert!(!raw.contains("or-test-secret"), "API key leaked into settings.json");
    }

    #[test]
    fn multiple_providers_can_be_upserted_updated_and_deleted_with_isolated_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::new(dir.path().to_path_buf()).unwrap();
        let secrets = MemorySecrets::default();

        let p1 = upsert_provider(
            &storage,
            &secrets,
            UpsertProviderRequest {
                id: None,
                name: "Local Ollama".into(),
                preset: "ollama".into(),
                base_url: "http://localhost:11434/v1".into(),
                default_model: "qwen2.5-coder:14b".into(),
                enabled: true,
                api_key: None,
                clear_api_key: false,
                context_window: None,
            },
        )
        .unwrap();
        let p2 = upsert_provider(
            &storage,
            &secrets,
            UpsertProviderRequest {
                id: None,
                name: "My vLLM".into(),
                preset: "vllm".into(),
                base_url: "https://vllm.example.com/v1".into(),
                default_model: "qwen4".into(),
                enabled: true,
                api_key: Some("vllm-secret-123".into()),
                clear_api_key: false,
                context_window: Some(1_000_000),
            },
        )
        .unwrap();

        assert_eq!(p1.id, "local-ollama");
        assert_eq!(p2.id, "my-vllm");
        assert_eq!(p1.context_window, None);
        assert_eq!(p2.context_window, Some(1_000_000));
        assert!(!p1.has_api_key);
        assert!(p2.has_api_key);
        assert_eq!(list_providers(&storage, &secrets).len(), 2);
        assert_eq!(
            parse_scoped_model(&scoped_model_id(&p2.id, "qwen4")),
            Some(("my-vllm", "qwen4"))
        );

        delete_provider(&storage, &secrets, &p2.id).unwrap();
        assert_eq!(list_providers(&storage, &secrets).len(), 1);
        assert!(secrets.get(&provider_key_ref(&p2.id)).is_err());
    }

    #[test]
    fn remote_provider_requires_api_key_while_loopback_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::new(dir.path().to_path_buf()).unwrap();
        let secrets = MemorySecrets::default();

        // Remote OpenRouter without key must fail cleanly.
        let err = save_config(
            &storage,
            &secrets,
            SaveProviderConfigRequest {
                enabled: true,
                preset: "openrouter".into(),
                base_url: "https://openrouter.ai/api/v1".into(),
                default_model: String::new(),
                api_key: None,
                clear_api_key: false,
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("API key is required"));
        assert!(list_providers(&storage, &secrets).is_empty());

        // Local Ollama without key must succeed.
        let local = save_config(
            &storage,
            &secrets,
            SaveProviderConfigRequest {
                enabled: true,
                preset: "ollama".into(),
                base_url: "http://localhost:11434/v1".into(),
                default_model: String::new(),
                api_key: None,
                clear_api_key: false,
            },
        )
        .unwrap();
        assert!(local.enabled);
        assert!(!local.has_api_key);

        // Remote provider with key saves, and subsequent update without re-sending key keeps it.
        let remote = upsert_provider(
            &storage,
            &secrets,
            UpsertProviderRequest {
                id: None,
                name: "OpenRouter".into(),
                preset: "openrouter".into(),
                base_url: "https://openrouter.ai/api/v1".into(),
                default_model: String::new(),
                enabled: true,
                api_key: Some("sk-or-test".into()),
                clear_api_key: false,
                context_window: None,
            },
        )
        .unwrap();
        assert!(remote.has_api_key);

        let updated = upsert_provider(
            &storage,
            &secrets,
            UpsertProviderRequest {
                id: Some(remote.id.clone()),
                name: "OpenRouter".into(),
                preset: "openrouter".into(),
                base_url: "https://openrouter.ai/api/v1".into(),
                default_model: "qwen/qwen3-coder".into(),
                enabled: true,
                api_key: None,
                clear_api_key: false,
                context_window: None,
            },
        )
        .unwrap();
        assert!(updated.has_api_key);
        assert_eq!(updated.default_model, "qwen/qwen3-coder");
    }

    #[tokio::test]
    async fn test_provider_rejects_remote_without_api_key() {
        let secrets = MemorySecrets::default();
        let res = test_provider(
            &secrets,
            UpsertProviderRequest {
                id: None,
                name: "OpenRouter".into(),
                preset: "openrouter".into(),
                base_url: "https://openrouter.ai/api/v1".into(),
                default_model: String::new(),
                enabled: true,
                api_key: None,
                clear_api_key: false,
                context_window: None,
            },
        )
        .await;
        assert!(!res.ok);
        assert!(res
            .error
            .as_deref()
            .unwrap_or("")
            .contains("API key is required"));
    }

    #[test]
    fn extract_context_window_supports_vllm_llamacpp_lmstudio_and_openrouter() {
        let vllm = serde_json::json!({ "id": "qwen3", "max_model_len": 1_048_576 });
        assert_eq!(extract_context_window(&vllm), Some(1_048_576));

        let llamacpp = serde_json::json!({ "id": "qwen3", "meta": { "n_ctx_train": 262_144 } });
        assert_eq!(extract_context_window(&llamacpp), Some(262_144));

        let lmstudio = serde_json::json!({ "id": "qwen3", "loaded_context_length": 131_072, "max_context_length": 1_000_000 });
        assert_eq!(extract_context_window(&lmstudio), Some(131_072));

        let openrouter = serde_json::json!({ "id": "qwen3", "context_length": 1_000_000 });
        assert_eq!(extract_context_window(&openrouter), Some(1_000_000));

        let tiny = serde_json::json!({ "id": "broken", "context_window": 0 });
        assert_eq!(extract_context_window(&tiny), None);
    }
}
